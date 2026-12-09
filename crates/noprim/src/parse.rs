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

/// CPython's parser recurses up to 6000 rules deep; give the interpreter room for that.
const PARSER_STACK: usize = 512 * 1024 * 1024;

pub use decode::decode_source;

/// Mirrors `SyntaxError`: `line` = `lineno or 1`, `column` = `offset or 1`, `msg` = `.msg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxFailure {
    pub line: u32,
    pub column: u32,
    pub msg: String,
}

pub fn parse_module(source: &str) -> Result<ModModule, SyntaxFailure> {
    if source.contains('\0') {
        // Raised before tokenizing, with no location at all.
        return Err(SyntaxFailure {
            line: 1,
            column: 1,
            msg: "source code string cannot contain null bytes".into(),
        });
    }
    on_parser_stack(|| {
        let options = ParseOptions::from(Mode::Module).with_target_version(PythonVersion::PY313);
        let parsed = parse_unchecked(source, options);
        let tokens = tokenizer::tokenize(source);
        // Interpreting CPython's grammar is far slower than ruff, so it only runs when
        // ruff or the tokenizer object, or for the one parser-level check ruff does not
        // make. The fixture and tree tests run it on every case to keep this honest.
        let suspicious = !parsed.has_no_syntax_errors()
            || tokens.failure.is_some()
            || tokens.has_oversized_int();
        if suspicious {
            if let Some(failure) = errors::diagnose(&tokens) {
                return Err(failure);
            }
        }
        Ok(parsed
            .try_into_module()
            .expect("parsed in module mode")
            .into_syntax())
    })
}

/// The SyntaxError `ast.parse` raises on `source`, if any, always asking the grammar.
#[cfg(test)]
fn cpython_verdict(source: &str) -> Option<SyntaxFailure> {
    if source.contains('\0') {
        return parse_module(source).err();
    }
    on_parser_stack(|| errors::diagnose(&tokenizer::tokenize(source)))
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
