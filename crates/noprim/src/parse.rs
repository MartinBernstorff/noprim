//! OWNER: agent D. Parse a module exactly where CPython 3.13's `ast.parse` would
//! succeed, and fail with CPython's SyntaxError line/offset/msg where it would not.
use ruff_python_ast::ModModule;

/// Mirrors `SyntaxError`: `line` = `lineno or 1`, `column` = `offset or 1`, `msg` = `.msg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxFailure {
    pub line: u32,
    pub column: u32,
    pub msg: String,
}

pub fn parse_module(source: &str) -> Result<ModModule, SyntaxFailure> {
    let _ = source;
    todo!("agent D")
}

/// Mirrors `Path.read_text()` with a UTF-8 locale: universal newlines, strict UTF-8.
/// Err is the `UnicodeDecodeError.reason` (e.g. "invalid start byte").
pub fn decode_source(bytes: &[u8]) -> Result<String, String> {
    let _ = bytes;
    todo!("agent D")
}
