#!/usr/bin/env python3
r"""Apply Rattle's `#[unconfined]` attribute where `rattle theorem` asks for it.

The theorem prover requires every function that performs IO (and therefore
cannot be given a pure specification) to be marked `#[unconfined]`. Given a
`rattle theorem` stderr log on stdin, this script finds each
`mark the function \`#[unconfined]\`` error, locates the enclosing function
declaration in the cited source file, and inserts the attribute once.

Usage:
  python3 tools/rattle_unconfined.py < theorem-errors.log
"""

import re
import sys
from collections import defaultdict
from pathlib import Path

FN_RE = re.compile(r"^\s*(?:(?:pub(?:\([^)]*\))?|unsafe|const|async)\s+)*fn\s+([A-Za-z_][A-Za-z0-9_]*)")
LOC_RE = re.compile(r"^\s*-->\s*(.+?):(\d+):(\d+)")


def enclosing_fn(lines, line_no):
    """Return the 0-based index of the fn header enclosing 1-based `line_no`."""
    for i in range(min(line_no, len(lines)) - 1, -1, -1):
        if FN_RE.match(lines[i]):
            return i
    return None


def main():
    by_file = defaultdict(set)
    blocks = sys.stdin.read().split("\nerror: ")
    for block in blocks:
        if "mark the function `#[unconfined]`" not in block:
            continue
        for line in block.splitlines():
            m = LOC_RE.match(line)
            if m:
                by_file[m.group(1)].add(int(m.group(2)))
                break
    total = 0
    for filename, line_numbers in sorted(by_file.items()):
        path = Path(filename)
        if not path.is_file():
            continue
        lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
        targets = set()
        for line_no in line_numbers:
            idx = enclosing_fn(lines, line_no)
            if idx is not None:
                targets.add(idx)
        out = []
        changed = 0
        for i, line in enumerate(lines):
            if i in targets:
                indent = line[: len(line) - len(line.lstrip())]
                prev = lines[i - 1].strip() if i > 0 else ""
                if prev != "#[unconfined]" and not line.lstrip().startswith("#[unconfined]"):
                    out.append(f"{indent}#[unconfined]\n")
                    changed += 1
            out.append(line)
        if changed:
            path.write_text("".join(out), encoding="utf-8")
            total += changed
            print(f"unconfined {changed:2d} functions in {path}")
    print(f"TOTAL: marked {total} functions #[unconfined]")
    return 0


if __name__ == "__main__":
    sys.exit(main())
