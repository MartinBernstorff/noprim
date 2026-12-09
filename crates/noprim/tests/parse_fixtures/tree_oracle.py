# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Record CPython's verdict on every `.py` file under some directories.

Usage: uv run python tree_oracle.py OUT.json DIR [DIR ...]

Each entry is `[path, expected]`, with `expected` as in `generate.py` plus
`{"decode": reason}` for files `read_text()` rejects. The ignored Rust test
`parse::tests::parse_matches_cpython_on_tree` replays the file against `parse.rs`.
"""

import ast
import json
import sys
import warnings
from pathlib import Path


def _expected(path: Path) -> object:
    try:
        source = path.read_text()
    except UnicodeDecodeError as error:
        return {"decode": error.reason}
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        try:
            ast.parse(source, filename=str(path))
        except SyntaxError as error:
            line = error.lineno if error.lineno is not None else 1
            column = error.offset if error.offset is not None else 1
            return [line, column, error.msg]
    return None


def main() -> None:
    out = Path(sys.argv[1])
    entries = []
    for root in sys.argv[2:]:
        for path in sorted(Path(root).resolve().rglob("*.py")):
            if path.is_file():
                entries.append([str(path), _expected(path)])
    out.write_text(json.dumps(entries))
    rejected = sum(1 for _, expected in entries if expected is not None)
    print(f"{len(entries)} files, {rejected} rejected")


if __name__ == "__main__":
    main()
