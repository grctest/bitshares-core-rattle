#!/usr/bin/env python3
"""Verify the Rattle mnemonic word list is identical to `words.cpp`.

The C++ file at `../libraries/utilities/words.cpp` is the source of truth for
the 49,744-word list. This compares every word, in order, with the chunked
`crates/platform/util-strings/src/word_access.rt` data. Exit code 1 on any
difference.

  python3 tools/check_words.py
"""

from __future__ import annotations

import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
CPP = os.path.join(os.path.dirname(REPO), "libraries", "utilities", "words.cpp")
RATTLE = os.path.join(
    REPO, "crates", "platform", "util-strings", "src", "word_access.rt"
)


def strings_from_cpp(text: str) -> list[str]:
    start = text.index("word_list[] = {")
    end = text.index("};", start)
    return re.findall(r'"((?:[^"\\]|\\.)*)"', text[start:end])


def strings_from_rattle(text: str) -> list[str]:
    # Only the CHUNK_* statics contain the word data; the accessors use no
    # string literals.
    chunks = re.findall(
        r"static CHUNK_\d+: \[&str; \d+\] = \[(.*?)\];", text, re.DOTALL
    )
    words: list[str] = []
    for chunk in chunks:
        words.extend(re.findall(r'"((?:[^"\\]|\\.)*)"', chunk))
    return words


def main() -> int:
    with open(CPP, encoding="utf-8") as handle:
        cpp_words = strings_from_cpp(handle.read())
    with open(RATTLE, encoding="utf-8") as handle:
        rattle_words = strings_from_rattle(handle.read())
    if cpp_words != rattle_words:
        print(
            f"MISMATCH: words.cpp has {len(cpp_words)} words, "
            f"word_access.rt has {len(rattle_words)}"
        )
        for index, (left, right) in enumerate(zip(cpp_words, rattle_words)):
            if left != right:
                print(f"first difference at index {index}: {left!r} != {right!r}")
                break
        return 1
    print(f"word list OK: {len(cpp_words)} words identical to words.cpp")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
