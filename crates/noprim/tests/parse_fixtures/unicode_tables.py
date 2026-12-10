# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Generate `src/parse/unicode_tables.rs` from the running CPython's Unicode database.

Usage: uv run python unicode_tables.py

The tokenizer must reject exactly the identifiers and characters CPython 3.13 rejects,
and CPython pins its own Unicode version (15.1 for 3.13), which Rust crates do not.
"""

import sys
from collections.abc import Callable
from pathlib import Path

OUT = Path(__file__).parents[2] / "src" / "parse" / "unicode_tables.rs"


def _ranges(predicate: Callable[[str], bool]) -> list[tuple[int, int]]:
    ranges: list[tuple[int, int]] = []
    start = None
    for code in range(sys.maxunicode + 2):
        inside = code <= sys.maxunicode and predicate(chr(code))
        if inside and start is None:
            start = code
        elif not inside and start is not None:
            ranges.append((start, code - 1))
            start = None
    return ranges


def _table(name: str, ranges: list[tuple[int, int]]) -> str:
    body = "".join(f"    (0x{lo:X}, 0x{hi:X}),\n" for lo, hi in ranges)
    return f"pub const {name}: &[(u32, u32)] = &[\n{body}];\n"


def main() -> None:
    tables = [
        ("XID_START", _ranges(lambda ch: ch == "_" or ch.isidentifier())),
        ("XID_CONTINUE", _ranges(lambda ch: ("a" + ch).isidentifier())),
        ("PRINTABLE", _ranges(str.isprintable)),
    ]
    OUT.write_text("\n".join(_table(name, ranges) for name, ranges in tables))


if __name__ == "__main__":
    main()
