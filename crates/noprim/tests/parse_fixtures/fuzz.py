# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Generate `fuzz.json`: seeded mutations of windows of real Python files.

Usage: uv run python fuzz.py COUNT DIR [DIR ...]

Each candidate is a window of 1-25 lines from a `.py` file under DIR, with one to three
edits of the kinds people make by accident: a dropped or doubled bracket, quote, colon
or comma, a stray character, a broken indent, a truncated file. The oracle in
`generate.py` decides what CPython makes of each.
"""

import json
import random
import textwrap
import sys
from pathlib import Path

HERE = Path(__file__).parent
STRAYS = list("()[]{}:,.;=+-*/%@!~^&|<>'\"\\#$?` \t\n") + [
    " ",
    "€",
    "é",
    "0",
    "1",
    "_",
    "f'",
    "b'",
]
WORDS = [
    "if",
    "else",
    "def",
    "class",
    "lambda",
    "yield",
    "await",
    "async",
    "not",
    "in",
    "is",
    "print",
    "return",
    "for",
    "with",
    "as",
    "match",
    "case",
    "type",
    "None",
    "True",
    ":=",
    "**",
    "*",
    "->",
    "...",
    "from",
    "import",
    "global",
    "del",
    "pass",
    "f'{x}'",
    "'''",
]


def _mutate(rng: random.Random, text: str) -> str:
    kind = rng.randrange(10)
    if not text:
        return rng.choice(STRAYS)
    i = rng.randrange(len(text))
    lines = text.split("\n")
    if kind == 0:
        return text[:i] + text[i + 1 :]
    if kind == 1:
        return text[:i] + rng.choice(STRAYS) + text[i:]
    if kind == 2:
        return text[:i] + rng.choice(STRAYS) + text[i + 1 :]
    if kind == 3:
        return text[:i]
    if kind == 4:
        j = rng.randrange(len(lines))
        del lines[j]
        return "\n".join(lines)
    if kind == 5:
        j = rng.randrange(len(lines))
        lines[j] = rng.choice([" ", "  ", "\t", "    "]) + lines[j]
        return "\n".join(lines)
    if kind == 6:
        j = rng.randrange(len(lines))
        lines[j] = lines[j].lstrip()[: rng.randrange(3)] + lines[j].lstrip()
        return "\n".join(lines)
    if kind == 7:
        return text[:i] + " " + rng.choice(WORDS) + " " + text[i:]
    if kind == 8:
        brackets = [k for k, c in enumerate(text) if c in "()[]{}:,'\""]
        if brackets:
            k = rng.choice(brackets)
            return text[:k] + text[k + 1 :]
        return text
    j = rng.randrange(len(lines))
    lines.insert(j, lines[j])
    return "\n".join(lines)


def main() -> None:
    count = int(sys.argv[1])
    rng = random.Random(20261209)
    files = sorted(p for root in sys.argv[2:] for p in Path(root).rglob("*.py"))
    out: list[str] = []
    seen: set[str] = set()
    while len(out) < count:
        path = rng.choice(files)
        try:
            lines = path.read_text(encoding="utf-8").split("\n")
        except (UnicodeDecodeError, OSError):
            continue
        start = rng.randrange(len(lines))
        chosen = lines[start : start + rng.randrange(1, 26)]
        # Start where the window is least indented, so that mutations rather than the
        # cut itself make the errors.
        indents = [len(line) - len(line.lstrip()) for line in chosen if line.strip()]
        if not indents or indents[0] != min(indents):
            continue
        window = textwrap.dedent("\n".join(chosen)) + "\n"
        for _ in range(rng.choice([1, 1, 1, 2, 3])):
            window = _mutate(rng, window)
        window = window.replace("\r\n", "\n").replace("\r", "\n").replace("\0", "")
        if len(window) > 800 or window in seen:
            continue
        seen.add(window)
        out.append(window)
    (HERE / "fuzz.json").write_text(
        json.dumps(out, ensure_ascii=False, indent=0) + "\n"
    )
    print(f"{len(out)} fuzz cases")


if __name__ == "__main__":
    main()
