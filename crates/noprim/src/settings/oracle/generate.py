"""Regenerates the oracle corpora the Rust tests in `settings/tests.rs` and
`gitignore.rs` compare against. Run from the repo root:

    uv run python crates/noprim/src/settings/oracle/generate.py

Everything is seeded, so a rerun only changes the files if Python's behaviour did.
"""

import json
import random
import tempfile
import tomllib
from pathlib import Path

import pathspec
from pydantic import ValidationError

from noprim_core.rules.preset import Preset
from noprim_core.settings import Settings
from noprim_io.paths import ExistingDirectory
from noprim_io.settings import load_settings

HERE = Path(__file__).parent


# ---------------------------------------------------------------- gitignore


def gitignore_corpus(rng: random.Random) -> list[dict[str, object]]:
    atoms = [
        "a", "b", "c", "*", "**", "?", "a*", "*.py", "x?z", "[ab]", "[!a]", "[^a]",
        "[]a]", "[a-c]", "[!]a]", "[a-]", "[-a]", "\\*", "\\!", "\\#", "\\[", "[",
        "]", "a\\ ", "a ", " a", ".", "..", "test_*", "Foo", "foo.bar", "*.bar",
        "[[]", "[\\]]", "[a\\]", "é", "#x", "!", "\\", "[z-a]",
    ]
    names = ["a", "b", "c", "x", "xyz", "xaz", "test_a.py", "a.py", "Foo", "foo.bar",
             "*", "!", "#x", "[", "]", "a ", " a", "é", ".", "..", "-", "\\", "a\\"]
    cases = []
    seen = set()
    for _ in range(4000):
        lines = []
        for _ in range(rng.randint(1, 3)):
            segs = [rng.choice(atoms) for _ in range(rng.randint(1, 3))]
            line = "/".join(segs)
            if rng.random() < 0.2:
                line = "/" + line
            if rng.random() < 0.2:
                line = line + "/"
            if rng.random() < 0.25:
                line = "!" + line
            if rng.random() < 0.05:
                line = line + "  "
            lines.append(line)
        key = tuple(lines)
        if key in seen:
            continue
        seen.add(key)
        try:
            spec = pathspec.PathSpec.from_lines("gitignore", lines)
        except Exception as error:  # noqa: BLE001
            cases.append({"lines": lines, "error": type(error).__name__})
            continue
        paths = set()
        for _ in range(12):
            parts = [rng.choice(names) for _ in range(rng.randint(1, 4))]
            path = "/".join(parts)
            if rng.random() < 0.3:
                path += "/"
            if rng.random() < 0.05:
                path = "./" + path
            if rng.random() < 0.05:
                path = "/" + path
            if rng.random() < 0.03:
                path += "\n"
            paths.add(path)
        paths.update({"", "a", "a/", "a/b", "\n"})
        cases.append(
            {"lines": lines, "matches": [[p, spec.match_file(p)] for p in sorted(paths)]}
        )
    return cases


# ---------------------------------------------------------------- toml + settings

HANDWRITTEN = [
    "",
    'deny = ["Enum"]\n',
    'allow = ["str"]\ndeny = ["Enum"]\n',
    'allow = "int"\n',
    "allow = [1, 2.5, true, 1979-05-27]\n",
    'allow = ["int"]\ndeny = ["int"]\n',
    'allow = ["Any"]\n',
    'allow = ["Enum"]\n',
    'allow = [""]\n',
    'deny = [""]\n',
    'select = ["NOPRIM999"]\n',
    'ignore = ["X", "Y"]\nselect = ["Z"]\nextend-select = ["W"]\n',
    'extend_select = ["NOPRIM007"]\n',
    'extend-select = ["NOPRIM007"]\nextend_select = [1]\n',
    'preset = "core"\n',
    'preset = "CORE"\n',
    "preset = 1\n",
    "preset = true\n",
    "preset = 1.0\n",
    "preset = [\"core\"]\n",
    "exempt-typer-args = true\n",
    'exempt-typer-args = "yes"\n',
    'exempt-typer-args = "TRUE"\n',
    'exempt-typer-args = " yes"\n',
    'exempt-typer-args = "maybe"\n',
    "exempt-typer-args = 0\n",
    "exempt-typer-args = 1\n",
    "exempt-typer-args = 2\n",
    "exempt-typer-args = -1\n",
    "exempt-typer-args = 9223372036854775807\n",
    "exempt-typer-args = 9223372036854775808\n",
    "exempt-typer-args = -9223372036854775808\n",
    "exempt-typer-args = -9223372036854775809\n",
    "exempt-typer-args = 1.0\n",
    "exempt-typer-args = 0.0\n",
    "exempt-typer-args = -0.0\n",
    "exempt-typer-args = 2.0\n",
    "exempt-typer-args = -1.0\n",
    "exempt-typer-args = 1.5\n",
    "exempt-typer-args = 1e300\n",
    "exempt-typer-args = 1e19\n",
    "exempt-typer-args = 9.2e18\n",
    "exempt-typer-args = inf\n",
    "exempt-typer-args = nan\n",
    "exempt-typer-args = 1979-05-27\n",
    "exempt-typer-args = 07:32:00\n",
    "exempt-typer-args = []\n",
    "exempt-typer-args = {}\n",
    '[[per-path]]\npaths = ["legacy/**"]\nallow = ["str"]\n',
    '[[per-path]]\nallow = ["str"]\n',
    '[[per-path]]\npaths = "a"\n',
    '[[per-path]]\npaths = ["a"]\nbogus = 1\n',
    '[[per-path]]\npaths = ["a", "b"]\nallow = ["Enum"]\n',
    '[[per-path]]\npaths = ["a"]\nallow = ["int"]\ndeny = ["int"]\n',
    '[[per-path]]\npaths = ["a"]\nignore = ["NOPRIM999"]\n',
    '[[per-path]]\npaths = ["a"]\nallow = ["Any"]\n',
    'deny = ["Enum"]\n[[per-path]]\npaths = ["a"]\nallow = ["Enum"]\n',
    'per-path = [1, {paths = ["x"], per-path = 1}, "s"]\n',
    'per-path = {a = 1}\n',
    'per_path = [{paths = "a"}]\nper-path = 3\n',
    'bogus = 1\nallow = "x"\n',
    'allow = "x"\nbogus = 1\ndeny = 5\nzzz = 2\nper-path = [{zz = 1, allow = 3}]\n',
    'allow = ["' + "x" * 100 + '"]\n',
    'allow = "' + "é" * 60 + '"\n',
    'allow = "' + "a" * 15 + "é" * 10 + "b" * 15 + '"\n',
    'allow = "' + "😀" * 15 + '"\n',
    'allow = "it\'s"\n',
    "allow = 'a\"b'\n",
    'allow = "tab\\there\\n\\u0000\\u007f\\u0080\\u200b\\U0001F600"\n',
    "allow = 1979-05-27T07:32:00Z\n",
    "allow = 1979-05-27T07:32:00-07:00\n",
    "allow = 1979-05-27T07:32:00+05:30\n",
    "allow = 1979-05-27T07:32:00.999999\n",
    "allow = 1979-05-27 07:32:00.1234567-00:00\n",
    "allow = 1979-05-27T00:00:00+00:00\n",
    "allow = 07:32:00\n",
    "allow = 00:00:00.5\n",
    "allow = 0x_dead\n",
    "allow = 0xdead_BEEF\n",
    "allow = 0o777\n",
    "allow = 0b1010\n",
    "allow = 99999999999999999999999999\n",
    "allow = -0\n",
    "allow = +12\n",
    "allow = 1_000.5e-3\n",
    "allow = 1e16\n",
    "allow = 6.02e23\n",
    "allow = -inf\n",
    "allow = +nan\n",
    "allow = 1e400\n",
    "allow = 0.1\n",
    "allow = { a = [1, { b = 'c' }] }\n",
    "allow = [[1], []]\n",
    "allow = 2000-02-30\n",
    "allow = 0000-01-01\n",
    "allow = 2000-02-29\n",
    "allow = 1900-02-29\n",
    "deny = [\n",
    "deny = [\"a\" \"b\"]\n",
    "a = 1\nb = x\n",
    "= 1\n",
    "a = 1 b\n",
    "[a]\n[a]\n",
    "[a]\nb = 1\n[a.b]\n",
    "a = {b = 1}\na.c = 2\n",
    "a = [1]\n[[a]]\n",
    "[[a]]\n[a]\n",
    "a.b = 1\n[a]\n",
    "a = \"\\q\"\n",
    "a = \"\\u12\"\n",
    "a = \"\\uD800\"\n",
    "a = \"unterminated\n",
    "a = 'unterminated\n",
    "a = '''x\n",
    'a = """x\n',
    "a = \"tab\there\"\n",
    "a = \"ctrl\x01\"\n",
    "# comment \x01\n",
    "a = 1 # ok\r\nb = 2\r\n",
    "a = 1\rb = 2\n",
    "a = {b = 1, b = 2}\n",
    "a = {b = 1,}\n",
    "a = {b = [1], b.c = 2}\n",
    "a = [1,,2]\n",
    "a = [1 # c\n, 2]\n",
    "[a\n",
    "[[a]\n",
    "[a b]\n",
    "\"a\".'b' = 1\n",
    "a = \"\"\"\nline\\\n   continued\"\"\"\n",
    "a = '''x''''\n",
    "a = \"\"\"x\"\"\"\"\"\n",
    "a = \"\"\"x\\  y\"\"\"\n",
    "a = 00\n",
    "a = 1__0\n",
    "a = 1.\n",
    "a = .5\n",
    "a = 1e\n",
    "a = tru\n",
    "a = 1979-05-27T\n",
    "a = 1979-05-27T07:32\n",
    "a = 24:00:00\n",
    "\ufeffa = 1\n",
    "a = \"\\U0010FFFF\"\n",
    "a = \"\\U00110000\"\n",
    "[tool.noprim]\ndeny = [\"Enum\"]\n",
    "[tool]\nnoprim = 5\n",
    "[tool.noprim]\n",
    "[tool.other]\nx = 1\n",
    "tool = 1\n",
    "[project]\nname = \"app\"\n",
    "[tool.noprim]\nallow = [1]\n[tool.noprim.per-path]\nx = 1\n",
    "[tool.noprim]\nselect = [\"NOPRIM00\"]\n",
    "[tool.noprim]\na = 1\rb = 2\n",
    "[tool.noprim]\nignore_names = [\"value\"]\n",
]

FUZZ_ALPHABET = list("[]{}=.,\"'#\n \t\\-_+:0123456789aetfxnTZz") + ["\r", "\x00", "é", "\"\"\"", "'''"]


def mutated(rng: random.Random, text: str) -> str:
    chars = list(text)
    for _ in range(rng.randint(1, 3)):
        op = rng.random()
        index = rng.randint(0, len(chars)) if chars else 0
        if op < 0.4 and chars:
            del chars[min(index, len(chars) - 1)]
        elif op < 0.8:
            chars.insert(index, rng.choice(FUZZ_ALPHABET))
        elif chars:
            chars[min(index, len(chars) - 1)] = rng.choice(FUZZ_ALPHABET)
    return "".join(chars)


VALUES = [
    '"int"', '["int"]', '["str", "Enum"]', "[1]", '["Any"]', '["Enum"]', '[""]', "true",
    "1", "2.5", "{}", "[]", '["NOPRIM001"]', '["NOPRIM9"]', '"core"', '"all"', '"x"',
    '["**/*.py", "!src/**"]', "[{paths = [\"a\"]}]", "[{paths = [\"a\"], allow = [\"str\"]}]",
    "[{allow = [\"Enum\"], paths = [\"a/**\"]}]", "1979-05-27", '["Flag", 3, "x"]',
]
KEYS = [
    "allow", "deny", "ignore", "select", "extend-select", "extend_select", "preset",
    "exempt-typer-args", "per-path", "exclude", "ignore-names", "ignore_param_names",
    "ignore-attribute-names", "ignore-inner-classes", "extend-root-models", "bogus",
]


def generated_documents(rng: random.Random) -> list[str]:
    docs = []
    for _ in range(1500):
        keys = rng.sample(KEYS, rng.randint(1, 4))
        docs.append("".join(f"{key} = {rng.choice(VALUES)}\n" for key in keys))
    return docs


def outcome(text: str) -> dict[str, object]:
    try:
        parsed = tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        return {"toml_error": str(error)}
    result: dict[str, object] = {"repr": repr(parsed)}
    try:
        result["dump"] = Settings.model_validate(parsed).model_dump(mode="json")
    except ValidationError as error:
        result["error"] = str(error)
    return result


def loaded(name: str, data: bytes) -> dict[str, object]:
    """load_settings in a fresh repo whose only config is `name`."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        (root / ".git").mkdir()
        (root / name).write_bytes(data)
        try:
            settings = load_settings(ExistingDirectory(root))
        except (OSError, tomllib.TOMLDecodeError, ValidationError) as error:
            return {"error": str(error).replace(str(root), "<ROOT>")}
        except Exception as error:  # noqa: BLE001
            return {"crash": type(error).__name__}
        return {
            "dump": settings.settings.model_dump(mode="json"),
            "anchored": settings.anchor is not None,
        }


def toml_corpus(rng: random.Random) -> list[dict[str, object]]:
    texts = list(HANDWRITTEN)
    for _ in range(3000):
        texts.append(mutated(rng, rng.choice(HANDWRITTEN)))
    texts.extend(generated_documents(rng))
    unique = list(dict.fromkeys(texts))
    return [{"text": text, **outcome(text)} for text in unique]


def files_corpus(rng: random.Random) -> list[dict[str, object]]:
    texts = [t for t in HANDWRITTEN]
    texts += [mutated(rng, rng.choice(HANDWRITTEN)) for _ in range(300)]
    texts += ["[tool.noprim]\n" + t for t in rng.sample(HANDWRITTEN, 60)]
    out = []
    for text in dict.fromkeys(texts):
        data = text.encode("utf-8", "surrogatepass")
        for name in ("noprim.toml", "pyproject.toml"):
            out.append({"name": name, "text": text, **loaded(name, data)})
    return out


# ---------------------------------------------------------------- overrides


def overrides_corpus(rng: random.Random) -> list[dict[str, object]]:
    bases = [
        "",
        'select = ["NOPRIM001"]\nexempt-typer-args = true\n',
        '[[per-path]]\npaths = ["a/**"]\nallow = ["int"]\n',
        'deny = ["Enum"]\nignore-names = ["x"]\n[[per-path]]\npaths = ["legacy/**", "b"]\nignore = ["NOPRIM002"]\n',
        'allow = ["str"]\nexclude = ["build/**"]\nextend-root-models = ["Frozen"]\n',
    ]
    options = {
        "allow": [["int"], ["Any"], ["Enum"], ["str"], [""]],
        "deny": [["int"], ["Enum"], ["str"]],
        "ignore": [["NOPRIM999"], ["NOPRIM002"]],
        "select": [["NOPRIM9"], ["NOPRIM001"]],
        "extend_select": [["X"], ["NOPRIM007"]],
        "ignore_names": [["value"], ["a", "b"]],
        "exclude": [["x"]],
        "extend_root_models": [["M"]],
        "preset": ["core", "all"],
        "exempt_typer_args": [True, False],
    }
    cases = []
    for _ in range(600):
        base = rng.choice(bases)
        keys = rng.sample(sorted(options), rng.randint(1, 4))
        overrides = {key: rng.choice(options[key]) for key in keys}
        settings = Settings.model_validate(tomllib.loads(base))
        python = {
            key: Preset(value) if key == "preset" else value
            for key, value in overrides.items()
        }
        case: dict[str, object] = {"base": base, "overrides": overrides}
        try:
            merged = Settings.model_validate(settings.model_dump() | python)
            case["dump"] = merged.model_dump(mode="json")
        except ValidationError as error:
            case["error"] = str(error)
        cases.append(case)
    return cases


def main() -> None:
    rng = random.Random(20261209)
    corpora = {
        "gitignore.json": gitignore_corpus(rng),
        "toml.json": toml_corpus(rng),
        "files.json": files_corpus(rng),
        "overrides.json": overrides_corpus(rng),
    }
    for name, corpus in corpora.items():
        (HERE / name).write_text(json.dumps(corpus, ensure_ascii=False, indent=0) + "\n")
        print(name, len(corpus))


if __name__ == "__main__":
    main()
