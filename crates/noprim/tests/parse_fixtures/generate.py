# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Record what CPython says about every corpus entry, for `parse.rs`'s fixture tests.

Usage: uv run python generate.py

Writes `syntax.json` (one `[category, source, expected]` per case, `expected` being
null when `ast.parse` accepts and `[lineno or 1, offset or 1, msg]` otherwise) and
`decode.json` (one `[hex bytes, expected]` per case, `expected` being `{"ok": text}`
or `{"err": reason}`), and `warnings.json`, mapping each source that warns (or parses
differently when warnings are errors) to `[[[lineno, msg], ...], expected under
-W error]`. Both mirror `noprim_io.check._check_one`: the source is read
back from a real file and parsed under that file's name.
"""

import ast
import json
import sys
import tempfile
import warnings
from pathlib import Path

HERE = Path(__file__).parent
sys.path.insert(0, str(HERE))

import handwritten  # noqa: E402


def _expected(path: Path, source: str, action: str = "always") -> list[object] | None:
    return _parsed(path, source, action)[0]


def _parsed(path: Path, source: str, action: str) -> tuple[list[object] | None, list]:
    path.write_text(source, encoding="utf-8", newline="")
    with warnings.catch_warnings(record=True) as raised:
        warnings.simplefilter(action)
        try:
            ast.parse(source, filename=str(path))
        except SyntaxError as error:
            line = error.lineno if error.lineno is not None else 1
            column = error.offset if error.offset is not None else 1
            return [line, column, error.msg], _warned(raised)
    return None, _warned(raised)


def _warned(raised: list[warnings.WarningMessage]) -> list[list[object]]:
    return [[w.lineno, str(w.message)] for w in raised if w.category is SyntaxWarning]


def _decoded(path: Path, raw: bytes) -> dict[str, str]:
    path.write_bytes(raw)
    try:
        return {"ok": path.read_text()}
    except UnicodeDecodeError as error:
        return {"err": error.reason}


def main() -> None:
    mined = json.loads((HERE / "mined.json").read_text())
    cases = (
        [("valid", source) for source in handwritten.VALID]
        + [("invalid", source) for source in handwritten.INVALID]
        + [("warn", source) for source in handwritten.WARN]
        + [("mined", source) for source in mined]
        + [("fuzz", source) for source in json.loads((HERE / "fuzz.json").read_text())]
    )
    syntax: list[list[object]] = []
    warned_by: dict[str, list[object]] = {}
    seen: set[str] = set()
    skipped = 0
    with tempfile.TemporaryDirectory() as scratch:
        path = Path(scratch) / "case.py"
        for category, raw_source in cases:
            # `parse_module` only ever sees `read_text()` output, which has no '\r'.
            source = raw_source.replace("\r\n", "\n").replace("\r", "\n")
            if source in seen:
                continue
            seen.add(source)
            try:
                expected, warned = _parsed(path, source, "always")
                as_error = _expected(path, source, "error")
            except (RecursionError, MemoryError, ValueError):
                # noprim itself crashes on these, so there is no behaviour to match.
                skipped += 1
                continue
            syntax.append([category, source, expected])
            if warned or as_error != expected:
                warned_by[source] = [warned, as_error]
        decode = [[raw.hex(), _decoded(path, raw)] for raw in handwritten.DECODE]
    (HERE / "syntax.json").write_text(
        json.dumps(syntax, ensure_ascii=False, indent=0) + "\n"
    )
    (HERE / "decode.json").write_text(
        json.dumps(decode, ensure_ascii=False, indent=0) + "\n"
    )
    (HERE / "warnings.json").write_text(
        json.dumps(warned_by, ensure_ascii=False, indent=0) + "\n"
    )
    failing = sum(1 for _, _, expected in syntax if expected is not None)
    print(
        f"{len(syntax)} syntax cases ({failing} rejected, {skipped} skipped), "
        f"{len(decode)} decode cases"
    )


if __name__ == "__main__":
    main()
