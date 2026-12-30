#!/usr/bin/env python3
"""Compile and test the Rust-dialect (.rs) modules of every Rattle crate.

Rattle's Rust dialect is close enough to ordinary Rust that the host Rust
toolchain is a useful first filter while the Rattle compiler is not built.
This tool:

  1. finds every crate root (a folder with src/lib.rt or src/lib.rs),
  2. copies its src tree into .build/rust-check/<crate>/,
  3. writes a lib.rs that declares the modules named in lib.rt (or reuses
     lib.rs when the root is already Rust),
  4. builds the crate's `deps` from BUILD.bazel as rlibs, recursively,
  5. runs `rustc --test` with the built rlibs and the test binary.

It is a filter, not a verdict: passing here does not prove that Rattle
accepts the code. It only catches Rust-level mistakes early.

  python3 tools/rust_check.py            # all crates with .rs modules
  python3 tools/rust_check.py fc-crypto  # one crate by directory name
"""

from __future__ import annotations

import argparse
import atexit
import os
import re
import shutil
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
# A per-run directory: several agents may run this tool at the same time.
_BUILD_ROOT = os.path.join(REPO, ".build")
os.makedirs(_BUILD_ROOT, exist_ok=True)
BUILD = tempfile.mkdtemp(prefix="rust-check-", dir=_BUILD_ROOT)
# RUST_CHECK_KEEP=1 leaves the build directory (and the test binaries) in place.
if os.environ.get("RUST_CHECK_KEEP") != "1":
    atexit.register(shutil.rmtree, BUILD, ignore_errors=True)
else:
    print(f"keeping {BUILD}")
MOD_RE = re.compile(r"^\s*(?:pub\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;", re.MULTILINE)
NAME_RE = re.compile(r'name\s*=\s*"([^"]+)"')
DEPS_RE = re.compile(r"(?<![A-Za-z0-9_])deps\s*=\s*\[(.*?)\]", re.DOTALL)
CC_DEPS_RE = re.compile(r"cc_deps\s*=\s*\[(.*?)\]", re.DOTALL)
LINKOPTS_RE = re.compile(r"linkopts\s*=\s*\[(.*?)\]", re.DOTALL)


def link_args(crate: str) -> list[str]:
    """The linker flags of a crate's local `cc_deps`.

    Bazel provides the C libraries of `cc_deps`; the host filter has to pass
    their `linkopts` to rustc itself. Only `:target` labels in the same BUILD
    file are followed, which is where this workspace declares its C libraries.
    """
    path = os.path.join(crate, "BUILD.bazel")
    if not os.path.exists(path):
        return []
    text = open(path, encoding="utf-8").read()
    match = CC_DEPS_RE.search(text)
    if not match:
        return []
    args: list[str] = []
    for label in re.findall(r'"([^"]+)"', match.group(1)):
        if not label.startswith(":"):
            continue
        target = label[1:]
        marker = f'name = "{target}"'
        if marker not in text:
            continue
        block = text.split(marker, 1)[1]
        opts = LINKOPTS_RE.search(block)
        if opts:
            for opt in re.findall(r'"([^"]+)"', opts.group(1)):
                args += ["-C", f"link-arg={opt}"]
    args += cc_source_objects(crate)
    return args


_CC_OBJECTS: dict[tuple[str, str], str] = {}


def cc_source_objects(crate: str) -> list[str]:
    """Compile local cc_library `srcs` of a crate for host linking."""
    path = os.path.join(crate, "BUILD.bazel")
    if not os.path.exists(path):
        return []
    text = open(path, encoding="utf-8").read()
    cc_match = re.search(r'cc_library\(\s*name\s*=\s*"([^"]+)"', text)
    if not cc_match:
        return []
    block = text[cc_match.start():]
    end = re.search(r"\n\)\s*(?:\n|$)", block)
    if end:
        block = block[:end.start()]
    srcs = re.search(r"\bsrcs\s*=\s*\[([^\]]*)\]", block, re.S)
    if not srcs:
        return []
    target = cc_match.group(1)
    args: list[str] = []
    for src in re.findall(r'"([^"]+)"', srcs.group(1)):
        if not src.endswith((".c", ".cc", ".cpp")):
            continue
        source = os.path.join(crate, src)
        key = (os.path.abspath(source), target)
        if key not in _CC_OBJECTS:
            obj_dir = os.path.join(BUILD, "cc")
            os.makedirs(obj_dir, exist_ok=True)
            obj = os.path.join(obj_dir, f"{os.path.basename(os.path.dirname(crate))}_{target}_{os.path.basename(src)}.o")
            cmd = ["cc", "-O2", "-I", os.path.dirname(source), "-c", source, "-o", obj]
            result = subprocess.run(cmd, capture_output=True, text=True)
            if result.returncode != 0:
                print(f"FAIL cc compile {source}:\n{result.stderr[-2000:]}")
                raise SystemExit(1)
            _CC_OBJECTS[key] = obj
        args += ["-C", f"link-arg={_CC_OBJECTS[key]}"]
    return args


def transitive_link_args(crate: str, seen: set[str] | None = None) -> list[str]:
    """`link_args` of a crate and of every crate below it.

    The native libraries of a dependency's `cc_deps` are linked into the final
    binary, so the host filter has to pass them along when it links a crate
    that depends on it.
    """
    if seen is None:
        seen = set()
    crate = os.path.abspath(crate)
    if crate in seen:
        return []
    seen.add(crate)
    args = link_args(crate)
    for dep in build_metadata(crate)[1]:
        args += transitive_link_args(dep, seen)
    return args


def crate_roots() -> list[str]:
    roots = []
    for dirpath, dirnames, filenames in os.walk(os.path.join(REPO, "crates")):
        dirnames[:] = sorted(d for d in dirnames if d not in {".build", "target"})
        if "lib.rt" in filenames or "lib.rs" in filenames:
            # A crate root is src/lib.{rt,rs}; the crate is its parent folder.
            crate = os.path.dirname(dirpath) if os.path.basename(dirpath) == "src" else dirpath
            roots.append(crate)
    return sorted(set(roots))


def has_rust_sources(crate: str) -> bool:
    src = os.path.join(crate, "src")
    for _, _, filenames in os.walk(src):
        if any(name.endswith(".rs") for name in filenames):
            return True
    return False


def build_metadata(crate: str) -> tuple[str, list[str]]:
    """Return (crate_name, workspace dependency directories)."""
    default_name = os.path.basename(crate).replace("-", "_")
    path = os.path.join(crate, "BUILD.bazel")
    if not os.path.exists(path):
        return default_name, []
    text = open(path, encoding="utf-8").read()
    name_match = NAME_RE.search(text)
    name = name_match.group(1) if name_match else default_name
    deps: list[str] = []
    deps_match = DEPS_RE.search(text)
    if deps_match:
        for label in re.findall(r'"([^"]+)"', deps_match.group(1)):
            if not label.startswith("//"):
                continue  # @rattle//... is external to this workspace
            without_root = label[2:]
            if ":" in without_root:
                package, _target = without_root.split(":", 1)
            else:
                package = without_root
            directory = os.path.join(REPO, package)
            if os.path.isdir(directory):
                deps.append(directory)
    return name, deps


def prepare(crate: str) -> str | None:
    name = os.path.basename(crate)
    src = os.path.join(crate, "src")
    work = os.path.join(BUILD, name, "src")
    if os.path.isdir(work):
        shutil.rmtree(work)
    shutil.copytree(src, work)
    # Rattle-dialect submodule files carry #[unconfined] wrappers; mirror them
    # as .rs so host rustc sees the same module tree as the Rattle compiler.
    for dirpath, _, filenames in os.walk(work):
        for filename in filenames:
            if filename.endswith(".rt") and filename != "lib.rt":
                text = open(os.path.join(dirpath, filename), encoding="utf-8").read()
                text = "\n".join(
                    line for line in text.splitlines() if line.strip() != "#[unconfined]"
                )
                with open(
                    os.path.join(dirpath, filename[:-3] + ".rs"), "w", encoding="utf-8"
                ) as handle:
                    handle.write(text + "\n")

    root_rt = os.path.join(work, "lib.rt")
    root_rs = os.path.join(work, "lib.rs")
    if os.path.exists(root_rs):
        return root_rs
    if not os.path.exists(root_rt):
        return None
    text = open(root_rt, encoding="utf-8").read()
    # Keep root items (for example util-strings's `escape_for_c_source_code`)
    # while stripping Rattle-only crate attributes that host rustc rejects.
    kept = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#![dialect") or stripped.startswith("#![targets"):
            continue
        if stripped == "#[unconfined]" or stripped.startswith("#![unconfined"):
            continue
        kept.append(line)
    with open(root_rs, "w", encoding="utf-8") as handle:
        handle.write("// Generated by tools/rust_check.py from lib.rt.\n")
        handle.write("\n".join(kept) + "\n")
    return root_rs


class Builder:
    def __init__(self) -> None:
        self.rlibs: dict[str, str] = {}
        self.failed: dict[str, str] = {}
        self.rlib_dir = os.path.join(BUILD, "rlibs")
        os.makedirs(self.rlib_dir, exist_ok=True)

    def extern_flags(self, crate: str) -> list[str]:
        # All rlibs share one directory so rustc can also find transitive
        # dependencies while loading a crate's metadata.
        flags: list[str] = ["-L", f"dependency={self.rlib_dir}"]
        for dep in build_metadata(crate)[1]:
            dep_name = build_metadata(dep)[0]
            rlib = self.rlib(dep)
            if rlib is not None:
                flags += ["--extern", f"{dep_name}={rlib}"]
            else:
                reason = self.failed.get(dep_name, "not built")
                print(f"WARN {os.path.basename(crate)}: dependency {dep_name} unavailable ({reason})")
        return flags

    def rlib(self, crate: str) -> str | None:
        name, _ = build_metadata(crate)
        if name in self.rlibs:
            return self.rlibs[name]
        if name in self.failed:
            return None
        root = prepare(crate)
        if root is None:
            self.failed[name] = "no lib.rt or lib.rs"
            return None
        out_dir = os.path.join(BUILD, os.path.basename(crate))
        os.makedirs(out_dir, exist_ok=True)
        out = os.path.join(self.rlib_dir, f"lib{name}.rlib")
        cmd = [
            "rustc",
            "--edition",
            "2024",
            "--crate-type",
            "rlib",
            "--crate-name",
            name,
            root,
            "-o",
            out,
        ] + self.extern_flags(crate)
        result = subprocess.run(cmd, capture_output=True, text=True)
        if result.returncode != 0:
            print(f"FAIL {os.path.basename(crate)}: dependency compile")
            print(result.stderr)
            self.failed[name] = "compile error"
            return None
        self.rlibs[name] = out
        return out


def check(crate: str, builder: Builder) -> bool:
    name = os.path.basename(crate)
    root = prepare(crate)
    if root is None:
        print(f"SKIP {name}: no lib.rt or lib.rs")
        return True
    binary = os.path.join(BUILD, name, f"{name}-test")
    compile_cmd = [
        "rustc",
        "--edition",
        "2024",
        "--test",
        root,
        "-o",
        binary,
    ] + builder.extern_flags(crate) + transitive_link_args(crate)
    result = subprocess.run(compile_cmd, capture_output=True, text=True)
    if result.returncode != 0:
        print(f"FAIL {name}: compile")
        print(result.stderr)
        return False
    test_tmp = os.path.join(BUILD, name, "tmp")
    os.makedirs(test_tmp, exist_ok=True)
    env = os.environ.copy()
    # Like Bazel's TEST_TMPDIR: keep test scratch files off the small system
    # tmpfs and inside this run's build directory.
    env["TMPDIR"] = test_tmp
    run = subprocess.run([binary, "--quiet"], capture_output=True, text=True, env=env)
    if run.returncode != 0:
        print(f"FAIL {name}: tests")
        print(run.stdout)
        print(run.stderr)
        return False
    summary = [line for line in run.stdout.splitlines() if "test result" in line]
    print(f"OK   {name}: {summary[0] if summary else 'tests passed'}")
    return True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("crate", nargs="?", help="only this crate directory name")
    parser.add_argument("--keep-going", action="store_true")
    args = parser.parse_args()

    os.makedirs(BUILD, exist_ok=True)
    builder = Builder()
    failed = 0
    checked = 0
    for crate in crate_roots():
        if args.crate and os.path.basename(crate) != args.crate:
            continue
        if not has_rust_sources(crate):
            continue
        checked += 1
        if not check(crate, builder):
            failed += 1
            if not args.keep_going:
                break
    if checked == 0:
        print("no crates with Rust-dialect modules")
        return 0
    print(f"{checked - failed}/{checked} crates passed")
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
