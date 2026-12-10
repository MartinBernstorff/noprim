//! An interpreter for `CPython`'s PEG grammar (`grammar.rs`).
//!
//! It mirrors the semantics of the C code `pegen` generates: lazy token fetching, the
//! memoization and left-recursion scheme, cuts, forced tokens, `invalid_*` alternatives
//! guarded by `call_invalid_rules`, and actions whose NULL result fails the whole rule.
//!
//! It answers two questions ruff cannot: does `CPython` accept this, and if not, which
//! error does it raise and where. `run` is `_PyPegen_run_parser`.

use core::hash::{BuildHasherDefault, Hasher};
#[expect(
    clippy::disallowed_types,
    reason = "the memo tables are only probed and cleared, never iterated, and are the parser's hot path"
)]
use std::collections::HashMap;
#[expect(
    clippy::min_ident_chars,
    clippy::useless_attribute,
    reason = "`Rc` is std's own name; useless_attribute misses that min_ident_chars checks imports"
)]
use std::rc::Rc;

use super::SyntaxFailure;
use super::actions;
use super::errors::Ctx;
use super::grammar::{FILE_RULE, KEYWORDS, RULES};
use super::tokenizer::{Kind, Token};
use super::warnings::SyntaxWarning;

/// How a rule's results are remembered, as `pegen` decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleKind {
    /// Neither memoized nor left-recursive: results go in the per-pass cache.
    Plain,
    /// Marked `(memo)` in the grammar.
    Memo,
    /// Left-recursive, but not the leader of its cycle.
    LeftRecursive,
    /// The leader of a left-recursive cycle, which grows its seed.
    Leader,
}

/// A grammar rule.
#[derive(Clone, Copy, Debug)]
pub struct Rule {
    /// The rule's name in `python.gram`.
    pub name: &'static str,
    /// How its results are remembered.
    pub kind: RuleKind,
    /// Its alternatives.
    pub rhs: Rhs,
}

/// A rule's right-hand side, or a parenthesised group.
#[derive(Clone, Copy, Debug)]
pub struct Rhs {
    /// Whether an action uses `EXTRA`, so the first token is fetched up front.
    pub extra: bool,
    /// The alternatives, tried in order.
    pub alts: &'static [Alt],
}

/// One alternative of a right-hand side.
#[derive(Clone, Copy, Debug)]
pub struct Alt {
    /// The items to match in order.
    pub items: &'static [Item],
    /// Index into `ACTIONS` of the action run on a match.
    pub action: Option<usize>,
    /// Whether it is an `invalid_*` alternative, only tried on the second pass.
    pub invalid: bool,
}

/// One item of an alternative, optionally named for the action.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    /// The name the action refers to the item's value by.
    pub name: Option<&'static str>,
    /// What the item matches.
    pub expr: Expr,
}

/// What an item matches.
#[derive(Clone, Copy, Debug)]
pub enum Expr {
    /// Another rule, by index into `RULES`.
    Rule(usize),
    /// A token of a type.
    Tok(TokType),
    /// A hard keyword.
    Keyword(&'static str),
    /// A soft keyword.
    Soft(&'static str),
    /// An operator.
    Operator(&'static str),
    /// A parenthesised group.
    Group(&'static Rhs),
    /// `[e]` or `e?`.
    Opt(&'static Self),
    /// `e*`.
    Star(&'static Self),
    /// `e+`.
    Plus(&'static Self),
    /// `s.e+`: separator, then element.
    Gather(&'static Self, &'static Self),
    /// `&e`.
    Pos(&'static Self),
    /// `!e`.
    Neg(&'static Self),
    /// `&&e`, with the text shown in its error message.
    Forced(&'static Self, &'static str),
    /// `~`.
    Cut,
}

/// A token type the grammar names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TokType {
    /// `NAME`.
    Name,
    /// `NUMBER`.
    Number,
    /// `STRING`.
    String,
    /// `FSTRING_START`.
    FstringStart,
    /// `FSTRING_MIDDLE`.
    FstringMiddle,
    /// `FSTRING_END`.
    FstringEnd,
    /// `NEWLINE`.
    Newline,
    /// `INDENT`.
    Indent,
    /// `DEDENT`.
    Dedent,
    /// `ENDMARKER`.
    Endmarker,
    /// `TYPE_COMMENT`, which this tokenizer never produces.
    TypeComment,
    /// `SOFT_KEYWORD`.
    SoftKeyword,
}

/// Soft keywords as `_PyPegen_soft_keyword_token` knows them.
const SOFT_KEYWORDS: &[&str] = &["_", "case", "match", "type"];

/// A parser token's type: what the grammar's leaves compare against.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Terminal {
    /// A name that is not a hard keyword.
    Name,
    /// A hard keyword.
    Keyword(&'static str),
    /// A number.
    Number,
    /// A string literal.
    String,
    /// The start of an f-string.
    FstringStart,
    /// Literal text inside an f-string.
    FstringMiddle,
    /// The end of an f-string.
    FstringEnd,
    /// A logical line's end.
    Newline,
    /// An indent.
    Indent,
    /// A dedent.
    Dedent,
    /// The end of input.
    Endmarker,
    /// A known operator.
    Operator(&'static str),
    /// An operator the grammar does not know.
    UnknownOp,
    /// The token the tokenizer failed on.
    Error,
}

const OPS: &[&str] = &[
    "!=", "%", "%=", "&", "&=", "(", ")", "*", "**", "**=", "*=", "+", "+=", ",", "-", "-=", "->",
    ".", "...", "/", "//", "//=", "/=", ":", ":=", ";", "<", "<<", "<<=", "<=", "=", "==", ">",
    ">=", ">>", ">>=", "@", "@=", "[", "]", "^", "^=", "{", "|", "|=", "}", "~", "!",
];

fn terminal_of(token: &Token, buf: &[u8]) -> Terminal {
    match token.kind {
        Kind::Name => {
            let text = token.text(buf);
            KEYWORDS
                .iter()
                .find(|keyword| keyword.as_bytes() == text)
                .map_or(Terminal::Name, |keyword| Terminal::Keyword(keyword))
        }
        Kind::Number => Terminal::Number,
        Kind::String => Terminal::String,
        Kind::FStringStart => Terminal::FstringStart,
        Kind::FStringMiddle => Terminal::FstringMiddle,
        Kind::FStringEnd => Terminal::FstringEnd,
        Kind::Newline => Terminal::Newline,
        Kind::Indent => Terminal::Indent,
        Kind::Dedent => Terminal::Dedent,
        Kind::EndMarker => Terminal::Endmarker,
        Kind::Error => Terminal::Error,
        Kind::Operator => {
            let raw = token.text(buf);
            let text: &[u8] = if raw == b"<>" { b"!=" } else { raw };
            OPS.iter()
                .find(|operator| operator.as_bytes() == text)
                .map_or(Terminal::UnknownOp, |operator| Terminal::Operator(operator))
        }
    }
}

/// Byte positions as `CPython`'s AST nodes record them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pos {
    /// First line, 1-based.
    pub lineno: i64,
    /// Byte column on the first line.
    pub col: i64,
    /// Last line, 1-based.
    pub end_lineno: i64,
    /// Byte column just past the end on the last line.
    pub end_col: i64,
}

/// An AST node an action built.
#[derive(Debug)]
pub struct Node {
    /// The node's class, such as `Name`.
    pub kind: &'static str,
    /// Its constructor arguments.
    pub args: Vec<Value>,
    /// Its position, when it has one.
    pub pos: Option<Pos>,
}

/// A semantic value: what a C rule function or action would return.
#[derive(Clone, Debug)]
pub enum Value {
    /// `NULL`.
    Null,
    /// A C integer.
    Int(i64),
    /// A string.
    Str(Rc<str>),
    /// A token, by index.
    Tok(usize),
    /// An AST node.
    Node(Rc<Node>),
    /// An `asdl_seq`.
    #[expect(
        clippy::rc_buffer,
        reason = "actions build sequences as Vecs; `Rc<[Value]>` would copy each one"
    )]
    Seq(Rc<Vec<Self>>),
    /// A C identifier such as `Load`, `Py_None` or `STAR_TARGETS`.
    Ident(&'static str),
    /// `EXTRA`: the position of the alternative being matched.
    Extra(Pos),
}

impl Value {
    /// Whether this is `NULL`.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// A node value.
    #[must_use]
    pub fn node(kind: &'static str, args: Vec<Self>, pos: Option<Pos>) -> Self {
        Self::Node(Rc::new(Node { kind, args, pos }))
    }
}

/// `NULL` fails a rule, so it becomes `None`.
fn non_null(value: Value) -> Option<Value> {
    if value.is_null() { None } else { Some(value) }
}

/// The `SyntaxError` the parser has raised, and whether the tokenizer raised it.
#[derive(Clone, Debug)]
pub struct Raised {
    /// The error.
    pub failure: SyntaxFailure,
    /// Whether the tokenizer raised it.
    pub from_tokenizer: bool,
    /// Not a `SyntaxError` (`MemoryError` on a too deep parse): no specialised handling.
    pub fatal: bool,
}

/// `FxHash`: the memo tables are hot and their keys are small integers.
#[derive(Clone, Copy, Debug, Default)]
pub struct FxHasher(u64);

impl Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(5) ^ i).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_u32(&mut self, i: u32) {
        self.write_u64(u64::from(i));
    }

    fn write_u8(&mut self, i: u8) {
        self.write_u64(u64::from(i));
    }
}

/// A hash map keyed through [`FxHasher`].
#[expect(
    clippy::disallowed_types,
    reason = "the memo tables are only probed and cleared, never iterated, and are the parser's hot path"
)]
pub type FxMap<K, T> = HashMap<K, T, BuildHasherDefault<FxHasher>>;

/// A memo key: rule index and token position.
pub type MemoKey = (u32, u32);
/// A cache key: rule index, token position and the two flags a rule's result depends on.
pub type CacheKey = (u32, u32, bool, bool);
/// A remembered result and the position after it.
pub type Memoized = (Option<Value>, usize);

/// The low 32 bits of a position, which is what the memo tables key on.
const fn key_part(value: usize) -> u32 {
    let [first, second, third, fourth, ..] = value.to_le_bytes();
    u32::from_le_bytes([first, second, third, fourth])
}

/// A line number as the C code receives it: an `(unsigned int)` cast, keeping the low
/// 32 bits.
const fn line_u32(value: i64) -> u32 {
    let [first, second, third, fourth, ..] = value.to_le_bytes();
    u32::from_le_bytes([first, second, third, fourth])
}

/// The parser's state, mirroring `struct Parser` in `pegen.h`.
#[derive(Debug)]
pub struct Parser<'ctx> {
    /// The tokens and warning policy.
    pub ctx: &'ctx Ctx<'ctx>,
    /// Each token's terminal, precomputed.
    pub types: Vec<Terminal>,
    /// The next token to match.
    pub mark: usize,
    /// How many tokens have been fetched.
    pub fill: usize,
    /// The error raised, if any; once set, every rule fails.
    pub error: Option<Raised>,
    /// Whether `invalid_*` alternatives are tried (the second pass).
    pub call_invalid_rules: bool,
    /// Whether `from __future__ import barry_as_FLUFL` is in effect.
    pub barry: bool,
    /// The token an error is reported at instead of the last one fetched.
    pub known_err_token: Option<usize>,
    /// Warnings in the order `CPython` raises them; tokenizer warnings are raised as
    /// their token is fetched, string warnings as the first pass decodes literals.
    pub warnings: Vec<SyntaxWarning>,
    /// The next tokenizer warning to raise.
    pub next_tokenizer_warning: usize,
    /// Results of memoized and left-recursive rules.
    pub memo: FxMap<MemoKey, Memoized>,
    /// Results of the other rules.
    pub cache: FxMap<CacheKey, Memoized>,
    /// Recursion depth.
    pub level: usize,
}

const MAXSTACK: usize = 6000;

enum AltOutcome {
    Failed,
    Cut,
    Matched(Option<Value>),
}

/// How a failed alternative ends: a cut fails the whole rule.
const fn stopped(cut: bool) -> AltOutcome {
    if cut {
        AltOutcome::Cut
    } else {
        AltOutcome::Failed
    }
}

impl<'ctx> Parser<'ctx> {
    /// A parser at the start of `ctx`'s tokens.
    #[must_use]
    pub fn new(ctx: &'ctx Ctx<'ctx>) -> Self {
        let buf = &ctx.toks.buf;
        let types = ctx
            .toks
            .tokens
            .iter()
            .map(|token| terminal_of(token, buf))
            .collect();
        Self {
            ctx,
            types,
            mark: 0,
            fill: 0,
            error: None,
            call_invalid_rules: false,
            barry: false,
            known_err_token: None,
            warnings: Vec::new(),
            next_tokenizer_warning: 0,
            memo: FxMap::default(),
            cache: FxMap::default(),
            level: 0,
        }
    }

    /// `p->error_indicator`: set exactly when an error has been raised.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// The token at `index`, or the last one past the end.
    #[must_use]
    pub fn token(&self, index: usize) -> &Token {
        self.ctx.toks.token(index)
    }

    /// The terminal at `index`, or the last one past the end.
    #[must_use]
    pub fn terminal(&self, index: usize) -> Terminal {
        self.types
            .get(index)
            .or_else(|| self.types.last())
            .copied()
            .unwrap_or(Terminal::Endmarker)
    }

    /// The source bytes of the token at `index`.
    #[must_use]
    pub fn text(&self, index: usize) -> &[u8] {
        self.token(index).text(&self.ctx.toks.buf)
    }

    /// `_PyPegen_fill_token` when `mark == fill`; false once an error is set.
    pub fn fill_token(&mut self) -> bool {
        if self.mark != self.fill {
            return true;
        }
        let index = self.fill;
        self.fill = index.strict_add(1);
        self.flush_tokenizer_warnings(self.fill);
        if self.terminal(index) == Terminal::Error {
            let ctx = self.ctx;
            if let Some(failure) = ctx.toks.failure.as_ref() {
                self.raise_raw(ctx.reached(failure), true);
            }
            return false;
        }
        true
    }

    /// Emit the warnings raised while lexing the tokens before index `upto`.
    fn flush_tokenizer_warnings(&mut self, upto: usize) {
        let pending = &self.ctx.toks.warnings;
        while let Some((index, warning)) = pending.get(self.next_tokenizer_warning) {
            if *index >= upto {
                break;
            }
            self.warnings.push(warning.clone());
            self.next_tokenizer_warning = self.next_tokenizer_warning.strict_add(1);
        }
    }

    /// Record an error unless one is already set (`_PyPegen_raise_error*` bail out).
    pub fn raise_raw(&mut self, failure: SyntaxFailure, from_tokenizer: bool) {
        if self.error.is_none() {
            self.error = Some(Raised {
                failure,
                from_tokenizer,
                fatal: false,
            });
        }
    }

    /// The failure `RAISE_ERROR_KNOWN_LOCATION` reports at a byte column already
    /// adjusted by +1.
    fn failure_at(&self, lineno: i64, byte_col: i64, msg: String) -> SyntaxFailure {
        let current = self.token(self.fill.saturating_sub(1)).end_lineno;
        let line = line_u32(lineno);
        let column = self.ctx.char_offset_or_current(line, current, byte_col);
        SyntaxFailure::new(line, column, msg)
    }

    /// `RAISE_ERROR_KNOWN_LOCATION` with a byte column already adjusted by +1.
    pub fn raise_at(&mut self, lineno: i64, byte_col: i64, msg: String) {
        let failure = self.failure_at(lineno, byte_col, msg);
        self.raise_raw(failure, false);
    }

    /// The failure `_PyPegen_raise_error` reports once its token is fetched.
    fn last_token_failure(&self, use_mark: bool, msg: String) -> SyntaxFailure {
        if self.fill == 0 {
            return self.failure_at(0, 0, msg);
        }
        let index = self.known_err_token.unwrap_or_else(|| {
            if use_mark {
                self.mark
            } else {
                self.fill.strict_sub(1)
            }
        });
        self.ctx.at_last_token(index, msg)
    }

    /// `_PyPegen_raise_error`: on the next token (`use_mark`) or the last one fetched.
    pub fn raise_error(&mut self, use_mark: bool, msg: String) {
        if self.failed() {
            return;
        }
        if self.fill != 0 && use_mark && self.mark == self.fill && !self.fill_token() {
            return;
        }
        let failure = self.last_token_failure(use_mark, msg);
        self.raise_raw(failure, false);
    }

    /// `_PyPegen_expect_token`: the index of the next token when it is a `terminal`.
    fn consume(&mut self, terminal: Terminal) -> Option<usize> {
        if !self.fill_token() {
            return None;
        }
        if self.terminal(self.mark) != terminal {
            return None;
        }
        let index = self.mark;
        self.mark = index.strict_add(1);
        Some(index)
    }

    fn name_node(&self, index: usize) -> Value {
        let text = String::from_utf8_lossy(self.text(index)).into_owned();
        Value::node(
            "Name",
            vec![Value::Str(text.into()), Value::Ident("Load")],
            Some(self.tok_pos(index)),
        )
    }

    /// The position of the token at `index`.
    #[must_use]
    pub fn tok_pos(&self, index: usize) -> Pos {
        let token = self.token(index);
        Pos {
            lineno: i64::from(token.lineno),
            col: token.col_offset,
            end_lineno: i64::from(token.end_lineno),
            end_col: token.end_col_offset,
        }
    }

    fn number_node(&mut self, index: usize) -> Option<Value> {
        let text = String::from_utf8_lossy(self.text(index)).into_owned();
        if let Some(digits) = actions::too_many_digits(&text) {
            let msg = format!(
                "Exceeds the limit (4300 digits) for integer string conversion: value has {digits} digits; \
                 use sys.set_int_max_str_digits() to increase the limit - Consider hexadecimal for huge \
                 integer literals to avoid decimal conversion limits."
            );
            let lineno = i64::from(self.token(index).lineno);
            self.raise_at(lineno, 0, msg);
            return None;
        }
        let complex = text.ends_with('j') || text.ends_with('J');
        let tag = if complex { "complex" } else { "number" };
        Some(Value::node(
            "Constant",
            vec![Value::Ident(tag)],
            Some(self.tok_pos(index)),
        ))
    }

    fn eval(&mut self, expr: &'static Expr) -> Option<Value> {
        if self.failed() {
            return None;
        }
        match expr {
            Expr::Rule(index) => self.rule(*index),
            Expr::Tok(tok) => self.token_leaf(*tok),
            Expr::Keyword(keyword) => self.consume(Terminal::Keyword(keyword)).map(Value::Tok),
            Expr::Operator(operator) => {
                let interned = OPS
                    .iter()
                    .find(|candidate| *candidate == operator)
                    .copied()
                    .unwrap_or(operator);
                self.consume(Terminal::Operator(interned)).map(Value::Tok)
            }
            Expr::Soft(word) => self.soft_keyword(word),
            Expr::Group(rhs) => self.group(rhs),
            Expr::Opt(inner) => {
                let value = self.eval(inner);
                if self.failed() {
                    return None;
                }
                Some(value.unwrap_or(Value::Null))
            }
            Expr::Star(inner) => self.repeat(inner, false),
            Expr::Plus(inner) => self.repeat(inner, true),
            Expr::Gather(separator, inner) => self.gather(separator, inner),
            Expr::Pos(inner) => self.lookahead(inner, true),
            Expr::Neg(inner) => self.lookahead(inner, false),
            Expr::Forced(inner, shown) => self.forced(inner, shown),
            Expr::Cut => Some(Value::Null),
        }
    }

    fn soft_keyword(&mut self, word: &str) -> Option<Value> {
        if !self.fill_token() {
            return None;
        }
        if self.terminal(self.mark) == Terminal::Name && self.text(self.mark) == word.as_bytes() {
            let index = self.mark;
            self.mark = index.strict_add(1);
            return Some(self.name_node(index));
        }
        None
    }

    /// `e*` and `e+`.
    fn repeat(&mut self, inner: &'static Expr, at_least_one: bool) -> Option<Value> {
        let mut items = Vec::new();
        loop {
            let start = self.mark;
            let Some(value) = self.eval(inner) else {
                self.mark = start;
                break;
            };
            items.push(value);
        }
        if self.failed() {
            return None;
        }
        if at_least_one && items.is_empty() {
            return None;
        }
        Some(Value::Seq(Rc::new(items)))
    }

    /// `separator.inner+`.
    fn gather(&mut self, separator: &'static Expr, inner: &'static Expr) -> Option<Value> {
        let first = self.eval(inner)?;
        let mut items = vec![first];
        loop {
            let start = self.mark;
            let next = self.eval(separator).and_then(|_| self.eval(inner));
            let Some(value) = next else {
                self.mark = start;
                break;
            };
            items.push(value);
        }
        if self.failed() {
            return None;
        }
        Some(Value::Seq(Rc::new(items)))
    }

    /// `&inner` (`positive`) and `!inner`.
    fn lookahead(&mut self, inner: &'static Expr, positive: bool) -> Option<Value> {
        let start = self.mark;
        let found = self.eval(inner).is_some();
        self.mark = start;
        if self.failed() {
            return None;
        }
        (found == positive).then_some(Value::Null)
    }

    /// `&&inner`.
    fn forced(&mut self, inner: &'static Expr, shown: &str) -> Option<Value> {
        if matches!(inner, Expr::Operator(_) | Expr::Keyword(_)) {
            return self.forced_token(inner, shown);
        }
        let value = self.eval(inner);
        if self.failed() {
            return None;
        }
        if value.is_none() {
            self.raise_error(false, format!("expected ({shown})"));
        }
        value
    }

    /// `&&'op'`: `_PyPegen_expect_forced_token`.
    fn forced_token(&mut self, inner: &'static Expr, shown: &str) -> Option<Value> {
        if !self.fill_token() {
            return None;
        }
        let value = self.eval(inner);
        if value.is_none() && !self.failed() {
            let token = self.token(self.mark);
            let (lineno, col) = (i64::from(token.lineno), token.col_offset.strict_add(1));
            let expected = shown.trim_matches('\'');
            self.raise_at(lineno, col, format!("expected '{expected}'"));
        }
        value
    }

    fn token_leaf(&mut self, tok: TokType) -> Option<Value> {
        let terminal = match tok {
            TokType::Name | TokType::SoftKeyword => Terminal::Name,
            TokType::Number => Terminal::Number,
            TokType::String => Terminal::String,
            TokType::FstringStart => Terminal::FstringStart,
            TokType::FstringMiddle => Terminal::FstringMiddle,
            TokType::FstringEnd => Terminal::FstringEnd,
            TokType::Newline => Terminal::Newline,
            TokType::Indent => Terminal::Indent,
            TokType::Dedent => Terminal::Dedent,
            TokType::Endmarker => Terminal::Endmarker,
            TokType::TypeComment => {
                let _fetched: bool = self.fill_token();
                return None;
            }
        };
        let index = self.consume(terminal)?;
        match tok {
            TokType::Name => Some(self.name_node(index)),
            TokType::SoftKeyword => {
                let text = self.text(index);
                // `_PyPegen_soft_keyword_token` compares with strncmp over the
                // token's length, so any prefix of a soft keyword matches.
                SOFT_KEYWORDS
                    .iter()
                    .any(|keyword| keyword.as_bytes().starts_with(text))
                    .then(|| self.name_node(index))
            }
            TokType::Number => self.number_node(index),
            TokType::String
            | TokType::FstringStart
            | TokType::FstringMiddle
            | TokType::FstringEnd
            | TokType::Newline
            | TokType::Indent
            | TokType::Dedent
            | TokType::Endmarker
            | TokType::TypeComment => Some(Value::Tok(index)),
        }
    }

    fn enter(&mut self) -> bool {
        self.level = self.level.strict_add(1);
        if self.level < MAXSTACK {
            return true;
        }
        if self.error.is_none() {
            self.error = Some(Raised {
                failure: SyntaxFailure {
                    line: 1,
                    column: 1,
                    msg: "Parser stack overflowed - Python source too complex to parse".into(),
                },
                from_tokenizer: false,
                fatal: true,
            });
        }
        false
    }

    /// The rule at `index` in `RULES`, matched at the current position.
    pub fn rule(&mut self, index: usize) -> Option<Value> {
        let result = if self.enter() {
            self.rule_inner(index)
        } else {
            None
        };
        self.level = self.level.strict_sub(1);
        result
    }

    fn rule_inner(&mut self, index: usize) -> Option<Value> {
        let rule = RULES.get(index)?;
        if self.failed() {
            return None;
        }
        let key = (key_part(index), key_part(self.mark));
        if matches!(rule.kind, RuleKind::Memo | RuleKind::Leader) {
            // `_PyPegen_is_memoized` fetches a token before looking.
            if !self.fill_token() {
                return None;
            }
            if let Some((value, end)) = self.memo.get(&key).cloned() {
                self.mark = end;
                return value;
            }
        }
        if rule.kind == RuleKind::Leader {
            return self.grow_seed(rule, key);
        }
        self.cached_body(rule, key)
    }

    /// The left-recursion loop: re-parse with the last result memoized until the
    /// match stops growing.
    fn grow_seed(&mut self, rule: &'static Rule, key: MemoKey) -> Option<Value> {
        let start = self.mark;
        let mut result: Option<Value> = None;
        let mut result_mark = start;
        loop {
            let _previous: Option<Memoized> = self.memo.insert(key, (result.clone(), result_mark));
            self.mark = start;
            let raw = self.rule_body(rule);
            if self.failed() {
                return None;
            }
            let Some(value) = raw else {
                break;
            };
            if self.mark <= result_mark {
                break;
            }
            result_mark = self.mark;
            result = Some(value);
        }
        self.mark = result_mark;
        result
    }

    /// A rule that is not a left-recursion leader: looked up and stored in the memo
    /// or the per-pass cache.
    fn cached_body(&mut self, rule: &'static Rule, key: MemoKey) -> Option<Value> {
        let cache_key = (key.0, key.1, self.call_invalid_rules, self.barry);
        if rule.kind == RuleKind::Plain
            && let Some((value, end)) = self.cache.get(&cache_key).cloned()
        {
            self.mark = end;
            return value;
        }
        let start = self.mark;
        let result = self.rule_body(rule);
        if self.failed() {
            return None;
        }
        let remembered = (result.clone(), self.mark);
        let _previous: Option<Memoized> = match rule.kind {
            RuleKind::Memo => self.memo.insert(key, remembered),
            RuleKind::Plain => self.cache.insert(cache_key, remembered),
            RuleKind::LeftRecursive | RuleKind::Leader => None,
        };
        if result.is_none() {
            self.mark = start;
        }
        result
    }

    fn rule_body(&mut self, rule: &'static Rule) -> Option<Value> {
        let without_invalid = rule.name.ends_with("without_invalid");
        let previous = self.call_invalid_rules;
        if without_invalid {
            self.call_invalid_rules = false;
        }
        let result = self.rhs_inner(&rule.rhs);
        if without_invalid {
            self.call_invalid_rules = previous;
        }
        result
    }

    /// A parenthesised group, which `pegen` turns into an artificial rule.
    fn group(&mut self, rhs: &'static Rhs) -> Option<Value> {
        if self.failed() {
            return None;
        }
        let result = if self.enter() {
            self.rhs_inner(rhs)
        } else {
            None
        };
        self.level = self.level.strict_sub(1);
        result
    }

    fn rhs_inner(&mut self, rhs: &'static Rhs) -> Option<Value> {
        if rhs.extra && !self.fill_token() {
            return None;
        }
        let start = self.mark;
        for alt in rhs.alts {
            if self.failed() {
                return None;
            }
            if alt.invalid && !self.call_invalid_rules {
                continue;
            }
            match self.alt(alt, start) {
                AltOutcome::Matched(value) => return value,
                AltOutcome::Failed => self.mark = start,
                AltOutcome::Cut => {
                    self.mark = start;
                    return None;
                }
            }
            if self.failed() {
                return None;
            }
        }
        None
    }

    fn alt(&mut self, alt: &'static Alt, start: usize) -> AltOutcome {
        let mut vars: Vec<(Option<&'static str>, Value)> = Vec::with_capacity(alt.items.len());
        let mut cut = false;
        for item in alt.items {
            let Some(value) = self.eval(&item.expr) else {
                return stopped(cut);
            };
            cut |= matches!(item.expr, Expr::Cut);
            if !matches!(item.expr, Expr::Pos(_) | Expr::Neg(_)) {
                vars.push((item.name, value));
            }
        }
        let value = match alt.action {
            Some(action) => {
                let value = actions::run(self, action, &vars, start);
                if self.failed() {
                    return AltOutcome::Matched(None);
                }
                non_null(value)
            }
            None => match vars.as_slice() {
                [(_, value)] => non_null(value.clone()),
                _ => Some(Value::node("Name", vec![Value::Str("dummy".into())], None)),
            },
        };
        AltOutcome::Matched(value)
    }

    /// EXTRA: from the alternative's first token to the last non-whitespace token.
    #[must_use]
    pub fn extra(&self, start: usize) -> Pos {
        let first = self.token(start);
        let mut last = first;
        for index in (0..self.mark).rev() {
            last = self.token(index);
            let blank = matches!(
                self.terminal(index),
                Terminal::Endmarker | Terminal::Newline | Terminal::Indent | Terminal::Dedent
            );
            if !blank {
                break;
            }
        }
        Pos {
            lineno: i64::from(first.lineno),
            col: first.col_offset,
            end_lineno: i64::from(last.end_lineno),
            end_col: last.end_col_offset,
        }
    }

    fn run_passes(&mut self) -> Result<(), Raised> {
        let first = self.rule(FILE_RULE);
        if first.is_some() && !self.failed() {
            return Ok(());
        }
        if let Some(error) = self.error.take_if(|error| error.fatal) {
            return Err(error);
        }
        let last_token = self.fill.saturating_sub(1);
        self.memo.clear();
        self.cache.clear();
        self.mark = 0;
        self.call_invalid_rules = true;
        if !self.failed() {
            let _second: Option<Value> = self.rule(FILE_RULE);
        }
        Err(self.set_syntax_error(last_token))
    }

    /// Record `failure` as the self's error, which is known to be unset, and return it.
    fn record(&mut self, failure: SyntaxFailure) -> Raised {
        let error = Raised {
            failure,
            from_tokenizer: false,
            fatal: false,
        };
        self.error = Some(error.clone());
        error
    }

    /// `_Pypegen_set_syntax_error`.
    fn set_syntax_error(&mut self, last_token: usize) -> Raised {
        if let Some(error) = self.error.clone() {
            if error.fatal || error.from_tokenizer {
                return error;
            }
            return self.full_scan(error);
        }
        let terminal = self.terminal(last_token);
        if matches!(terminal, Terminal::Indent | Terminal::Dedent) {
            let msg = if terminal == Terminal::Indent {
                "unexpected indent"
            } else {
                "unexpected unindent"
            };
            let failure = self.last_token_failure(false, msg.into());
            return self.record(failure);
        }
        let failure = self.ctx.at_token(last_token, "invalid syntax");
        let error = self.record(failure);
        self.full_scan(error)
    }

    /// `_PyPegen_tokenize_full_source_to_check_for_errors`.
    fn full_scan(&mut self, error: Raised) -> Raised {
        // Lexing the rest of the file raises the rest of the tokenizer's warnings.
        self.flush_tokenizer_warnings(usize::MAX);
        let Some(failure) = &self.ctx.toks.failure else {
            return error;
        };
        if failure.index < self.fill || failure.fstring_depth != 0 {
            return error;
        }
        let current = self
            .known_err_token
            .unwrap_or_else(|| self.fill.saturating_sub(1));
        let err_line = self.token(current).lineno;
        let replacement = if failure.raised.is_some() {
            Some(self.ctx.reached(failure))
        } else {
            failure
                .open_paren
                .filter(|paren| err_line > paren.1)
                .map(|paren| self.ctx.never_closed(paren))
        };
        replacement.map_or(error, |failure_error| Raised {
            failure: failure_error,
            from_tokenizer: true,
            fatal: false,
        })
    }
}

/// `_PyPegen_run_parser` for `file_input`: `Ok(())` when `CPython` accepts.
pub fn run<'ctx>(ctx: &'ctx Ctx<'ctx>) -> (Result<(), Raised>, Vec<SyntaxWarning>) {
    let mut parser = Parser::new(ctx);
    let verdict = parser.run_passes();
    (verdict, parser.warnings)
}
