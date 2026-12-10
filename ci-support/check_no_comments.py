import re
import sys
from pathlib import Path
from typing import NewType

RAW_STRING = re.compile(r'b?r(#*)"')
CHAR = re.compile(r"b?'(\\.[^']*|[^\\'])'")

RustSource = NewType("RustSource", str)
Offset = NewType("Offset", int)
Line = NewType("Line", int)


def comment_lines(source: RustSource) -> list[Line]:
    found: list[Line] = []
    i = 0
    while i < len(source):
        rest = source[i:]
        if rest.startswith(("//", "/*")):
            found.append(Line(source.count("\n", 0, i) + 1))
            end = source.find("\n" if rest.startswith("//") else "*/", i)
            i = len(source) if end == -1 else end + 1
        elif (raw := RAW_STRING.match(source, i)) and not _ident_before(
            source, Offset(i)
        ):
            close = '"' + raw.group(1)
            end = source.find(close, raw.end())
            i = len(source) if end == -1 else end + len(close)
        elif rest.startswith(('"', 'b"')):
            i = source.index('"', i) + 1
            while i < len(source) and source[i] != '"':
                i += 2 if source[i] == "\\" else 1
            i += 1
        elif (char := CHAR.match(source, i)) and not _ident_before(source, Offset(i)):
            i = char.end()
        else:
            i += 1
    return found


def _ident_before(source: RustSource, i: Offset) -> bool:
    return i > 0 and (source[i - 1].isalnum() or source[i - 1] == "_")


def main() -> None:
    root = Path(__file__).resolve().parents[1]
    offenders = [
        f"{path.relative_to(root)}:{line}"
        for path in sorted((root / "crates").rglob("*.rs"))
        if "target" not in path.relative_to(root).parts
        for line in comment_lines(RustSource(path.read_text(encoding="utf-8")))
    ]
    if offenders:
        sys.exit("comments are banned in Rust code:\n" + "\n".join(offenders))


if __name__ == "__main__":
    main()
