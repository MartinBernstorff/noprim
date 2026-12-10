//! An interpreter for CPython's PEG grammar (`grammar.rs`), mirroring the semantics of
//! the C code `pegen` generates: lazy token fetching, the memoization and left-recursion
//! scheme, cuts, forced tokens, `invalid_*` alternatives guarded by
//! `call_invalid_rules`, and actions whose NULL result fails the whole rule.
//!
//! It answers two questions ruff cannot: does CPython accept this, and if not, which
//! error does it raise and where. `run` is `_PyPegen_run_parser`.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use super::actions;
use super::errors::Ctx;
use super::grammar::{FILE_RULE, KEYWORDS, RULES};
use super::tokenizer::{Kind, Token};
use super::warnings::SyntaxWarning;
use super::SyntaxFailure;

pub(super) struct Rule {
    pub name: &'static str,
    pub memo: bool,
    pub leader: bool,
    pub lr: bool,
    pub rhs: Rhs,
}

pub(super) struct Rhs {
    pub extra: bool,
    pub alts: &'static [Alt],
}

pub(super) struct Alt {
    pub items: &'static [Item],
    pub action: Option<usize>,
    pub invalid: bool,
}

pub(super) struct Item {
    pub name: Option<&'static str>,
    pub e: Expr,
}

pub(super) enum Expr {
    Rule(usize),
    Tok(TokType),
    Keyword(&'static str),
    Soft(&'static str),
    Op(&'static str),
    Group(&'static Rhs),
    Opt(&'static Expr),
    Star(&'static Expr),
    Plus(&'static Expr),
    Gather(&'static Expr, &'static Expr),
    Pos(&'static Expr),
    Neg(&'static Expr),
    Forced(&'static Expr, &'static str),
    Cut,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TokType {
    Name,
    Number,
    String,
    FstringStart,
    FstringMiddle,
    FstringEnd,
    Newline,
    Indent,
    Dedent,
    Endmarker,
    TypeComment,
    SoftKeyword,
}

/// Soft keywords as `_PyPegen_soft_keyword_token` knows them.
const SOFT_KEYWORDS: &[&str] = &["_", "case", "match", "type"];

/// A parser token's type: what the grammar's leaves compare against.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ty {
    Name,
    Keyword(&'static str),
    Number,
    String,
    FstringStart,
    FstringMiddle,
    FstringEnd,
    Newline,
    Indent,
    Dedent,
    Endmarker,
    Op(&'static str),
    UnknownOp,
    Error,
}

const OPS: &[&str] = &[
    "!=", "%", "%=", "&", "&=", "(", ")", "*", "**", "**=", "*=", "+", "+=", ",", "-", "-=", "->",
    ".", "...", "/", "//", "//=", "/=", ":", ":=", ";", "<", "<<", "<<=", "<=", "=", "==", ">",
    ">=", ">>", ">>=", "@", "@=", "[", "]", "^", "^=", "{", "|", "|=", "}", "~", "!",
];

fn token_type(token: &Token, buf: &[u8]) -> Ty {
    match token.kind {
        Kind::Name => {
            let text = token.text(buf);
            match KEYWORDS.iter().find(|k| k.as_bytes() == text) {
                Some(k) => Ty::Keyword(k),
                None => Ty::Name,
            }
        }
        Kind::Number => Ty::Number,
        Kind::String => Ty::String,
        Kind::FStringStart => Ty::FstringStart,
        Kind::FStringMiddle => Ty::FstringMiddle,
        Kind::FStringEnd => Ty::FstringEnd,
        Kind::Newline => Ty::Newline,
        Kind::Indent => Ty::Indent,
        Kind::Dedent => Ty::Dedent,
        Kind::EndMarker => Ty::Endmarker,
        Kind::Error => Ty::Error,
        Kind::Op => {
            let text = token.text(buf);
            let text: &[u8] = if text == b"<>" { b"!=" } else { text };
            match OPS.iter().find(|op| op.as_bytes() == text) {
                Some(op) => Ty::Op(op),
                None => Ty::UnknownOp,
            }
        }
    }
}

/// Byte positions as CPython's AST nodes record them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Pos {
    pub lineno: i64,
    pub col: i64,
    pub end_lineno: i64,
    pub end_col: i64,
}

#[derive(Debug)]
pub(super) struct Node {
    pub kind: &'static str,
    pub args: Vec<V>,
    pub pos: Option<Pos>,
}

/// A semantic value: what a C rule function or action would return.
#[derive(Clone, Debug)]
pub(super) enum V {
    Null,
    Int(i64),
    Str(Rc<str>),
    Tok(usize),
    Node(Rc<Node>),
    Seq(Rc<Vec<V>>),
    /// A C identifier such as `Load`, `Py_None` or `STAR_TARGETS`.
    Ident(&'static str),
    Extra(Pos),
}

impl V {
    pub fn is_null(&self) -> bool {
        matches!(self, V::Null)
    }

    pub fn node(kind: &'static str, args: Vec<V>, pos: Option<Pos>) -> V {
        V::Node(Rc::new(Node { kind, args, pos }))
    }
}

/// The SyntaxError the parser has raised, and whether the tokenizer raised it.
#[derive(Clone, Debug)]
pub(super) struct Raised {
    pub failure: SyntaxFailure,
    pub from_tokenizer: bool,
    /// Not a SyntaxError (MemoryError on a too deep parse): no specialised handling.
    pub fatal: bool,
}

/// FxHash: the memo tables are hot and their keys are small integers.
#[derive(Default)]
struct Fx(u64);

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }

    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}

type FxMap<K, T> = HashMap<K, T, BuildHasherDefault<Fx>>;

type MemoKey = (u32, u32);
type CacheKey = (u32, u32, bool, bool);

pub(super) struct Parser<'a> {
    pub ctx: &'a Ctx<'a>,
    types: Vec<Ty>,
    pub mark: usize,
    pub fill: usize,
    pub error: Option<Raised>,
    pub error_indicator: bool,
    pub call_invalid_rules: bool,
    pub barry: bool,
    pub known_err_token: Option<usize>,
    /// Warnings in the order CPython raises them; tokenizer warnings are raised as
    /// their token is fetched, string warnings as the first pass decodes literals.
    pub warnings: Vec<SyntaxWarning>,
    next_tokenizer_warning: usize,
    memo: FxMap<MemoKey, (Option<V>, usize)>,
    cache: FxMap<CacheKey, (Option<V>, usize)>,
    level: usize,
}

const MAXSTACK: usize = 6000;

enum AltOutcome {
    Failed,
    Cut,
    Matched(Option<V>),
}

impl<'a> Parser<'a> {
    pub fn new(ctx: &'a Ctx<'a>) -> Parser<'a> {
        let buf = &ctx.toks.buf;
        let types = ctx.toks.tokens.iter().map(|t| token_type(t, buf)).collect();
        Parser {
            ctx,
            types,
            mark: 0,
            fill: 0,
            error: None,
            error_indicator: false,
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

    pub fn token(&self, index: usize) -> &Token {
        let tokens = &self.ctx.toks.tokens;
        &tokens[index.min(tokens.len() - 1)]
    }

    pub fn ty(&self, index: usize) -> Ty {
        self.types[index.min(self.types.len() - 1)]
    }

    pub fn text(&self, index: usize) -> &[u8] {
        self.token(index).text(&self.ctx.toks.buf)
    }

    /// `_PyPegen_fill_token` when `mark == fill`; false once an error is set.
    pub fn fill_token(&mut self) -> bool {
        if self.mark != self.fill {
            return true;
        }
        let index = self.fill;
        self.fill += 1;
        self.flush_tokenizer_warnings(index + 1);
        if self.ty(index) == Ty::Error {
            let failure = self
                .ctx
                .toks
                .failure
                .as_ref()
                .expect("error token has a failure");
            self.raise_raw(self.ctx.reached(failure), true);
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
            self.next_tokenizer_warning += 1;
        }
    }

    /// Record an error unless one is already set (`_PyPegen_raise_error*` bail out).
    pub fn raise_raw(&mut self, failure: SyntaxFailure, from_tokenizer: bool) {
        self.error_indicator = true;
        if self.error.is_none() {
            self.error = Some(Raised {
                failure,
                from_tokenizer,
                fatal: false,
            });
        }
    }

    /// `RAISE_ERROR_KNOWN_LOCATION` with a byte column already adjusted by +1.
    pub fn raise_at(&mut self, lineno: i64, byte_col: i64, msg: String) {
        let current = self.token(self.fill.saturating_sub(1)).end_lineno;
        let column = self
            .ctx
            .char_offset_or_current(lineno as u32, current, byte_col);
        let failure = self.ctx.failure(lineno as u32, column, msg);
        self.raise_raw(failure, false);
    }

    /// `_PyPegen_raise_error`: on the next token (`use_mark`) or the last one fetched.
    pub fn raise_error(&mut self, use_mark: bool, msg: String) {
        if self.error.is_some() {
            self.error_indicator = true;
            return;
        }
        if self.fill == 0 {
            self.raise_at(0, 0, msg);
            return;
        }
        if use_mark && self.mark == self.fill && !self.fill_token() {
            return;
        }
        let index =
            self.known_err_token
                .unwrap_or(if use_mark { self.mark } else { self.fill - 1 });
        let failure = self.ctx.at_last_token(index, msg);
        self.raise_raw(failure, false);
    }

    fn expect(&mut self, ty: Ty) -> Option<usize> {
        if !self.fill_token() {
            return None;
        }
        if self.ty(self.mark) == ty {
            self.mark += 1;
            return Some(self.mark - 1);
        }
        None
    }

    fn name_node(&self, index: usize) -> V {
        let text = String::from_utf8_lossy(self.text(index)).into_owned();
        V::node(
            "Name",
            vec![V::Str(text.into()), V::Ident("Load")],
            Some(self.tok_pos(index)),
        )
    }

    pub fn tok_pos(&self, index: usize) -> Pos {
        let t = self.token(index);
        Pos {
            lineno: t.lineno as i64,
            col: t.col_offset,
            end_lineno: t.end_lineno as i64,
            end_col: t.end_col_offset,
        }
    }

    fn number_node(&mut self, index: usize) -> Option<V> {
        let text = String::from_utf8_lossy(self.text(index)).into_owned();
        if let Some(digits) = actions::too_many_digits(&text) {
            let msg = format!(
                "Exceeds the limit (4300 digits) for integer string conversion: value has {digits} digits; \
                 use sys.set_int_max_str_digits() to increase the limit - Consider hexadecimal for huge \
                 integer literals to avoid decimal conversion limits."
            );
            let lineno = self.token(index).lineno as i64;
            self.raise_at(lineno, 0, msg);
            return None;
        }
        let complex = text.ends_with('j') || text.ends_with('J');
        let tag = if complex { "complex" } else { "number" };
        Some(V::node(
            "Constant",
            vec![V::Ident(tag)],
            Some(self.tok_pos(index)),
        ))
    }

    fn eval(&mut self, e: &'static Expr) -> Option<V> {
        if self.error_indicator {
            return None;
        }
        match e {
            Expr::Rule(index) => self.rule(*index),
            Expr::Tok(tok) => self.token_leaf(*tok),
            Expr::Keyword(k) => self.expect(Ty::Keyword(k)).map(V::Tok),
            Expr::Op(op) => {
                let op = OPS.iter().find(|o| *o == op).copied().unwrap_or(op);
                self.expect(Ty::Op(op)).map(V::Tok)
            }
            Expr::Soft(word) => {
                if !self.fill_token() {
                    return None;
                }
                if self.ty(self.mark) == Ty::Name && self.text(self.mark) == word.as_bytes() {
                    self.mark += 1;
                    return Some(self.name_node(self.mark - 1));
                }
                None
            }
            Expr::Group(rhs) => self.group(rhs),
            Expr::Opt(inner) => {
                let value = self.eval(inner);
                if self.error_indicator {
                    return None;
                }
                Some(value.unwrap_or(V::Null))
            }
            Expr::Star(inner) | Expr::Plus(inner) => {
                let mut items = Vec::new();
                loop {
                    let start = self.mark;
                    match self.eval(inner) {
                        Some(value) => items.push(value),
                        None => {
                            self.mark = start;
                            break;
                        }
                    }
                }
                if self.error_indicator {
                    return None;
                }
                if matches!(e, Expr::Plus(_)) && items.is_empty() {
                    return None;
                }
                Some(V::Seq(Rc::new(items)))
            }
            Expr::Gather(sep, inner) => {
                let first = self.eval(inner)?;
                let mut items = vec![first];
                loop {
                    let start = self.mark;
                    if self.eval(sep).is_none() {
                        self.mark = start;
                        break;
                    }
                    match self.eval(inner) {
                        Some(value) => items.push(value),
                        None => {
                            self.mark = start;
                            break;
                        }
                    }
                }
                if self.error_indicator {
                    return None;
                }
                Some(V::Seq(Rc::new(items)))
            }
            Expr::Pos(inner) | Expr::Neg(inner) => {
                let start = self.mark;
                let found = self.eval(inner).is_some();
                self.mark = start;
                if self.error_indicator {
                    return None;
                }
                let positive = matches!(e, Expr::Pos(_));
                (found == positive).then_some(V::Null)
            }
            Expr::Forced(inner, shown) => match inner {
                Expr::Op(_) | Expr::Keyword(_) => {
                    if !self.fill_token() {
                        return None;
                    }
                    let value = self.eval(inner);
                    if value.is_none() && !self.error_indicator {
                        let index = self.mark;
                        let t = self.token(index);
                        let (lineno, col) = (t.lineno as i64, t.col_offset + 1);
                        let expected = shown.trim_matches('\'');
                        self.raise_at(lineno, col, format!("expected '{expected}'"));
                    }
                    value
                }
                _ => {
                    let value = self.eval(inner);
                    if self.error_indicator {
                        return None;
                    }
                    if value.is_none() {
                        self.raise_error(false, format!("expected ({shown})"));
                    }
                    value
                }
            },
            Expr::Cut => Some(V::Null),
        }
    }

    fn token_leaf(&mut self, tok: TokType) -> Option<V> {
        let ty = match tok {
            TokType::Name | TokType::SoftKeyword => Ty::Name,
            TokType::Number => Ty::Number,
            TokType::String => Ty::String,
            TokType::FstringStart => Ty::FstringStart,
            TokType::FstringMiddle => Ty::FstringMiddle,
            TokType::FstringEnd => Ty::FstringEnd,
            TokType::Newline => Ty::Newline,
            TokType::Indent => Ty::Indent,
            TokType::Dedent => Ty::Dedent,
            TokType::Endmarker => Ty::Endmarker,
            TokType::TypeComment => {
                self.fill_token();
                return None;
            }
        };
        let index = self.expect(ty)?;
        match tok {
            TokType::Name => Some(self.name_node(index)),
            TokType::SoftKeyword => {
                let text = self.text(index);
                // `_PyPegen_soft_keyword_token` compares with strncmp over the
                // token's length, so any prefix of a soft keyword matches.
                if SOFT_KEYWORDS.iter().any(|k| k.as_bytes().starts_with(text)) {
                    Some(self.name_node(index))
                } else {
                    None
                }
            }
            TokType::Number => self.number_node(index),
            _ => Some(V::Tok(index)),
        }
    }

    fn enter(&mut self) -> bool {
        self.level += 1;
        if self.level >= MAXSTACK {
            self.error_indicator = true;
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
            return false;
        }
        true
    }

    pub fn rule(&mut self, index: usize) -> Option<V> {
        if !self.enter() {
            self.level -= 1;
            return None;
        }
        let result = self.rule_inner(index);
        self.level -= 1;
        result
    }

    fn rule_inner(&mut self, index: usize) -> Option<V> {
        let rule = &RULES[index];
        if self.error_indicator {
            return None;
        }
        let key = (index as u32, self.mark as u32);
        if rule.memo || rule.leader {
            // `_PyPegen_is_memoized` fetches a token before looking.
            if !self.fill_token() {
                return None;
            }
            if let Some((value, end)) = self.memo.get(&key).cloned() {
                self.mark = end;
                return value;
            }
        }
        if rule.leader {
            let start = self.mark;
            let mut result: Option<V> = None;
            let mut result_mark = start;
            loop {
                self.memo.insert(key, (result.clone(), result_mark));
                self.mark = start;
                let raw = self.rule_body(rule);
                if self.error_indicator {
                    return None;
                }
                match raw {
                    Some(value) if self.mark > result_mark => {
                        result_mark = self.mark;
                        result = Some(value);
                    }
                    _ => break,
                }
            }
            self.mark = result_mark;
            return result;
        }
        let cache_key = (
            index as u32,
            self.mark as u32,
            self.call_invalid_rules,
            self.barry,
        );
        if !rule.memo && !rule.lr {
            if let Some((value, end)) = self.cache.get(&cache_key).cloned() {
                self.mark = end;
                return value;
            }
        }
        let start = self.mark;
        let result = self.rule_body(rule);
        if self.error_indicator {
            return None;
        }
        if rule.memo {
            self.memo.insert(key, (result.clone(), self.mark));
        } else if !rule.lr {
            self.cache.insert(cache_key, (result.clone(), self.mark));
        }
        if result.is_none() {
            self.mark = start;
        }
        result
    }

    fn rule_body(&mut self, rule: &'static Rule) -> Option<V> {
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
    fn group(&mut self, rhs: &'static Rhs) -> Option<V> {
        if self.error_indicator {
            return None;
        }
        if !self.enter() {
            self.level -= 1;
            return None;
        }
        let result = self.rhs_inner(rhs);
        self.level -= 1;
        result
    }

    fn rhs_inner(&mut self, rhs: &'static Rhs) -> Option<V> {
        if rhs.extra && !self.fill_token() {
            return None;
        }
        let start = self.mark;
        for alt in rhs.alts {
            if self.error_indicator {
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
            if self.error_indicator {
                return None;
            }
        }
        None
    }

    fn alt(&mut self, alt: &'static Alt, start: usize) -> AltOutcome {
        let mut vars: Vec<(Option<&'static str>, V)> = Vec::with_capacity(alt.items.len());
        let mut cut = false;
        for item in alt.items {
            match self.eval(&item.e) {
                Some(value) => {
                    if matches!(item.e, Expr::Cut) {
                        cut = true;
                    }
                    if !matches!(item.e, Expr::Pos(_) | Expr::Neg(_)) {
                        vars.push((item.name, value));
                    }
                }
                None => {
                    return if cut {
                        AltOutcome::Cut
                    } else {
                        AltOutcome::Failed
                    };
                }
            }
        }
        let value = match alt.action {
            Some(action) => {
                let value = actions::run(self, action, &vars, start);
                if self.error_indicator {
                    return AltOutcome::Matched(None);
                }
                if value.is_null() {
                    None
                } else {
                    Some(value)
                }
            }
            None => match vars.len() {
                1 => {
                    let value = vars.pop().expect("one var").1;
                    if value.is_null() {
                        None
                    } else {
                        Some(value)
                    }
                }
                _ => Some(V::node("Name", vec![V::Str("dummy".into())], None)),
            },
        };
        AltOutcome::Matched(value)
    }

    /// EXTRA: from the alternative's first token to the last non-whitespace token.
    pub fn extra(&self, start: usize) -> Pos {
        let first = self.token(start);
        let mut last = self.token(start);
        let mut m = self.mark;
        while m > 0 {
            m -= 1;
            let ty = self.ty(m);
            last = self.token(m);
            if !matches!(ty, Ty::Endmarker | Ty::Newline | Ty::Indent | Ty::Dedent) {
                break;
            }
        }
        Pos {
            lineno: first.lineno as i64,
            col: first.col_offset,
            end_lineno: last.end_lineno as i64,
            end_col: last.end_col_offset,
        }
    }
}

/// `_PyPegen_run_parser` for `file_input`: `Ok(())` when CPython accepts.
pub(super) fn run(ctx: &Ctx) -> (Result<(), Raised>, Vec<SyntaxWarning>) {
    let mut p = Parser::new(ctx);
    let verdict = run_passes(&mut p);
    (verdict, p.warnings)
}

fn run_passes(p: &mut Parser) -> Result<(), Raised> {
    let first = p.rule(FILE_RULE);
    if first.is_some() && !p.error_indicator {
        return Ok(());
    }
    if p.error.as_ref().is_some_and(|e| e.fatal) {
        return Err(p.error.take().expect("error"));
    }
    let last_token = p.fill.saturating_sub(1);
    p.memo.clear();
    p.cache.clear();
    p.mark = 0;
    p.call_invalid_rules = true;
    if !p.error_indicator {
        p.rule(FILE_RULE);
    }
    Err(set_syntax_error(p, last_token))
}

/// `_Pypegen_set_syntax_error`.
fn set_syntax_error(p: &mut Parser, last_token: usize) -> Raised {
    if let Some(error) = p.error.clone() {
        if error.fatal || error.from_tokenizer {
            return error;
        }
        return full_scan(p, error);
    }
    let ty = p.ty(last_token);
    if matches!(ty, Ty::Indent | Ty::Dedent) {
        let msg = if ty == Ty::Indent {
            "unexpected indent"
        } else {
            "unexpected unindent"
        };
        p.raise_error(false, msg.into());
        return p.error.clone().expect("raised");
    }
    let failure = p.ctx.at_token(last_token, "invalid syntax");
    p.raise_raw(failure, false);
    let error = p.error.clone().expect("raised");
    full_scan(p, error)
}

/// `_PyPegen_tokenize_full_source_to_check_for_errors`.
fn full_scan(p: &mut Parser, error: Raised) -> Raised {
    // Lexing the rest of the file raises the rest of the tokenizer's warnings.
    p.flush_tokenizer_warnings(usize::MAX);
    let Some(failure) = &p.ctx.toks.failure else {
        return error;
    };
    if failure.index < p.fill {
        return error;
    }
    let current = p.known_err_token.unwrap_or(p.fill.saturating_sub(1));
    let err_line = p.token(current).lineno;
    let replacement = if failure.raised.is_some() {
        Some(p.ctx.reached(failure))
    } else {
        match failure.open_paren {
            Some(paren) if err_line > paren.1 => Some(p.ctx.never_closed(paren)),
            _ => None,
        }
    };
    match replacement {
        Some(failure_error) if failure.fstring_depth == 0 => Raised {
            failure: failure_error,
            from_tokenizer: true,
            fatal: false,
        },
        _ => error,
    }
}
