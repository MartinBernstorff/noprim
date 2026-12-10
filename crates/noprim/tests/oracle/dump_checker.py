"""Oracle for the Rust port of noprim_core.{checker,suppression,annotations,rules}.

Run from the repo root with the repo's Python (3.13):

    uv run python crates/noprim/tests/oracle/dump_checker.py [FILE ...]

With no files it dumps every `*.py` under `corpus/` beside this script. Each file is
checked with every rule selected, `extend_root_models=("FrozenRootModel",)`,
`exempt_typer_args=True` and `ignored_inner_classes=("Meta",)`, the configuration the
integrator should mirror on the Rust side. Output is one JSON document on stdout:

    {"files": {name: {"sites": [...], "reported": [...], "suppressed": [...],
                      "comments": [[line, text], ...], "first_code_line": n | null,
                      "error": null | [line, column, msg]}},
     "grammar": [...], "names_in_text": [...], "pytest_module": [...]}

`grammar`, `names_in_text` and `pytest_module` are the probe cases the Rust unit tests
hard-code, so a drift in either implementation shows up in one diff.
"""

import ast
import json
import sys
import tokenize
from pathlib import Path

from noprim_core import checker
from noprim_core.annotations import (
    AnnotationText,
    SymbolName,
    names_in_text,
    text_is_exactly,
)
from noprim_core.config import CheckConfig, NamePatterns, RootModelNames
from noprim_core.rules.code import Selector, Selectors
from noprim_core.rules.preset import Preset
from noprim_core.rules.registry import RULES, rule_for, selection
from noprim_core.site import Filename
from noprim_core.source import SourceCode
from noprim_core.suppression import Comment, Scope, _first_code_line, tokens_in
from noprim_types.verdict import Verdict

HERE = Path(__file__).parent


def _config() -> CheckConfig:
    return CheckConfig(
        selection=selection(
            Preset.CORE, Selectors((Selector("NOPRIM"),)), Selectors(()), Selectors(())
        ),
        extend_root_models=RootModelNames(("FrozenRootModel",)),
        exempt_typer_args=Verdict(root=True),
        ignored_inner_classes=NamePatterns(("Meta",)),
    )


def _violation(violation) -> dict:
    return {
        "code": violation.code.root,
        "line": violation.line.root,
        "column": violation.column.root,
        "surface": str(violation.surface),
        "qualname": violation.qualname.root,
        "annotation": violation.annotation.root,
        "owner": str(violation.owner),
        "message": rule_for(violation.code).message(violation).root,
    }


def _site(site) -> dict:
    return {
        "line": site.line.root,
        "column": site.column.root,
        "surface": str(site.surface),
        "qualname": site.qualname.root,
        "annotation": site.annotation.root,
        "names": sorted(site.names.root),
        "owner": str(site.owner),
        "enclosing_classes": [name.root for name in site.enclosing_classes.root],
    }


def _dump_file(path: Path) -> dict:
    source = SourceCode(path.read_text())
    filename = Filename(path.name)
    config = _config()
    try:
        tree = ast.parse(source.root, filename=filename.root)
    except SyntaxError as error:
        return {"error": [error.lineno or 1, error.offset or 1, error.msg]}
    sites = checker._sites_in(
        tree.body,
        checker.Enclosing(
            in_pytest_module=checker._is_pytest_module(filename),
            root_models=config.extend_root_models,
        ),
    )
    outcome = checker.check_source(source, filename, config)
    tokens = tokens_in(source)
    boundary = _first_code_line(tokens)
    return {
        "error": None,
        "sites": [_site(site) for site in sites],
        "reported": [_violation(v) for v in outcome.reported],
        "suppressed": [
            {**_violation(s.violation), "reason": str(s.reason)}
            for s in outcome.suppressed
        ],
        "comments": [
            [token.start[0], token.string]
            for token in tokens
            if token.type == tokenize.COMMENT
        ],
        "first_code_line": None if boundary is None else boundary.root,
    }


GRAMMAR_PROBES = [
    "#noprim:ignore",
    "#\x1cnoprim:\x1fignore\x1d",
    "# noprim: ignore[ A ,,\x1eB\x1e]",
    "# noprim: ignore[A]]",
    "# noprim: ignore[A[B]",
    "# noprim: ignore-file",
    "# noprim: ignore-file[X]",
    "# NOPRIM: ignore",
    "# noprim: ignore[A] # noprim: ignore",
    "# noprim: ignore\xa0",
    "# noprim: ignore​",
    "# noprim: ignore  [A]",
    "# noprim: ignore[]",
    "# noprim: ignore[,]",
    "## noprim: ignore",
]

NAMES_PROBES = [
    " str", "\tstr", "  \n str", "\n  str", "str\x00", "﻿str", "'  str'",
    "str\n", "\nstr", "(str\n)", "str # c", "\x0cstr", "  # c\nstr", " \x0cstr",
    "a, b", "*a", "a := str", "str;", "str\\\n", "lambda: str", "t'str'",
    "list[*Ts]", "x[a:b]", "'''str'''", "'str' 'ing'", "f'str'", "b'str'",
]

PYTEST_PROBES = [
    "test_a.py", "a_test.py", "a_test", "dir/test_a.py", "dir\\a_test.py",
    "test_dir/a.py", "a_test.py.py", "dir\nx/test_a.py", "test_x\ndir/a.py",
]


def _codes(comment: str, scope: Scope):
    found = Comment(comment).ignored_codes(scope)
    if found is None:
        return None
    return None if found.root is None else sorted(code.root for code in found.root)


def main() -> None:
    paths = [Path(arg) for arg in sys.argv[1:]] or sorted((HERE / "corpus").glob("*.py"))
    document = {
        "rules": [
            {
                "code": rule.code.root,
                "name": rule.name.root,
                "example": rule.example.root,
                "in_preset": None if rule.in_preset is None else str(rule.in_preset),
            }
            for rule in RULES
        ],
        "files": {path.name: _dump_file(path) for path in paths},
        "grammar": [
            {
                "comment": probe,
                "line": _codes(probe, Scope.LINE),
                "line_matches": Comment(probe).ignored_codes(Scope.LINE) is not None,
                "file": _codes(probe, Scope.FILE),
                "file_matches": Comment(probe).ignored_codes(Scope.FILE) is not None,
            }
            for probe in GRAMMAR_PROBES
        ],
        "names_in_text": [
            {
                "text": probe,
                "names": sorted(names_in_text(AnnotationText(probe)).root),
                "is_bool": text_is_exactly(AnnotationText(probe), SymbolName("bool")).root,
            }
            for probe in NAMES_PROBES
        ],
        "pytest_module": [
            {"filename": f, "is_pytest": checker._is_pytest_module(Filename(f)).root}
            for f in PYTEST_PROBES
        ],
    }
    json.dump(document, sys.stdout, indent=1, ensure_ascii=False)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
