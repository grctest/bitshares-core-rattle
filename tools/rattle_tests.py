#!/usr/bin/env python3
"""Compile and run crates' `#[test]` functions with the real Rattle compiler.

This reproduces the Bazel `rattle_library` + `rattle_test` pipeline without
Bazel:

  1. build the normal dependency closure (`interface`, `bodies`, `object --baseline`),
  2. build a `--tests` variant of each requested crate,
  3. compile the `bazel/harness/{plain,with_io}.rt` programs against it,
  4. ask `rattle test-list` for each test's id/name/expected outcome,
  5. link with the same foreign-function image the workspace uses, and
  6. run every listed test through `_rattle/rattle/bazel/run_tests.sh`.

Usage:
  python3 tools/rattle_tests.py                 # every crate
  python3 tools/rattle_tests.py fc-base ...     # selected crates
"""
from __future__ import annotations

import fcntl
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rattle_build

ROOT = rattle_build.ROOT
RATTLE = rattle_build.RATTLE
STD = rattle_build.STD
OUT = ROOT / ".build" / "rattle-tests"
HARNESS_SRC = ROOT.parent / "_rattle" / "rattle" / "bazel" / "harness"
RUNNER = ROOT.parent / "_rattle" / "rattle" / "bazel" / "run_tests.sh"
LIBS = rattle_build.LIBRARY_CRATES
COMMON = ["--library-crates", ",".join(LIBS)]


def std_args():
    interfaces, codegen = [], []
    for lib in LIBS:
        interfaces += ["--interface", str(STD / f"{lib}.rti")]
        codegen += ["--codegen-interface", str(STD / f"{lib}.rtc")]
    return interfaces, codegen


def std_objects():
    return [str(STD / f"{lib}.rts") for lib in LIBS]


def load_crates():
    crates = {}
    for build in sorted((ROOT / "crates").rglob("BUILD.bazel")):
        info = rattle_build.parse_build(build)
        if not info:
            continue
        info["deps"] = [d for d in info["deps"] if not d.startswith("@")]
        if not info["root"]:
            candidates = [info["dir"] / "src" / c for c in
                          ("lib.rt", "lib.rs", "main.rt", "main.rs")]
            info["root"] = str(next((c for c in candidates if c.is_file()), ""))
        if not info["root"]:
            continue
        info["root"] = Path(info["root"])
        crates[info["name"]] = info
    # Resolve crate names to dependency names (parse_build drops paths; all
    # `//...:target` labels use the target as the unique crate name here).
    return crates


def dep_closure(crates, name):
    order, seen = [], set()

    def visit(n):
        if n in seen or n not in crates:
            return
        seen.add(n)
        for d in crates[n]["deps"]:
            visit(d)
        order.append(n)

    visit(name)
    return order


def fresh(outputs, inputs):
    paths = list(outputs)
    if not all(Path(p).is_file() for p in paths):
        return False
    try:
        oldest = min(Path(p).stat().st_mtime for p in paths)
    except FileNotFoundError:
        return False
    return all(Path(p).stat().st_mtime <= oldest for p in inputs if Path(p).is_file())


def crate_inputs(info, dep_results):
    inputs = sorted(info["dir"].glob("src/**/*.rt")) + sorted(info["dir"].glob("src/**/*.rs"))
    for dep in info["deps"]:
        if dep in dep_results:
            inputs += [dep_results[dep]["interface"], dep_results[dep]["codegen"]]
    return inputs


def run(cmd, what):
    r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL {what}:\n{r.stderr[-8000:]}", file=sys.stderr)
        sys.exit(1)
    return r


def dep_flags(crates, name, dep_results):
    interfaces, codegen = std_args()
    for dep in crates[name]["deps"]:
        if dep in dep_results:
            interfaces += ["--interface", str(dep_results[dep]["interface"])]
            codegen += ["--codegen-interface", str(dep_results[dep]["codegen"])]
    return interfaces, codegen


def compile_crate(crates, name, dep_results, tests):
    info = crates[name]
    suffix = ".tests" if tests else ""
    out_dir = OUT / "crates"
    out_dir.mkdir(parents=True, exist_ok=True)
    paths = {
        "interface": out_dir / f"{name}{suffix}.rti",
        "codegen": out_dir / f"{name}{suffix}.rtc",
        "bodies": out_dir / f"{name}{suffix}.rtb",
        "export": out_dir / f"{name}{suffix}.rtg",
        "object": out_dir / f"{name}{suffix}.rts",
    }
    inputs = crate_inputs(info, {d: dep_results[d] for d in dep_results if d != name})
    if fresh(paths.values(), inputs):
        return paths
    if tests:
        iface, codegen = dep_flags(crates, name, dep_results)
    else:
        iface, codegen = dep_flags(crates, name, dep_results)
    extra = ["--tests"] if tests else []
    run([str(RATTLE), "interface", "--crate-name", name] + COMMON + extra +
        iface + codegen + ["--codegen-output", str(paths["codegen"]),
                           "--output", str(paths["interface"]), str(info["root"])],
        f"interface {name}{suffix}")
    run([str(RATTLE), "bodies", "--crate-name", name] + COMMON + extra +
        iface + codegen + ["--export-output", str(paths["export"]),
                           "--output", str(paths["bodies"]), str(info["root"])],
        f"bodies {name}{suffix}")
    # Regenerate dependency flags after interface (unchanged paths).
    if tests:
        iface2, codegen2 = dep_flags(crates, name, dep_results)
    else:
        iface2, codegen2 = dep_flags(crates, name, dep_results)
    run([str(RATTLE), "object", "--baseline", "--crate-name", name] + COMMON + extra +
        iface2 + codegen2 + ["--output", str(paths["object"]), str(info["root"])],
        f"object {name}{suffix}")
    print(f"OK   compiled {name}{suffix}")
    return paths


def compile_harness(crates, target, test_paths, dep_results, harness_name, root_name, out_dir):
    stage = out_dir / harness_name
    stage.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(HARNESS_SRC / root_name, stage / "main.rt")
    shutil.copyfile(HARNESS_SRC / "protocol.rt", stage / "protocol.rt")
    root = stage / "main.rt"
    info = crates[target]
    iface, codegen = std_args()
    # direct dep is the tests variant of target; also include its normal deps
    # so the compiler can resolve types it re-exports.
    iface += ["--interface", str(test_paths["interface"])]
    codegen += ["--codegen-interface", str(test_paths["codegen"])]
    name = f"{target}_{harness_name}"
    paths = {
        "interface": out_dir / f"{name}.rti",
        "codegen": out_dir / f"{name}.rtc",
        "bodies": out_dir / f"{name}.rtb",
        "export": out_dir / f"{name}.rtg",
        "object": out_dir / f"{name}.rts",
    }
    inputs = [root, HARNESS_SRC / "protocol.rt", test_paths["interface"], test_paths["codegen"]]
    if not fresh(paths.values(), inputs):
        run([str(RATTLE), "interface", "--crate-name", name] + COMMON + iface + codegen +
            ["--codegen-output", str(paths["codegen"]), "--output", str(paths["interface"]),
             str(root)], f"interface {name}")
        run([str(RATTLE), "bodies", "--crate-name", name] + COMMON + iface + codegen +
            ["--export-output", str(paths["export"]), "--output", str(paths["bodies"]),
             str(root)], f"bodies {name}")
        run([str(RATTLE), "object", "--baseline", "--crate-name", name] + COMMON + iface + codegen +
            ["--output", str(paths["object"]), str(root)], f"object {name}")
    return paths


def build_and_link(crates, target, dep_results, test_paths, out_dir):
    plain = compile_harness(crates, target, test_paths, dep_results, "plain", "plain.rt", out_dir)
    io_paths = compile_harness(crates, target, test_paths, dep_results, "with_io", "with_io.rt", out_dir)
    plain_objs = std_objects() + [str(dep_results[d]["object"]) for d in dep_results] + \
                 [str(test_paths["object"]), str(plain["object"])]
    io_objs = std_objects() + [str(dep_results[d]["object"]) for d in dep_results] + \
              [str(test_paths["object"]), str(io_paths["object"])]
    # Build one image for each harness (imports differ by object list only in
    # main symbol, harmless; use the plain objects for the shared image).
    objs_for_imports = std_objects() + [str(dep_results[d]["object"]) for d in dep_results] + \
                       [str(test_paths["object"]), str(plain["object"])]
    imports = out_dir / f"{target}_imports.o"
    run([str(RATTLE), "imports", "--crate-name", f"{target}_harness"] + COMMON +
        ["--output", str(imports)] + objs_for_imports, f"imports {target}")
    rustc = subprocess.run(["rustup", "which", "--toolchain", "nightly-2026-08-15", "rustc"],
                           capture_output=True, text=True).stdout.strip()
    if not rustc:
        rustc = "rustc"
    shims = {}
    closure = set(dep_results) | {target}
    for crate, path in [("platform_net", "crates/platform/platform-net/src/lib.rt"),
                        ("platform_os", "crates/platform/platform-os/src/lib.rt")]:
        if crate not in closure:
            continue
        src = out_dir / f"{crate}.shims.rs"
        iface, codegen = std_args()
        for dep in crates.get(crate, {}).get("deps", []):
            if dep in dep_results:
                iface += ["--interface", str(dep_results[dep]["interface"])]
                codegen += ["--codegen-interface", str(dep_results[dep]["codegen"])]
        run([str(RATTLE), "shims", "--crate-name", crate] + COMMON + iface + codegen +
            ["--output", str(src), str(ROOT / path)], f"shims {crate}")
        rlib = out_dir / f"lib{crate}_shims.rlib"
        r = subprocess.run([rustc, "--edition=2024", "--target", "x86_64-unknown-linux-gnu",
                            "--crate-type=lib", "--crate-name", f"{crate}_shims",
                            str(src), "-o", str(rlib)], cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL shim rlib {crate}:\n{r.stderr[-4000:]}", file=sys.stderr)
            sys.exit(1)
        shims[crate] = rlib
    subprocess.run(["ar", "rcs", str(out_dir / f"{target}_imports"), str(imports)], check=True)
    root = out_dir / f"{target}_image_root.rs"
    root.write_text('#![no_main]\n'
                    f'#[link(name = "{target}_imports", kind = "static", modifiers = "+verbatim")] unsafe extern "C" {{}}\n' +
                    "".join(f"extern crate {c}_shims;\n" for c in shims))
    image = out_dir / f"{target}.image"
    cmd = [rustc, "--edition=2024", "--target", "x86_64-unknown-linux-gnu", "--crate-type=bin",
           "-L", f"native={out_dir}", "-L", str(out_dir),
           "-C", "link-arg=-lssl", "-C", "link-arg=-lcrypto", "-C", "link-arg=-lc"]
    for crate, rlib in shims.items():
        cmd += ["--extern", f"{crate}_shims={rlib}"]
    cmd += rattle_build.workspace_cc_link_args()
    cmd += [str(root), "-o", str(image)]
    r = subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True)
    if r.returncode:
        print(f"FAIL image {target}:\n{r.stderr[-4000:]}", file=sys.stderr)
        sys.exit(1)

    def link(name, harness_name, objs):
        exe = out_dir / f"{target}_{harness_name}_harness"
        r = subprocess.run([str(RATTLE), "link", "--unproved", "--crate-name", f"{target}_{harness_name}"] +
                           COMMON + ["--image", str(image), "--output", str(exe)] + objs,
                           cwd=ROOT, capture_output=True, text=True)
        if r.returncode:
            print(f"FAIL link {name}:\n{r.stderr[-4000:]}", file=sys.stderr)
            sys.exit(1)
        return exe
    return link("plain", "plain", plain_objs), link("io", "with_io", io_objs)


def test_list(crates, target, dep_results, test_paths, out_dir):
    list_file = out_dir / f"{target}.test-list"
    iface, codegen = dep_flags(crates, target, dep_results)
    run([str(RATTLE), "test-list", "--crate-name", target] + COMMON + ["--tests"] +
        iface + codegen + ["--output", str(list_file), str(crates[target]["root"])],
        f"test-list {target}")
    return list_file


def run_target(crates, name):
    OUT.mkdir(parents=True, exist_ok=True)
    with open(OUT / ".lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        return run_target_locked(crates, name)


def run_target_locked(crates, name):
    all_names = set(crates)
    closure = dep_closure(crates, name)
    dep_names = [n for n in closure if n != name]
    out_dir = OUT / name
    out_dir.mkdir(parents=True, exist_ok=True)
    dep_results = {}
    for n in dep_names:
        dep_results[n] = compile_crate(crates, n, dep_results, tests=False)
    test_paths = compile_crate(crates, name, dep_results, tests=True)
    list_file = test_list(crates, name, dep_results, test_paths, out_dir)
    if not list_file.stat().st_size:
        print(f"SKIP {name}: no tests")
        return True
    plain_exe, io_exe = build_and_link(crates, name, dep_results, test_paths, out_dir)
    r = subprocess.run(["bash", str(RUNNER), str(plain_exe), str(io_exe), str(list_file)],
                       cwd=out_dir, capture_output=True, text=True)
    print(r.stdout)
    if r.stderr:
        print(r.stderr, file=sys.stderr)
    return r.returncode == 0


def main():
    if not RATTLE.is_file():
        sys.exit(f"missing {RATTLE}")
    rattle_build.check_compiler_hash()
    if not rattle_build.ensure_std():
        return 1
    crates = load_crates()
    by_dir = {Path(info["dir"]).name: name for name, info in crates.items()}
    wanted = [by_dir.get(w, w) for w in sys.argv[1:]]
    if wanted:
        unknown = [w for w in wanted if w not in crates]
        if unknown:
            sys.exit("unknown crate(s): " + ", ".join(unknown))
        names = wanted
    else:
        names = sorted(n for n in crates if crates[n]["root"].name in ("lib.rt", "lib.rs"))
    failed = []
    for name in names:
        print(f"=== tests {name}")
        if not run_target(crates, name):
            failed.append(name)
    print(f"RATTLE TESTS: {len(names) - len(failed)} passed, {len(failed)} failed")
    if failed:
        print("FAILED: " + ", ".join(failed))
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
