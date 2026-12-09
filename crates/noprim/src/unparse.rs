//! OWNER: agent A. CPython-compatible `ast.unparse` for expressions.
use ruff_python_ast::Expr;

/// Exactly what CPython 3.13's `ast.unparse(expr)` returns for the same expression.
/// `source` is the whole module text, in case original spelling is needed.
pub fn unparse(expr: &Expr, source: &str) -> String {
    let _ = (expr, source);
    todo!("agent A")
}
