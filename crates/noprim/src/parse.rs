//! OWNER: agent D. Parse a module exactly where CPython 3.13's `ast.parse` would
//! succeed, and fail with CPython's SyntaxError line/offset/msg where it would not.
//!
//! CPython decides: a port of its tokenizer (`parse::tokenizer`) feeds an interpreter
//! (`parse::peg`) for the PEG grammar generated from `Grammar/python.gram`
//! (`parse::grammar`), with both passes, the `invalid_*` rules and the error-location
//! rules of `pegen`. ruff's parser only builds the tree once CPython would accept.
use ruff_python_ast::{ModModule, PythonVersion};
use ruff_python_parser::{parse_unchecked, Mode, ParseOptions};

mod actions;
mod decode;
mod errors;
#[rustfmt::skip]
mod grammar;
mod peg;
mod strings;
mod tokenizer;
#[rustfmt::skip]
mod unicode_tables;
mod warnings;

/// CPython's parser recurses up to 6000 rules deep; give the interpreter room for that.
const PARSER_STACK: usize = 512 * 1024 * 1024;

pub use decode::decode_source;
pub use warnings::{
    configure as configure_warnings, print as print_warnings, with_filename, Action, SyntaxWarning,
};

/// Mirrors `SyntaxError`: `line` = `lineno or 1`, `column` = `offset or 1`, `msg` = `.msg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxFailure {
    pub line: u32,
    pub column: u32,
    pub msg: String,
}

/// `ast.parse(source, filename=...)`, with the filename set by `with_filename`, under
/// the warning filters `configure_warnings` installed (which can turn warnings into
/// errors).
pub fn parse_module(source: &str) -> Result<ModModule, SyntaxFailure> {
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
        if suspicious {
            if let (Some(failure), _) = errors::diagnose(&tokens, &policy) {
                return Err(failure);
            }
        }
        Ok(parsed
            .try_into_module()
            .expect("parsed in module mode")
            .into_syntax())
    })
}

/// The SyntaxWarnings `ast.parse` raises on `source`, in order, that the filters do
/// not ignore. Empty when it raises none, which is cheap to establish.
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

/// The SyntaxWarnings `tokenize.generate_tokens` raises when noprim reads a parsed
/// file's comments: only the f-string `\\{` / `\\}` ones, and under the name
/// `<string>`, which is what that tokenizer is told it is reading.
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

/// The SyntaxError `ast.parse` raises on `source`, if any, always asking the grammar.
#[cfg(test)]
fn cpython_verdict(source: &str) -> Option<SyntaxFailure> {
    if source.contains('\0') {
        return parse_module(source).err();
    }
    let policy = warnings::Policy::for_filename(&warnings::current_filename());
    on_parser_stack(|| errors::diagnose(&tokenizer::tokenize(source, policy.clone()), &policy).0)
}

/// Both parsers recurse once per nesting level of the source, which a thread's
/// default stack cannot hold for sources CPython still accepts.
fn on_parser_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(PARSER_STACK)
            .spawn_scoped(scope, work)
            .expect("spawn parser thread")
            .join()
            .expect("parser thread panicked")
    })
}

#[cfg(test)]
mod tests;
