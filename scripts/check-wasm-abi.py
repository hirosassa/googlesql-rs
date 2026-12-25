#!/usr/bin/env python3
"""Check that every (SVC_*, MID_*) pair the Rust code calls exists in the wasm.

The wasm exports one function per RPC, named `w_<svc>_<mid>`. The host hardcodes
`const SVC_*: i32` / `const MID_*: i32` ids that must match those exports; a
googlesql.wasm bump can renumber them. This lists, per call site, every
`SVC_x, MID_y` pair whose `w_<svc>_<mid>` export is missing, so a bump shows
exactly what drifted instead of failing deep inside a differential test.

Limits (deliberately small): only call sites that pass the two named constants
adjacently are seen, so ids passed through variables are not covered, and a
present export does not prove the signature/semantics are unchanged.

Usage: python3 scripts/check-wasm-abi.py [--wasm PATH] [--src DIR] [--exports FILE]
  --exports FILE  read `wasm-tools print --skeleton` text from FILE (for tests)
Exit: 0 ok, 1 missing exports, 2 could not read exports.
"""
from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent

CONST_RE = re.compile(r"\bconst\s+((?:SVC|MID)_\w+)\s*:\s*i32\s*=\s*(\d+)\s*;")
PAIR_RE = re.compile(r"\b(SVC_\w+)\s*,\s*(MID_\w+)\b")
EXPORT_RE = re.compile(r'\(export "w_(\d+)_(\d+)"')


@dataclass(frozen=True)
class Pair:
    file: str
    line: int
    svc_name: str
    mid_name: str
    svc: int
    mid: int


def collect_pairs(file: str, text: str) -> list[Pair]:
    # Constants are file-local: the same MID_* name may carry different ids per service.
    consts = {m.group(1): int(m.group(2)) for m in CONST_RE.finditer(text)}
    pairs = []
    for m in PAIR_RE.finditer(text):
        s, i = m.group(1), m.group(2)
        if s in consts and i in consts:
            line = text.count("\n", 0, m.start()) + 1
            pairs.append(Pair(file, line, s, i, consts[s], consts[i]))
    return pairs


def parse_exports(skeleton: str) -> set[tuple[int, int]]:
    return {(int(a), int(b)) for a, b in EXPORT_RE.findall(skeleton)}


def find_missing(pairs: list[Pair], exports: set[tuple[int, int]]) -> list[Pair]:
    return [p for p in pairs if (p.svc, p.mid) not in exports]


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--wasm", default=os.environ.get("GOOGLESQL_WASM", REPO / "spike" / "googlesql.wasm"))
    ap.add_argument("--src", default=REPO / "src")
    ap.add_argument("--exports")
    args = ap.parse_args(argv)

    if args.exports:
        skeleton = Path(args.exports).read_text()
    else:
        skeleton = subprocess.run(
            ["wasm-tools", "print", "--skeleton", str(args.wasm)],
            check=True, capture_output=True, text=True,
        ).stdout
    exports = parse_exports(skeleton)
    if not exports:
        print("error: no `w_<svc>_<mid>` exports found; wrong wasm or format?", file=sys.stderr)
        return 2

    src = Path(args.src)
    pairs: list[Pair] = []
    for f in sorted(src.rglob("*.rs")):
        pairs += collect_pairs(str(f.relative_to(src.parent)), f.read_text())
    missing = find_missing(pairs, exports)

    for p in missing:
        print(
            f"::error file={p.file},line={p.line}::{p.svc_name}({p.svc}), {p.mid_name}({p.mid}): "
            f"export w_{p.svc}_{p.mid} not found in the wasm"
        )
    unique = {(p.svc, p.mid) for p in pairs}
    print(f"checked {len(unique)} distinct (svc, mid) pairs at {len(pairs)} call sites "
          f"against {len(exports)} w_* exports: {len(missing)} missing")
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
