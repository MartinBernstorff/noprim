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

const PARSER_STACK: usize = 512 * 1024 * 1024;

pub use decode::source as decode_source;
pub use warnings::{
    Action, SyntaxWarning, configure as configure_warnings, print as print_warnings, with_filename,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxFailure {
    pub line: u32,
    pub column: u32,
    pub msg: String,
}

impl SyntaxFailure {
    #[must_use]
    pub fn new<M>(line: u32, column: i64, msg: M) -> Self
    where
        M: Into<String>,
    {
        Self {
            line,
            column: u32::try_from(column.max(0)).unwrap_or(u32::MAX),
            msg: msg.into(),
        }
    }
}

pub fn module(source: &str) -> Result<ModModule, SyntaxFailure> {
    if source.contains('\0') {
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

pub const TOKENIZE_FILENAME: &str = "<string>";

#[cfg(test)]
fn cpython_verdict(source: &str) -> Option<SyntaxFailure> {
    if source.contains('\0') {
        return module(source).err();
    }
    let policy = warnings::Policy::for_filename(&warnings::current_filename());
    on_parser_stack(|| errors::diagnose(&tokenizer::tokenize(source, policy.clone()), &policy).0)
}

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
