//! OWNER: agent D. Parse a module exactly where `CPython` 3.13's `ast.parse` would
//! succeed, and fail with `CPython`'s `SyntaxError` line/offset/msg where it would not.
//!
//! `CPython` decides: a port of its tokenizer (`parse::tokenizer`) feeds an interpreter
//! (`parse::peg`) for the PEG grammar generated from `Grammar/python.gram`
//! (`parse::grammar`), with both passes, the `invalid_*` rules and the error-location
//! rules of `pegen`. ruff's parser only builds the tree once `CPython` would accept.
use ruff_python_ast::{Mod, ModModule, PythonVersion};
use ruff_python_parser::{Mode, ParseOptions, Parsed, parse_unchecked};
use std::thread;

pub mod actions;
pub mod decode;
pub mod errors;
#[rustfmt::skip]
pub mod grammar;
pub mod peg;
pub mod strings;
pub mod tokenizer;
#[rustfmt::skip]
pub mod unicode_tables;
pub mod warnings;

/// `CPython`'s parser recurses up to 6000 rules deep; give the interpreter room for that.
const PARSER_STACK: usize = 512 * 1024 * 1024;

pub use decode::source as decode_source;
pub use warnings::{
    Action, SyntaxWarning, configure as configure_warnings, print as print_warnings, with_filename,
};

/// Mirrors `SyntaxError`: `line` = `lineno or 1`, `column` = `offset or 1`, `msg` = `.msg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxFailure {
    /// `SyntaxError.lineno`, or 1.
    pub line: u32,
    /// `SyntaxError.offset`, or 1: a 1-based character column.
    pub column: u32,
    /// `SyntaxError.msg`.
    pub msg: String,
}

impl SyntaxFailure {
    /// A failure at `line`, `column`, where a negative column counts as 0.
    #[must_use]
    pub fn new<M>(line: u32, column: i64, msg: M) -> Self
    where
        M: Into<String>,
    {
        Self {
            line,
            // No line is long enough for its column to leave u32.
            column: u32::try_from(column.max(0)).unwrap_or(u32::MAX),
            msg: msg.into(),
        }
    }
}

/// `ast.parse(source, filename=...)`, with the filename set by `with_filename`, under
/// the warning filters `configure_warnings` installed (which can turn warnings into
/// errors).
///
/// # Errors
///
/// The `SyntaxError` `CPython` would raise, when it would raise one.
pub fn module(source: &str) -> Result<ModModule, SyntaxFailure> {
    if source.contains('\0') {
        // Raised before tokenizing, with no location at all.
        return Err(SyntaxFailure {
            line: 1,
            column: 1,
            msg: "source code string cannot contain null bytes".into(),
        });
    }
    let policy = warnings::Policy::for_filename(&warnings::current_filename());
    on_parser_stack(|| {
        let options = ParseOptions::from(Mode::Module).with_target_version(PythonVersion::PY313);
        let parsed = parse_unchecked(source, options);
        let tokens = tokenizer::tokenize(source, policy.clone());
        // Interpreting CPython's grammar is far slower than ruff, so it only runs when
        // ruff or the tokenizer object, for the one parser-level check ruff does not
        // make, or when a string literal could warn under filters that make warnings
        // errors. The fixture and tree tests run it on every case to keep this honest.
        let suspicious = !parsed.has_no_syntax_errors()
            || tokens.failure.is_some()
            || tokens.has_oversized_int()
            || (warnings::errors_possible() && tokens.may_warn());
        if suspicious && let (Some(failure), _) = errors::diagnose(&tokens, &policy) {
            return Err(failure);
        }
        Ok(into_module(parsed))
    })
}

/// The tree of a parse made in `Mode::Module`.
#[expect(
    clippy::expect_used,
    reason = "ruff always parses `Mode::Module` to a module, so this cannot fail"
)]
fn into_module(parsed: Parsed<Mod>) -> ModModule {
    parsed
        .try_into_module()
        .expect("parsed in module mode")
        .into_syntax()
}

/// The `SyntaxWarnings` `ast.parse` raises on `source`, in order, that the filters do
/// not ignore. Empty when it raises none, which is cheap to establish.
#[must_use]
pub fn syntax_warnings(source: &str) -> Vec<SyntaxWarning> {
    if source.contains('\0') {
        return Vec::new();
    }
    let policy = warnings::Policy::for_filename(&warnings::current_filename());
    on_parser_stack(|| {
        let tokens = tokenizer::tokenize(source, policy.clone());
        if !tokens.may_warn() {
            return Vec::new();
        }
        errors::diagnose(&tokens, &policy).1
    })
}

/// The `SyntaxWarnings` `tokenize.generate_tokens` raises when noprim reads a parsed
/// file's comments.
///
/// Those are only the f-string `\\{` / `\\}` ones, and under the name `<string>`, which
/// is what that tokenizer is told it is reading.
#[must_use]
pub fn tokenize_warnings(source: &str) -> Vec<SyntaxWarning> {
    if !source.contains("\\{") && !source.contains("\\}") {
        return Vec::new();
    }
    let policy = warnings::Policy::for_filename(TOKENIZE_FILENAME);
    tokenizer::tokenize(source, policy)
        .warnings
        .into_iter()
        .map(|(_, warning)| warning)
        .filter(|warning| warning.msg.starts_with("invalid escape sequence"))
        .filter(|warning| warning.action != Action::Error)
        .collect()
}

/// The filename `tokenize` warnings carry.
pub const TOKENIZE_FILENAME: &str = "<string>";

/// The `SyntaxError` `ast.parse` raises on `source`, if any, always asking the grammar.
#[cfg(test)]
fn cpython_verdict(source: &str) -> Option<SyntaxFailure> {
    if source.contains('\0') {
        return module(source).err();
    }
    let policy = warnings::Policy::for_filename(&warnings::current_filename());
    on_parser_stack(|| errors::diagnose(&tokenizer::tokenize(source, policy.clone()), &policy).0)
}

/// Both parsers recurse once per nesting level of the source, which a thread's
/// default stack cannot hold for sources `CPython` still accepts.
#[expect(
    clippy::expect_used,
    reason = "a parser thread that cannot start, or that panicked, leaves nothing to recover"
)]
fn on_parser_stack<T, W>(work: W) -> T
where
    T: Send,
    W: FnOnce() -> T + Send,
{
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(PARSER_STACK)
            .spawn_scoped(scope, work)
            .expect("spawn parser thread")
            .join()
            .expect("parser thread panicked")
    })
}

#[cfg(test)]
mod tests;
