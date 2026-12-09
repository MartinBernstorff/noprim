# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Mine candidate sources from CPython's own test-suite into `mined.json`.

Usage: uv run python mine.py <dir of CPython Lib/test/*.py files>

Every string constant (and every doctest snippet) in those files becomes a candidate
source. Most are syntax errors CPython's tests pin down; the rest are valid snippets
and plain prose, which are just as useful for checking that acceptance agrees.
"""

import ast
import json
import sys
from pathlib import Path

HERE = Path(__file__).parent
MAX_LENGTH = 600


def _doctest_snippets(text: str) -> list[str]:
    snippets: list[str] = []
    current: list[str] | None = None
    for line in text.splitlines():
        stripped = line.lstrip()
        if stripped.startswith(">>> "):
            if current is not None:
                snippets.append("\n".join(current) + "\n")
            current = [stripped[4:]]
        elif stripped.startswith("...") and current is not None:
            current.append(stripped[4:])
        else:
            if current is not None:
                snippets.append("\n".join(current) + "\n")
            current = None
    if current is not None:
        snippets.append("\n".join(current) + "\n")
    return snippets


def _strings(tree: ast.AST) -> list[str]:
    found: list[str] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Constant):
            if isinstance(node.value, str):
                found.append(node.value)
                found.extend(_doctest_snippets(node.value))
            elif isinstance(node.value, bytes):
                try:
                    found.append(node.value.decode("utf-8"))
                except UnicodeDecodeError:
                    pass
    return found


def _normalise(source: str) -> str:
    # `Path.read_text()` translates newlines, so no real input ever holds a '\r'.
    return source.replace("\r\n", "\n").replace("\r", "\n")


def main() -> None:
    seen: set[str] = set()
    mined: list[str] = []
    for path in sorted(Path(sys.argv[1]).rglob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        for candidate in _strings(tree):
            source = _normalise(candidate)
            if len(source) > MAX_LENGTH or source in seen:
                continue
            try:
                source.encode("utf-8")
            except UnicodeEncodeError:
                continue
            seen.add(source)
            mined.append(source)
    (HERE / "mined.json").write_text(
        json.dumps(mined, ensure_ascii=False, indent=0) + "\n"
    )
    print(f"mined {len(mined)} candidates")


if __name__ == "__main__":
    main()
