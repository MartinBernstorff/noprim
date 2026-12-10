use super::unparse;
use std::fs::read_to_string;

/// Every corpus entry is `[source, expected]` where `expected` is `CPython`
/// 3.13's `ast.unparse` of `source` parsed as an expression. Regenerate with
/// `uv run python crates/noprim/tests/unparse_fixtures/generate.py`.
#[test]
fn unparse_matches_cpython_corpus() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/unparse_fixtures/corpus.json"
    );
    let text = read_to_string(path).expect("read corpus");
    let corpus: Vec<(String, String)> = serde_json::from_str(&text).expect("parse corpus");
    assert!(corpus.len() > 1000, "corpus unexpectedly small");

    let mut failures = Vec::new();
    for (source, expected) in &corpus {
        let parsed = match ruff_python_parser::parse_expression(source) {
            Ok(parsed) => parsed,
            Err(error) => {
                failures.push(format!("PARSE ERROR {source:?}: {error}"));
                continue;
            }
        };
        let actual = unparse(parsed.expr(), source);
        if &actual != expected {
            failures.push(format!(
                "source:   {source:?}\nexpected: {expected:?}\nactual:   {actual:?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} corpus entries differ:\n{}",
        failures.len(),
        corpus.len(),
        failures
            .iter()
            .take(60)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// `unparse` receives the whole module; ranges index into it, so the
/// lowercase-`u` and surrogate checks must use absolute offsets.
#[test]
fn unparse_uses_module_offsets() {
    let source = "x: Literal[u'a', U'b', '\\ud800']\n";
    let parsed = ruff_python_parser::parse_module(source).expect("parse");
    let ruff_python_ast::Stmt::AnnAssign(stmt) = &parsed.syntax().body[0] else {
        panic!("expected AnnAssign");
    };
    assert_eq!(
        unparse(&stmt.annotation, source),
        "Literal[u'a', 'b', '\\ud800']"
    );
}
