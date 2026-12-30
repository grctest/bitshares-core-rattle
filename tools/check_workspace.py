#!/usr/bin/env python3
"""Check the migration workspace for structural mistakes.

  python3 tools/check_workspace.py

Checks:
  - crate_map.json is well formed: unique crate names, known layers, phases
    and verification tiers;
  - every crate directory that has a src/lib.{rt,rs} has a BUILD.bazel;
  - every top-level `mod NAME;` in a crate root has a matching file;
  - every top-level .rs file in a crate's src is declared by its root;
  - BUILD.bazel dependencies stay within the same or a lower layer.

Exit code 1 if any check fails.
"""

from __future__ import annotations

import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
LAYERS = [
    "platform",
    "protocol",
    "db",
    "chain",
    "net",
    "app",
    "plugins",
    "wallet",
    "programs",
    "tests",
]
PHASES = {"P0", "P1", "P2", "P3", "P4", "P5", "P6"}
TIERS = {"L0", "L1", "L2", "L3", "n/a"}
MOD_RE = re.compile(r"^\s*(?:pub\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;", re.MULTILINE)
NAME_RE = re.compile(r'name\s*=\s*"([^"]+)"')
DEPS_RE = re.compile(r"(?<![A-Za-z0-9_])deps\s*=\s*\[(.*?)\]", re.DOTALL)


def fail(errors: list[str], message: str) -> None:
    errors.append(message)
    print(f"FAIL {message}")


def crate_dirs() -> dict[str, str]:
    found = {}
    for dirpath, dirnames, filenames in os.walk(os.path.join(REPO, "crates")):
        dirnames.sort()
        if "lib.rt" in filenames or "lib.rs" in filenames:
            crate = os.path.dirname(dirpath) if os.path.basename(dirpath) == "src" else dirpath
            found[os.path.basename(crate)] = crate
    return found


def main() -> int:
    errors: list[str] = []
    with open(os.path.join(REPO, "migration", "crate_map.json"), encoding="utf-8") as handle:
        data = json.load(handle)
    crates = data["crates"]

    names = [c["name"] for c in crates]
    if len(names) != len(set(names)):
        fail(errors, "crate_map.json has duplicate crate names")
    for crate in crates:
        if crate["layer"] not in LAYERS:
            fail(errors, f"{crate['name']}: unknown layer {crate['layer']}")
        if crate["phase"] not in PHASES:
            fail(errors, f"{crate['name']}: unknown phase {crate['phase']}")
        if crate["verification"] not in TIERS:
            fail(errors, f"{crate['name']}: unknown tier {crate['verification']}")
    meta = {c["name"]: c for c in crates}

    dirs = crate_dirs()
    for name, directory in sorted(dirs.items()):
        build = os.path.join(directory, "BUILD.bazel")
        if not os.path.exists(build):
            fail(errors, f"{name}: missing BUILD.bazel")
            continue

        src = os.path.join(directory, "src")
        root_rt = os.path.join(src, "lib.rt")
        root_rs = os.path.join(src, "lib.rs")
        root = root_rt if os.path.exists(root_rt) else root_rs
        if not os.path.exists(root):
            fail(errors, f"{name}: no lib.rt or lib.rs")
            continue
        text = open(root, encoding="utf-8").read()
        declared = set(MOD_RE.findall(text))
        for module in sorted(declared):
            candidates = [
                os.path.join(src, f"{module}.rs"),
                os.path.join(src, f"{module}.rt"),
                os.path.join(src, module, "mod.rs"),
            ]
            if not any(os.path.exists(c) for c in candidates):
                fail(errors, f"{name}: module {module} is declared but has no file")
        for filename in sorted(os.listdir(src)):
            if filename.endswith(".rs") and filename not in {"lib.rs"}:
                stem = filename[:-3]
                if stem not in declared:
                    fail(errors, f"{name}: {filename} is not declared in the crate root")

        build_text = open(build, encoding="utf-8").read()
        deps_match = DEPS_RE.search(build_text)
        if deps_match:
            my_layer = meta.get(name, {}).get("layer")
            for label in re.findall(r'"([^"]+)"', deps_match.group(1)):
                if not label.startswith("//"):
                    continue
                package = label[2:].split(":", 1)[0]
                dep_name = os.path.basename(package)
                dep_layer = meta.get(dep_name, {}).get("layer")
                if my_layer and dep_layer and LAYERS.index(dep_layer) > LAYERS.index(my_layer):
                    fail(
                        errors,
                        f"{name} ({my_layer}) depends on {dep_name} ({dep_layer})",
                    )

    mapped = set(names)
    for name in sorted(set(dirs) - mapped):
        fail(errors, f"{name}: crate directory is not in crate_map.json")

    if errors:
        print(f"{len(errors)} problem(s)")
        return 1
    print(f"workspace OK: {len(crates)} mapped crates, {len(dirs)} crate directories")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
