# ruff: noqa: T201, PLR2004, PLR0912, PLR0124, INP001
"""Generate the `ast.unparse` oracle corpus and the printable-codepoint table.

Run from the repo root with the repo's Python 3.13:

    uv run python crates/noprim/tests/unparse_fixtures/generate.py

Writes:
* `crates/noprim/tests/unparse_fixtures/corpus.json`: `[[source, expected], ...]`
  where `source` parses as a single expression and `expected` is
  `ast.unparse` of it.
* `crates/noprim/src/unparse/printable.rs`: ranges of codepoints for which
  `str.isprintable()` is False.
"""

import ast
import json
import random
import struct
import sys
import warnings
from pathlib import Path

sys.dont_write_bytecode = True

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
sys.path.insert(0, str(HERE))

from handwritten import SNIPPETS  # noqa: E402

assert sys.version_info[:2] == (3, 13), sys.version

SITE_PACKAGES = REPO / ".venv" / "lib" / "python3.13" / "site-packages"
PER_CATEGORY_CAP = 2000


def dump(node: ast.AST) -> str:
    return ast.dump(node, include_attributes=False)


def as_eval_source(segment: str, node: ast.expr) -> str | None:
    """Text that parses (eval mode) to exactly `node`, or None."""
    want = dump(node)
    for candidate in (segment, f"({segment})"):
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                got = ast.parse(candidate, mode="eval").body
        except (SyntaxError, ValueError):
            continue
        if dump(got) == want:
            return candidate
    return None


def has_surrogate(text: str) -> bool:
    return any(0xD800 <= ord(c) <= 0xDFFF for c in text)


def handwritten_entries() -> list[tuple[str, str]]:
    entries = []
    for snippet in SNIPPETS:
        node = ast.parse(snippet, mode="eval").body
        entries.append((snippet, ast.unparse(node)))
    return entries


def non_printable_boundaries() -> list[int]:
    """Codepoints on either side of every printable/non-printable transition."""
    boundaries: set[int] = set()
    previous = True
    for cp in range(0x110000):
        printable = chr(cp).isprintable()
        if printable != previous:
            boundaries.update((cp - 1, cp))
        previous = printable
    return sorted(cp for cp in boundaries if not 0xD800 <= cp <= 0xDFFF)


def fuzz_entries() -> list[tuple[str, str]]:
    """Seeded random literals and f-strings stressing repr and quote selection."""
    rng = random.Random(20261209)
    sources: list[str] = []

    # Floats and imaginaries from random bit patterns, spelled several ways.
    for _ in range(1500):
        bits = rng.getrandbits(63)  # sign bit clear: literals are never negative
        value = struct.unpack("<d", bits.to_bytes(8, "little"))[0]
        if value != value or value == float("inf"):
            continue
        sources += [repr(value), f"{value:.17e}", f"{value:.25g}", f"{value!r}j"]
    for exponent in range(-330, 330):
        sources += [f"1e{exponent}", f"9.99e{exponent}", f"{rng.random()}e{exponent}"]
    for digits in range(1, 25):
        mantissa = "".join(rng.choice("0123456789") for _ in range(digits))
        sources += [f"{mantissa}.0", f"0.{mantissa}", f"{mantissa}.{mantissa}j"]

    # Ints in every base, with underscores, around the u64 boundary and beyond.
    for bits in (1, 8, 32, 63, 64, 65, 100, 200, 1000):
        for _ in range(4):
            value = rng.getrandbits(bits)
            sources += [str(value), hex(value), oct(value), bin(value), f"{value:_}"]
            sources.append("0x" + f"{value:_x}")
    sources += [str(2**64 - 1), str(2**64), hex(2**64), "0XFF", "0O17", "0B1"]

    # Every boundary of the non-printable table, in str literals and f-strings.
    codepoints = non_printable_boundaries()
    backslash = "\\"
    for index in range(0, len(codepoints), 32):
        escaped = "".join(
            f"{backslash}U{cp:08x}" for cp in codepoints[index : index + 32]
        )
        sources += [f"'{escaped}'", f"f'{escaped}{{x}}'", f"f'{{x:{escaped}}}'"]
    sources.append("b'" + "".join(f"{backslash}x{b:02x}" for b in range(256)) + "'")

    # Random f-strings mixing quotes, escapes, braces and nested strings.
    literal_bits = [
        "a",
        "'",
        '"',
        r"\n",
        r"\t",
        r"\\",
        "{{",
        "}}",
        "é",
        r"\x00",
        r"\u2028",
        " ",
    ]
    plain_bits = ["a", "'", '"', r"\n", r"\t", r"\\", "{", "}", "é", " "]
    field_bits = [
        "{x}",
        "{x!r}",
        "{x!s}",
        "{x:>10}",
        "{x=}",
        "{x = !s}",
        "{x=:^{w}}",
        "{'a'}",
        '{"b"}',
        "{x['k']}",
        "{x:{y}}",
        "{x:'}",
        '{x:"}',
        "{'''a'''}",
        "{f'{y}'}",
        "{x:%H}",
        "{ {1: 2} }",
        "{x!r:{y}}",
        "{'\\n'}",
        "{x:\\n}",
    ]
    quotes = ["'", '"', "'''", '"""']
    for _ in range(9000):
        quote = rng.choice(quotes)
        body = "".join(
            rng.choice(literal_bits if rng.random() < 0.55 else field_bits)
            for _ in range(rng.randint(0, 6))
        )
        text = f"f{quote}{body}{quote}"
        if rng.random() < 0.3:
            other_quote = rng.choice(quotes)
            other = "".join(rng.choice(plain_bits) for _ in range(rng.randint(0, 3)))
            other = f"{other_quote}{other}{other_quote}"
            text = f"{text} {other}" if rng.random() < 0.5 else f"{other} {text}"
        sources.append(text)

    entries = []
    seen: set[str] = set()
    for source in sources:
        if source in seen:
            continue
        seen.add(source)
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                node = ast.parse(source, mode="eval").body
        except (SyntaxError, ValueError):
            continue
        expected = ast.unparse(node)
        if has_surrogate(expected):
            continue
        entries.append((source, expected))
    print(f"fuzz: {len(entries)}", file=sys.stderr)
    return entries


def site_package_entries() -> list[tuple[str, str]]:
    categories: dict[str, list[tuple[str, str]]] = {
        "annotation": [],
        "fstring": [],
        "string": [],
        "number": [],
        "lambda": [],
        "comprehension": [],
        "boolop": [],
        "binop": [],
        "call": [],
        "subscript": [],
        "other": [],
    }
    seen: set[str] = set()

    def add(category: str, source: str, node: ast.expr) -> None:
        if category != "annotation" and len(categories[category]) >= PER_CATEGORY_CAP:
            return
        segment = ast.get_source_segment(source, node)
        if segment is None or segment in seen or len(segment) > 2000:
            return
        seen.add(segment)
        text = as_eval_source(segment, node)
        if text is None:
            return
        expected = ast.unparse(node)
        if has_surrogate(text) or has_surrogate(expected):
            return
        categories[category].append((text, expected))

    for path in sorted(SITE_PACKAGES.rglob("*.py")):
        try:
            source = path.read_text(encoding="utf-8")
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                tree = ast.parse(source)
        except (SyntaxError, UnicodeDecodeError, ValueError):
            continue
        for node in ast.walk(tree):
            if isinstance(node, ast.arg) and node.annotation is not None:
                add("annotation", source, node.annotation)
            elif (
                isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
                and node.returns
            ):
                add("annotation", source, node.returns)
            elif isinstance(node, ast.AnnAssign):
                add("annotation", source, node.annotation)
            elif isinstance(node, ast.JoinedStr):
                add("fstring", source, node)
            elif isinstance(node, ast.Constant) and isinstance(
                node.value, (str, bytes)
            ):
                add("string", source, node)
            elif isinstance(node, ast.Constant) and isinstance(
                node.value, (int, float, complex)
            ):
                add("number", source, node)
            elif isinstance(node, ast.Lambda):
                add("lambda", source, node)
            elif isinstance(
                node, (ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)
            ):
                add("comprehension", source, node)
            elif isinstance(node, (ast.BoolOp, ast.Compare, ast.UnaryOp, ast.IfExp)):
                add("boolop", source, node)
            elif isinstance(node, ast.BinOp):
                add("binop", source, node)
            elif isinstance(node, ast.Call):
                add("call", source, node)
            elif isinstance(node, ast.Subscript):
                add("subscript", source, node)
            elif isinstance(
                node,
                (
                    ast.Await,
                    ast.Yield,
                    ast.YieldFrom,
                    ast.NamedExpr,
                    ast.Dict,
                    ast.Set,
                    ast.Tuple,
                    ast.List,
                    ast.Starred,
                ),
            ):
                add("other", source, node)

    for name, items in categories.items():
        print(f"{name}: {len(items)}", file=sys.stderr)
    return [entry for items in categories.values() for entry in items]


def hex_literal(value: int) -> str:
    """A Rust hex literal, digit-grouped once it is long enough for clippy to ask."""
    digits = f"{value:04X}"
    return "0x" + (f"{value:_X}" if len(digits) > 5 else digits)


def write_printable_table() -> None:
    ranges: list[tuple[int, int]] = []
    start = None
    for cp in range(0x110000 + 1):
        nonprintable = cp <= 0x10FFFF and not chr(cp).isprintable()
        if nonprintable and start is None:
            start = cp
        elif not nonprintable and start is not None:
            ranges.append((start, cp - 1))
            start = None
    lines = [
        "// @generated by crates/noprim/tests/unparse_fixtures/generate.py; do not edit.",
        f"/// Codepoint ranges where `CPython` {sys.version.split()[0]} `str.isprintable()` is False.",
        "pub const NON_PRINTABLE: &[(u32, u32)] = &[",
    ]
    lines += [f"    ({hex_literal(a)}, {hex_literal(b)})," for a, b in ranges]
    lines.append("];")
    out = REPO / "crates" / "noprim" / "src" / "unparse" / "printable.rs"
    out.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main() -> None:
    entries = handwritten_entries() + fuzz_entries() + site_package_entries()
    (HERE / "corpus.json").write_text(
        json.dumps(entries, ensure_ascii=False, indent=0) + "\n", encoding="utf-8"
    )
    print(f"corpus: {len(entries)} entries", file=sys.stderr)
    write_printable_table()


if __name__ == "__main__":
    main()
