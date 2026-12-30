#!/usr/bin/env python3
"""Build the migration inventory for BitShares Core -> Rattle.

Scans the C++ tree, assigns every translation unit to a target Rattle crate
using migration/crate_map.json, and writes:

  migration/inventory.csv   one row per C++ source/header file
  docs/INVENTORY.md         the human-readable summary

Only the Python standard library is used, so the inventory is reproducible on
any machine that has python3. Run it from the root of this repository:

  python3 tools/inventory.py
"""

from __future__ import annotations

import argparse
import csv
import fnmatch
import json
import os
import sys
from collections import Counter, defaultdict
from datetime import datetime, timezone

SOURCE_EXTS = {".cpp", ".hpp", ".h", ".cc", ".c"}
SKIP_DIRS = {
    ".git",
    "_rattle",
    "bitshares-core-rattle-code",
    "docs",
    "docker",
    "CMakeModules",
    "build",
}
LAYER_ORDER = [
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
    "unmapped",
]


def load_crate_map(path: str) -> list[dict]:
    with open(path, "r", encoding="utf-8") as handle:
        data = json.load(handle)
    return data["crates"]


def crate_for(path: str, crates: list[dict]) -> dict | None:
    posix = path.replace(os.sep, "/")
    for crate in crates:
        for pattern in crate["sources"]:
            if fnmatch.fnmatchcase(posix, pattern):
                return crate
    return None


def include_stats(path: str) -> dict:
    stats = {"fc": 0, "boost": 0, "crypto": 0, "curl": 0, "websocket": 0}
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as handle:
            for line in handle:
                if "#include" not in line:
                    continue
                if "fc/" in line:
                    stats["fc"] += 1
                if "boost/" in line:
                    stats["boost"] += 1
                if any(
                    token in line
                    for token in (
                        "openssl/",
                        "secp256k1",
                        "fc/crypto",
                        "sodium",
                    )
                ):
                    stats["crypto"] += 1
                if "curl" in line:
                    stats["curl"] += 1
                if "websocketpp" in line:
                    stats["websocket"] += 1
    except OSError:
        pass
    return stats


def count_lines(path: str) -> int:
    try:
        with open(path, "rb") as handle:
            return sum(1 for _ in handle)
    except OSError:
        return 0


def unit_kind(ext: str) -> str:
    return "header" if ext in {".hpp", ".h"} else "source"


def collect(root: str) -> list[dict]:
    units = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        for name in sorted(filenames):
            ext = os.path.splitext(name)[1]
            if ext not in SOURCE_EXTS:
                continue
            full = os.path.join(dirpath, name)
            rel = os.path.relpath(full, root)
            lines = count_lines(full)
            inc = include_stats(full)
            units.append(
                {
                    "path": rel.replace(os.sep, "/"),
                    "kind": unit_kind(ext),
                    "lines": lines,
                    **inc,
                }
            )
    return units


def module_of(path: str) -> str:
    parts = path.split("/")
    if parts[0] == "libraries" and len(parts) > 1:
        return f"libraries/{parts[1]}"
    return parts[0]


def main() -> int:
    here = os.path.dirname(os.path.abspath(__file__))
    repo = os.path.dirname(here)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-root", default=os.path.dirname(repo))
    parser.add_argument("--crate-map", default=os.path.join(repo, "migration", "crate_map.json"))
    parser.add_argument("--out-dir", default=repo)
    args = parser.parse_args()

    crates = load_crate_map(args.crate_map)
    units = collect(args.source_root)
    if not units:
        print(f"no C++ sources found under {args.source_root}", file=sys.stderr)
        return 1

    for unit in units:
        crate = crate_for(unit["path"], crates)
        if crate is None:
            unit.update(
                crate="unmapped",
                layer="unmapped",
                phase="?",
                dialect="?",
                verification="?",
            )
        else:
            unit.update(
                crate=crate["name"],
                layer=crate["layer"],
                phase=crate["phase"],
                dialect=crate["dialect"],
                verification=crate["verification"],
            )
        unit["module"] = module_of(unit["path"])
        # Ordering weight: size plus the cost of the foundations it drags in.
        unit["weight"] = (
            unit["lines"]
            + 40 * unit["fc"]
            + 20 * unit["boost"]
            + 60 * unit["crypto"]
        )

    units.sort(key=lambda u: (-u["weight"], u["path"]))

    out_dir = args.out_dir
    csv_path = os.path.join(out_dir, "migration", "inventory.csv")
    md_path = os.path.join(out_dir, "docs", "INVENTORY.md")
    os.makedirs(os.path.dirname(csv_path), exist_ok=True)
    os.makedirs(os.path.dirname(md_path), exist_ok=True)

    fields = [
        "rank",
        "crate",
        "layer",
        "phase",
        "dialect",
        "verification",
        "module",
        "kind",
        "path",
        "lines",
        "fc",
        "boost",
        "crypto",
        "curl",
        "websocket",
        "weight",
        "status",
    ]
    with open(csv_path, "w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=fields)
        writer.writeheader()
        for rank, unit in enumerate(units, 1):
            row = {key: unit.get(key, "") for key in fields}
            row["rank"] = rank
            row["status"] = "not-started"
            writer.writerow(row)

    total_lines = sum(u["lines"] for u in units)
    by_layer = defaultdict(lambda: [0, 0])
    by_crate = defaultdict(lambda: [0, 0])
    by_module = defaultdict(lambda: [0, 0])
    by_phase = defaultdict(lambda: [0, 0])
    for unit in units:
        for table, key in (
            (by_layer, unit["layer"]),
            (by_crate, unit["crate"]),
            (by_module, unit["module"]),
            (by_phase, unit["phase"]),
        ):
            table[key][0] += 1
            table[key][1] += unit["lines"]
    unmapped = by_crate.get("unmapped", [0, 0])

    crate_meta = {c["name"]: c for c in crates}
    lines = []
    add = lines.append
    add("# BitShares Core -> Rattle inventory")
    add("")
    add(
        "Generated by `tools/inventory.py` on "
        + datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M UTC")
        + f" from `{os.path.relpath(args.source_root, out_dir)}`."
    )
    add("")
    add("Every C++ translation unit in the checkout (submodules excluded) is")
    add("assigned to a target Rattle crate by `migration/crate_map.json`. The")
    add("machine-readable form is `migration/inventory.csv`.")
    add("")
    add("## Totals")
    add("")
    add(f"- C++ files: **{len(units):,}**")
    add(f"- C++ lines: **{total_lines:,}**")
    add(f"- Target crates touched: **{len([k for k in by_crate if k != 'unmapped'])}**")
    add(f"- Unmapped files: **{unmapped[0]}** ({unmapped[1]:,} lines)")
    add("")
    add("## By layer")
    add("")
    add("| Layer | Files | Lines | Share |")
    add("|---|---:|---:|---:|")
    for layer in LAYER_ORDER:
        if layer not in by_layer:
            continue
        files, loc = by_layer[layer]
        add(f"| `{layer}` | {files:,} | {loc:,} | {100 * loc / total_lines:.1f}% |")
    add("")
    add("## By phase")
    add("")
    add("| Phase | Files | Lines |")
    add("|---|---:|---:|")
    for phase in sorted(by_phase):
        files, loc = by_phase[phase]
        add(f"| `{phase}` | {files:,} | {loc:,} |")
    add("")
    add("## By C++ module")
    add("")
    add("| Module | Files | Lines |")
    add("|---|---:|---:|")
    for module in sorted(by_module, key=lambda m: -by_module[m][1]):
        files, loc = by_module[module]
        add(f"| `{module}` | {files:,} | {loc:,} |")
    add("")
    add("## By target crate")
    add("")
    add("| Crate | Layer | Phase | Files | Lines |")
    add("|---|---|---|---:|---:|")
    for name in sorted(
        by_crate, key=lambda n: (LAYER_ORDER.index(crate_meta.get(n, {}).get("layer", "unmapped")), -by_crate[n][1])
    ):
        files, loc = by_crate[name]
        meta = crate_meta.get(name, {})
        add(
            f"| `{name}` | {meta.get('layer', '?')} | {meta.get('phase', '?')} | {files:,} | {loc:,} |"
        )
    add("")
    add("## External pressure")
    add("")
    add("Files that include each dependency family, and how often:")
    add("")
    add("| Dependency | Files | Includes |")
    add("|---|---:|---:|")
    for key, label in (
        ("fc", "`fc/` (bitshares-fc submodule)"),
        ("boost", "Boost"),
        ("crypto", "OpenSSL / secp256k1 / crypto"),
        ("websocket", "websocketpp"),
        ("curl", "libcurl"),
    ):
        files = sum(1 for u in units if u[key])
        includes = sum(u[key] for u in units)
        add(f"| {label} | {files:,} | {includes:,} |")
    add("")
    add("## Largest 25 units")
    add("")
    add("| # | Unit | Crate | Lines | fc | boost | crypto |")
    add("|---:|---|---|---:|---:|---:|---:|")
    for rank, unit in enumerate(units[:25], 1):
        add(
            f"| {rank} | `{unit['path']}` | `{unit['crate']}` | {unit['lines']:,} | "
            f"{unit['fc']} | {unit['boost']} | {unit['crypto']} |"
        )
    add("")
    add("## Notes")
    add("")
    add("- `libraries/fc` is a git submodule and is not checked out in this")
    add("  checkout, so its units are counted through their consumers only.")
    add("  The submodule has to be vendored before the platform crates can be")
    add("  inventoried file by file.")
    add("- `libraries/utilities/words.cpp` is 49,783 lines of generated data and")
    add("  dominates the `utilities` total; it is migrated as generated data.")
    add("- `tests/tests` is 71,975 lines across 49 files and is migrated in")
    add("  lockstep with the chain crates it exercises.")
    add("")

    with open(md_path, "w", encoding="utf-8") as handle:
        handle.write("\n".join(lines))

    print(f"wrote {os.path.relpath(csv_path, out_dir)} ({len(units)} units)")
    print(f"wrote {os.path.relpath(md_path, out_dir)} ({total_lines:,} lines)")
    if unmapped[0]:
        print(f"WARNING: {unmapped[0]} units are unmapped", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
