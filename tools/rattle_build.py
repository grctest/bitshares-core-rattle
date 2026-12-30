#!/usr/bin/env python3
"""Compile the workspace directly with build/rattle, without Bazel.

Runs `rattle interface`, `rattle bodies` and `rattle build` in dependency order
for every rattle_library in crates/, reproducing the step flags of
_rattle/rattle/bazel/rules.bzl. This gives a real Rattle compiler verdict on
the Rust-dialect sources when Bazel is unavailable.
"""

import hashlib
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RATTLE = ROOT.parent / "_rattle" / "rattle" / "build" / "rattle"
OUT = ROOT / ".build" / "rattle-workspace"
STD = ROOT / ".build" / "rattle-std"

LIBRARY_CRATES = [
    "core", "os", "access", "heap", "global", "alloc", "std",
]

# The compiler build that produced the checked-in artifacts.
RATTLE_SHA256 = "c7327795c589d3e87755225ac67c550aa2f493058b0899983ab6ce4215339d1b"

# Standard-library dependencies, in dependency order. These mirror the
# `deps` of `_rattle/rattle/library/*/BUILD.bazel` plus the implicit core.
STD_DEPS = {
    "core": [],
    "os": ["core"],
    "access": ["core", "os"],
    "global": ["core"],
    "alloc": ["core", "global"],
    "heap": ["core", "os", "access"],
    "std": ["core", "os", "access", "global", "alloc", "heap"],
}


def check_compiler_hash():
    """Verify the compiler binary is the bootstrapped build and write .build/rattle.sha256."""
    if os.environ.get("RATTLE_SKIP_HASH_CHECK") == "1":
        return
    digest = hashlib.sha256(RATTLE.read_bytes()).hexdigest()
    marker = ROOT / ".build" / "rattle.sha256"
    if digest != RATTLE_SHA256:
        sys.exit(
            f"{RATTLE} has sha256 {digest}, expected {RATTLE_SHA256}; "
            "set RATTLE_SKIP_HASH_CHECK=1 to override"
        )
    marker.parent.mkdir(parents=True, exist_ok=True)
    marker.write_text(digest + "  " + str(RATTLE) + "\n")


def _fresh(out_paths, inputs):
    if not all(Path(path).is_file() for path in out_paths):
        return False
    oldest = min(Path(path).stat().st_mtime for path in out_paths)
    return all(Path(path).stat().st_mtime <= oldest for path in inputs if Path(path).is_file())


def ensure_std():
    """Build the Rattle standard-library interfaces/objects if missing or stale.

    `rattle_build.py` needs `{core,os,access,heap,global,alloc,std}.rti/.rtc/.rts`
    in `.build/rattle-std/`; this regenerates them from `_rattle/rattle/library`
    with the same steps Bazel runs, and leaves fresh outputs untouched.
    """
    library_root = ROOT.parent / "_rattle" / "rattle" / "library"
    STD.mkdir(parents=True, exist_ok=True)
    built = {}
    for lib in LIBRARY_CRATES:
        base = library_root / lib
        root = base / "src" / "lib.rt"
        if not root.is_file():
            sys.exit(f"missing Rattle standard library source {root}")
        iface = STD / f"{lib}.rti"
        layout = STD / f"{lib}.rtc"
        bodies = STD / f"{lib}.rtb"
        export = STD / f"{lib}.rtg"
        obj = STD / f"{lib}.rts"
        inputs = [root] + sorted((base / "src").rglob("*.rt"))
        for dep in STD_DEPS[lib]:
            inputs += [STD / f"{dep}.rti", STD / f"{dep}.rtc"]
        if _fresh([iface, layout, bodies, export, obj], inputs):
            built[lib] = {"interface": iface, "codegen": layout, "object": obj}
            continue
        words = ["--crate-name", lib, "--library-crates", ",".join(LIBRARY_CRATES)]
        dep_args = []
        for dep in STD_DEPS[lib]:
            dep_args += ["--interface", str(STD / f"{dep}.rti"),
                         "--codegen-interface", str(STD / f"{dep}.rtc")]
        for step, output, extra in [
            ("interface", iface, ["--codegen-output", str(layout)]),
            ("bodies", bodies, ["--export-output", str(export)]),
            ("object", obj, ["--baseline"]),
        ]:
            cmd = [str(RATTLE), step] + words + dep_args + extra + ["--output", str(output), str(root)]
            r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
            if r.returncode:
                print(f"FAIL std {step} {lib}:\n{r.stderr[-4000:]}", file=sys.stderr)
                return False
            print(f"OK   std {lib} ({step})")
        built[lib] = {"interface": iface, "codegen": layout, "object": obj}
    return True


def workspace_cc_link_args() -> list[str]:
    """Compile local cc_library `srcs` under crates/ and return rustc link args."""
    cc_dir = OUT / "cc"
    cc_dir.mkdir(parents=True, exist_ok=True)
    args: list[str] = []
    for build in sorted((ROOT / "crates").rglob("BUILD.bazel")):
        text = build.read_text()
        for match in re.finditer(r'cc_library\(\s*name\s*=\s*"([^"]+)"', text):
            target = match.group(1)
            block = text[match.start():]
            end = re.search(r"\n\)\s*(?:\n|$)", block)
            if end:
                block = block[:end.start()]
            srcs = re.search(r"\bsrcs\s*=\s*\[([^\]]*)\]", block, re.S)
            if not srcs:
                continue
            for src in re.findall(r'"([^"]+)"', srcs.group(1)):
                if not src.endswith((".c", ".cc", ".cpp")):
                    continue
                source = build.parent / src
                obj = cc_dir / f"{build.parent.name}_{target}_{source.stem}.o"
                if not obj.is_file() or source.stat().st_mtime > obj.stat().st_mtime:
                    cmd = ["cc", "-O2", "-I", str(source.parent), "-c", str(source), "-o", str(obj)]
                    r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
                    if r.returncode:
                        sys.exit(f"FAIL cc {source}:\n{r.stderr[-2000:]}")
                args += ["-C", f"link-arg={obj}"]
    return args


def parse_build(path: Path):
    text = path.read_text()
    # Prefer the rattle_library target: a crate may also declare rattle_binary
    # targets with their own `root = "src/main*.rt"`, which belong to the
    # binary rather than the library source tree.
    match = re.search(r'rattle_library\(\s*name\s*=\s*"([^"]+)"', text)
    if not match:
        match = re.search(r'rattle_binary\(\s*name\s*=\s*"([^"]+)"', text)
    if not match:
        return None
    name = match.group(1)
    # Restrict the attribute search to this target's parenthesized block.
    block = text[match.start():]
    end = re.search(r"\n\)\s*(?:\n|$)", block)
    if end:
        block = block[:end.start()]
    deps = re.search(r"\bdeps\s*=\s*\[([^\]]*)\]", block, re.S)
    dep_names = re.findall(r'"//([^":]+):([^"]+)"', deps.group(1)) if deps else []
    dep_names = [t.split(":")[-1] for _, t in dep_names]
    externs = []
    for key in ("cc_deps", "rust_deps"):
        m = re.search(rf"\b{key}\s*=\s*\[([^\]]*)\]", block, re.S)
        if m:
            externs.append((key, m.group(1).strip()))
    root = re.search(r'\broot\s*=\s*"([^"]+)"', block)
    return {
        "name": name,
        "dir": path.parent,
        "deps": dep_names,
        "externs": externs,
        "root": root.group(1) if root else None,
        "path": path,
    }


def main():
    wanted = set(sys.argv[1:])
    if not RATTLE.is_file():
        sys.exit(f"missing {RATTLE}: bootstrap the Rattle compiler first")
    check_compiler_hash()
    if not ensure_std():
        return 1
    crates = {}
    for build in sorted((ROOT / "crates").rglob("BUILD.bazel")):
        info = parse_build(build)
        if info:
            crates[info["name"]] = info
    # Resolve @rattle//library/std and aliases.
    for info in crates.values():
        info["deps"] = [d for d in info["deps"] if d in crates]
        if not info["root"]:
            candidates = [info["dir"] / "src" / "lib.rt", info["dir"] / "src" / "lib.rs",
                          info["dir"] / "src" / "main.rt", info["dir"] / "src" / "main.rs"]
            info["root"] = next((c for c in candidates if c.is_file()), None)
        if info["root"] is None:
            sys.exit(f"no root for crate {info['name']} in {info['dir']}")

    order = []
    seen = set()

    def visit(name):
        if name in seen:
            return
        seen.add(name)
        for dep in crates[name]["deps"]:
            visit(dep)
        order.append(name)

    for name in crates:
        visit(name)

    if wanted:
        unknown = wanted - set(crates)
        if unknown:
            sys.exit(f"unknown crates: {', '.join(sorted(unknown))}")
        close = set()
        for name in wanted:
            close.add(name)
            stack = [name]
            while stack:
                for dep in crates[stack.pop()]["deps"]:
                    if dep not in close:
                        close.add(dep)
                        stack.append(dep)
        order = [name for name in order if name in close]

    OUT.mkdir(parents=True, exist_ok=True)
    results = {}
    for name in order:
        info = crates[name]
        words = ["--crate-name", name, "--library-crates", ",".join(LIBRARY_CRATES)]
        interfaces = []
        codegen = []
        for lib in LIBRARY_CRATES:
            interfaces += ["--interface", str(STD / f"{lib}.rti")]
            codegen += ["--codegen-interface", str(STD / f"{lib}.rtc")]
        for dep in info["deps"]:
            interfaces += ["--interface", str(results[dep]["interface"])]
            codegen += ["--codegen-interface", str(results[dep]["codegen"])]
        # interface step
        iface = OUT / f"{name}.rti"
        layouts = OUT / f"{name}.rtc"
        cmd = [str(RATTLE), "interface"] + words + interfaces + codegen + [
            "--codegen-output", str(layouts), "--output", str(iface), str(info["root"])
        ]
        r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL interface {name}:\n{r.stderr[-4000:]}", file=sys.stderr)
            return 1
        # bodies step (checks all function bodies)
        bodies = OUT / f"{name}.rtb"
        export = OUT / f"{name}.rtg"
        cmd = [str(RATTLE), "bodies"] + words + interfaces + codegen + [
            "--export-output", str(export), "--output", str(bodies), str(info["root"])
        ]
        r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL bodies {name}:\n{r.stderr[-4000:]}", file=sys.stderr)
            return 1
        # Baseline object (.rts) beside the interface, which `rattle build` loads.
        obj = OUT / f"{name}.rts"
        cmd = [str(RATTLE), "object", "--baseline"] + words + interfaces + codegen + [
            "--output", str(obj), str(info["root"])
        ]
        r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL object {name}:\n{r.stderr[-4000:]}", file=sys.stderr)
            return 1
        results[name] = {"interface": iface, "codegen": layouts, "bodies": bodies}
        print(f"OK   {name}")

    if wanted:
        return 0

    print(f"RATTLE VERDICT: {len(order)} crates compiled (interface + bodies + object) with {RATTLE}")

    # Replicate Bazel's link_image: build a program-specific image carrying the
    # OpenSSL shims and this program's foreign imports, then link every object.
    objects = [str(STD / f"{lib}.rts") for lib in LIBRARY_CRATES]
    objects += [str(OUT / f"{name}.rts") for name in order]
    common = ["--library-crates", ",".join(LIBRARY_CRATES)]
    imports = OUT / "imports.o"
    r = subprocess.run([str(RATTLE), "imports", "--crate-name", "bitshares_core_rattle"]
                       + common + ["--output", str(imports)] + objects,
                       cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL imports:\n{r.stderr[-2000:]}", file=sys.stderr)
        return 1

    rustc = subprocess.run(["rustup", "which", "--toolchain", "nightly-2026-08-15", "rustc"],
                           capture_output=True, text=True).stdout.strip()
    target = "x86_64-unknown-linux-gnu"
    shims = {}
    for crate, path in [("platform_net", "crates/platform/platform-net/src/lib.rt"),
                        ("platform_os", "crates/platform/platform-os/src/lib.rt")]:
        if crate not in crates:
            continue
        deps = []
        for lib in LIBRARY_CRATES:
            deps += ["--interface", str(STD / f"{lib}.rti"),
                     "--codegen-interface", str(STD / f"{lib}.rtc")]
        for dep in crates[crate]["deps"]:
            if dep in results:
                deps += ["--interface", str(results[dep]["interface"]),
                         "--codegen-interface", str(results[dep]["codegen"])]
        src = OUT / f"{crate}.shims.rs"
        r = subprocess.run([str(RATTLE), "shims", "--crate-name", crate] + common + deps
                           + ["--output", str(src), str(ROOT / path)],
                           cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL shims {crate}:\n{r.stderr[-2000:]}", file=sys.stderr)
            return 1
        rlib = OUT / f"lib{crate}_shims.rlib"
        r = subprocess.run([rustc, "--edition=2024", "--target", target, "--crate-type=lib",
                            "--crate-name", f"{crate}_shims", str(src), "-o", str(rlib)],
                           cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL shim rlib {crate}:\n{r.stderr[-2000:]}", file=sys.stderr)
            return 1
        shims[crate] = rlib

    subprocess.run(["ar", "rcs", str(OUT / "imports"), str(imports)], check=True)
    root = OUT / "image_root.rs"
    root.write_text('#![no_main]\n#[link(name = "imports", kind = "static", modifiers = "+verbatim")] unsafe extern "C" {}\n'
                    + "".join(f"extern crate {c}_shims;\n" for c in shims))
    image = OUT / "image"
    cmd = [rustc, "--edition=2024", "--target", target, "--crate-type=bin",
           "-L", f"native={OUT}", "-L", str(OUT), "-C", "link-arg=-lssl",
           "-C", "link-arg=-lcrypto", "-C", "link-arg=-lc"]
    for crate, rlib in shims.items():
        cmd += ["--extern", f"{crate}_shims={rlib}"]
    cmd += workspace_cc_link_args()
    cmd += [str(root), "-o", str(image)]
    r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL image:\n{r.stderr[-2000:]}", file=sys.stderr)
        return 1

    # A small main crate so `rattle link` has an entry point.
    main_src = OUT / "main.rt"
    main_src.write_text('#![targets("x86_64-linux")]\nuse std::io::Write;\n'
                        'pub fn main() { std::io::stdout().write_all(b"rattle link ok\\n").unwrap(); }\n')
    main_args = []
    for lib in LIBRARY_CRATES:
        main_args += ["--interface", str(STD / f"{lib}.rti"),
                      "--codegen-interface", str(STD / f"{lib}.rtc")]
    for name in order:
        main_args += ["--interface", str(results[name]["interface"]),
                      "--codegen-interface", str(results[name]["codegen"])]
    main_obj = OUT / "bitshares_core_rattle.rts"
    r = subprocess.run([str(RATTLE), "object", "--baseline", "--crate-name",
                        "bitshares_core_rattle"] + common + main_args
                       + ["--output", str(main_obj), str(main_src)],
                       cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL main object:\n{r.stderr[-2000:]}", file=sys.stderr)
        return 1

    linked = OUT / "workspace.linked"
    cmd = [str(RATTLE), "link", "--unproved", "--crate-name", "bitshares_core_rattle"]
    cmd += common + ["--image", str(image), "--output", str(linked)] + objects + [str(main_obj)]
    r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL whole-program link:\n{r.stderr[-2000:]}", file=sys.stderr)
        return 1
    r = subprocess.run([str(linked)], cwd=ROOT, capture_output=True, text=True)
    if r.returncode or r.stdout.strip() != "rattle link ok":
        print(f"FAIL linked binary: rc={r.returncode} out={r.stdout!r} err={r.stderr[-1000:]}",
              file=sys.stderr)
        return 1
    print(f"OK   whole-program native link + run: {linked} ({linked.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
