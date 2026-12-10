# Dev tooling that records fixtures for parse.rs; never shipped.
# noprim: ignore-file
"""Generate `src/parse/grammar.rs` from CPython's `Grammar/python.gram`.

Usage: uv run python gen_grammar.py <path to a CPython 3.13 checkout>

The checkout needs `Grammar/python.gram` and `Tools/peg_generator`. CPython's own
`pegen` reads the grammar and finds the left-recursive leaders, so the Rust interpreter
in `src/parse/peg.rs` walks exactly the rules, alternatives and lookaheads CPython's
generated parser does. Actions are kept as their C text; `src/parse/actions.rs`
evaluates the subset of C they use.
"""

import sys
import tokenize
from pathlib import Path

OUT = Path(__file__).parents[2] / "src" / "parse" / "grammar.rs"


def main() -> None:
    cpython = Path(sys.argv[1])
    sys.path.insert(0, str(cpython / "Tools" / "peg_generator"))
    from pegen import grammar as G
    from pegen.grammar_parser import GeneratedParser
    from pegen.python_generator import PythonParserGenerator
    from pegen.tokenizer import Tokenizer

    gram = cpython / "Grammar" / "python.gram"
    with gram.open() as f:
        grammar = GeneratedParser(
            Tokenizer(tokenize.generate_tokens(f.readline))
        ).start()
    # Constructing a generator computes nullables, left recursion and leaders.
    PythonParserGenerator(grammar, None)

    names = list(grammar.rules)
    index = {name: i for i, name in enumerate(names)}
    actions: list[str] = []
    keywords: set[str] = set()
    soft_keywords: set[str] = set()
    tokens = {
        "NAME",
        "NUMBER",
        "STRING",
        "FSTRING_START",
        "FSTRING_MIDDLE",
        "FSTRING_END",
        "NEWLINE",
        "INDENT",
        "DEDENT",
        "ENDMARKER",
        "TYPE_COMMENT",
        "SOFT_KEYWORD",
    }

    def rs_str(text: str) -> str:
        return '"' + text.replace("\\", "\\\\").replace('"', '\\"') + '"'

    def uses_extra(rhs: "G.Rhs") -> bool:
        return any(alt.action and "EXTRA" in alt.action for alt in rhs.alts)

    def expr(node: object) -> str:
        if isinstance(node, G.NameLeaf):
            if node.value in index:
                return f"Expr::Rule({index[node.value]})"
            if node.value in tokens:
                return f"Expr::Tok(TokType::{node.value.title().replace('_', '')})"
            raise SystemExit(f"unknown name {node.value}")
        if isinstance(node, G.StringLeaf):
            value = node.value[1:-1]
            if value.isidentifier():
                if node.value[0] == '"':
                    soft_keywords.add(value)
                    return f"Expr::Soft({rs_str(value)})"
                keywords.add(value)
                return f"Expr::Keyword({rs_str(value)})"
            return f"Expr::Operator({rs_str(value)})"
        if isinstance(node, G.Group):
            return f"Expr::Group(&{rhs(node.rhs)})"
        if isinstance(node, G.Rhs):
            return f"Expr::Group(&{rhs(node)})"
        if isinstance(node, G.Opt):
            return f"Expr::Opt(&{expr(node.node)})"
        if isinstance(node, G.Repeat0):
            return f"Expr::Star(&{expr(node.node)})"
        if isinstance(node, G.Repeat1):
            return f"Expr::Plus(&{expr(node.node)})"
        if isinstance(node, G.Gather):
            return f"Expr::Gather(&{expr(node.separator)}, &{expr(node.node)})"
        if isinstance(node, G.PositiveLookahead):
            return f"Expr::Pos(&{expr(node.node)})"
        if isinstance(node, G.NegativeLookahead):
            return f"Expr::Neg(&{expr(node.node)})"
        if isinstance(node, G.Forced):
            return f"Expr::Forced(&{expr(node.node)}, {rs_str(str(node.node))})"
        if isinstance(node, G.Cut):
            return "Expr::Cut"
        raise SystemExit(f"unhandled node {type(node).__name__}: {node}")

    def alt(node: "G.Alt") -> str:
        def name(item: "G.NamedItem") -> str:
            return f"Some({rs_str(item.name)})" if item.name else "None"

        items = ", ".join(
            f"Item {{ name: {name(item)}, expr: {expr(item.item)} }}" for item in node.items
        )
        action = "None"
        if node.action is not None:
            actions.append(node.action)
            action = f"Some({len(actions) - 1})"
        guard = len(node.items) == 1 and str(node.items[0]).startswith("invalid_")
        return f"Alt {{ items: &[{items}], action: {action}, invalid: {str(guard).lower()} }}"

    def rhs(node: "G.Rhs") -> str:
        extra = str(uses_extra(node)).lower()
        alts = ", ".join(alt(a) for a in node.alts)
        return f"Rhs {{ extra: {extra}, alts: &[{alts}] }}"

    def rule_kind(rule: "G.Rule") -> str:
        if rule.memo and not rule.left_recursive:
            return "Memo"
        if rule.left_recursive:
            return "Leader" if rule.leader else "LeftRecursive"
        return "Plain"

    rules = []
    for name in names:
        rule = grammar.rules[name]
        rules.append(
            f"    Rule {{ name: {rs_str(name)}, kind: RuleKind::{rule_kind(rule)}, rhs: {rhs(rule.rhs)} }},"
        )
    out = [
        "//! Generated by `tests/parse_fixtures/gen_grammar.py` from `CPython` 3.13's",
        "//! `Grammar/python.gram`. Do not edit.",
        "use super::peg::{Alt, Expr, Item, Rhs, Rule, RuleKind, TokType};",
        "",
        "/// The index of `file`, the start rule for `exec` input.",
        f"pub const FILE_RULE: usize = {index['file']};",
        "",
        "/// Every rule, in `python.gram` order; `Expr::Rule` indexes it.",
        "pub static RULES: &[Rule] = &[",
        *rules,
        "];",
        "",
        "/// Each alternative's action as its C text; `Alt::action` indexes it.",
        "pub static ACTIONS: &[&str] = &[",
        *(f"    {rs_str(a)}," for a in actions),
        "];",
        "",
        "/// The hard keywords, sorted.",
        "pub static KEYWORDS: &[&str] = &[",
        *(f"    {rs_str(k)}," for k in sorted(keywords)),
        "];",
        "",
    ]
    OUT.write_text("\n".join(out))
    print(f"{len(rules)} rules, {len(actions)} actions, {len(keywords)} keywords")


if __name__ == "__main__":
    main()
