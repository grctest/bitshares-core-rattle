#!/usr/bin/env python3
"""Golden-vector tool for the string_escape pilot.

The C++ oracle (parity/oracle_main.cpp) reads hex-encoded byte strings and
writes hex-encoded outputs. This script:

  generate  feeds the corpus inputs to the oracle and writes vectors.jsonl
  check     compares a candidate implementation's outputs (same JSONL shape,
            only id + output_hex matter) against the golden vectors

The same two commands are the template for every later parity corpus.

  python3 vectors.py generate --oracle /tmp/string_escape_oracle
  python3 vectors.py check --candidate candidate.jsonl
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
VECTORS = os.path.join(HERE, "vectors.jsonl")

# Deliberately byte-oriented: C++ std::string is not Unicode.
INPUTS = [
    ("empty", b""),
    ("plain-ascii", b"hello, world"),
    ("digits-and-punctuation", b"0123456789 {}[]();:.,"),
    ("double-quote", b'say "hi"'),
    ("backslash", b"c:\\path\\to\\file"),
    ("bell", b"\x07"),
    ("backspace", b"\x08"),
    ("tab", b"\t"),
    ("newline", b"\n"),
    ("vertical-tab", b"\x0b"),
    ("form-feed", b"\x0c"),
    ("carriage-return", b"\r"),
    ("all-special", b'\x07\x08\t\n\x0b\x0c\r\\"'),
    ("nul-in-middle", b"a\x00b"),
    ("every-byte", bytes(range(256))),
    ("utf8-text", "héllo → 世界".encode("utf-8")),
    ("escaped-then-special", b"\\n is not a newline"),
]


def hexlify(data: bytes) -> str:
    return data.hex()


def unhexlify(text: str) -> bytes:
    return bytes.fromhex(text)


def run_oracle(oracle: str) -> list[dict]:
    stdin = "".join(hexlify(data) + "\n" for _, data in INPUTS)
    proc = subprocess.run(
        [oracle], input=stdin, text=True, capture_output=True, check=True
    )
    outputs = proc.stdout.splitlines()
    if len(outputs) != len(INPUTS):
        raise SystemExit(
            f"oracle returned {len(outputs)} lines for {len(INPUTS)} inputs"
        )
    return [
        {"id": name, "input_hex": hexlify(data), "output_hex": out}
        for (name, data), out in zip(INPUTS, outputs)
    ]


def load_jsonl(path: str) -> list[dict]:
    with open(path, encoding="utf-8") as handle:
        return [json.loads(line) for line in handle if line.strip()]


def cmd_generate(args: argparse.Namespace) -> int:
    vectors = run_oracle(args.oracle)
    out = args.out or VECTORS
    with open(out, "w", encoding="utf-8") as handle:
        for vector in vectors:
            handle.write(json.dumps(vector, sort_keys=True) + "\n")
    print(f"wrote {len(vectors)} vectors to {os.path.relpath(out)}")
    return 0


def cmd_check(args: argparse.Namespace) -> int:
    golden = {v["id"]: v for v in load_jsonl(args.vectors or VECTORS)}
    candidate = {v["id"]: v for v in load_jsonl(args.candidate)}
    failures = 0
    for name, expected in golden.items():
        got = candidate.get(name)
        if got is None:
            print(f"MISSING  {name}")
            failures += 1
        elif got["output_hex"] != expected["output_hex"]:
            print(f"DIFF     {name}")
            print(f"  input:    {expected['input_hex']}")
            print(f"  expected: {expected['output_hex']}")
            print(f"  actual:   {got['output_hex']}")
            failures += 1
    extra = set(candidate) - set(golden)
    for name in sorted(extra):
        print(f"EXTRA    {name}")
        failures += 1
    if failures:
        print(f"{failures} vector(s) failed")
        return 1
    print(f"all {len(golden)} vectors match")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    gen = sub.add_parser("generate", help="capture vectors from the C++ oracle")
    gen.add_argument("--oracle", required=True)
    gen.add_argument("--out")
    gen.set_defaults(func=cmd_generate)

    check = sub.add_parser("check", help="compare a candidate's output")
    check.add_argument("--candidate", required=True)
    check.add_argument("--vectors")
    check.set_defaults(func=cmd_check)

    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
