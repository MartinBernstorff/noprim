//! A port of CPython 3.13's tokenizer (`Parser/lexer/lexer.c`, string input, no extra
//! tokens). It exists for its errors: which token fails, with which message, where, and
//! what state (paren stack, f-string nesting) the tokenizer is in when it does. Token
//! positions follow CPython's conventions: `lineno` is 1-based, `col_offset` is a byte
//! offset from the start of the physical line, and -1 when CPython records none.

use super::unicode_tables::{PRINTABLE, XID_CONTINUE, XID_START};
use super::warnings::{Action, Policy, SyntaxWarning};

const EOF: i32 = -1;
const TABSIZE: i32 = 8;
const MAXINDENT: usize = 100;
const MAXLEVEL: usize = 200;
const MAXFSTRINGLEVEL: usize = 150;
const MAX_EXPR_NESTING: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Name,
    Number,
    String,
    FStringStart,
    FStringMiddle,
    FStringEnd,
    Newline,
    Indent,
    Dedent,
    Op,
    EndMarker,
    Error,
}

/// `tok->done` once the tokenizer has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Done {
    Ok,
    Eof,
    Error,
    TabSpace,
    Dedent,
    TooDeep,
    LineCont,
    Eofs,
    Eols,
}

#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub kind: Kind,
    /// Byte range in the tokenizer's buffer, when CPython records one.
    pub start: usize,
    pub end: usize,
    pub lineno: u32,
    pub col_offset: i64,
    pub end_lineno: u32,
    pub end_col_offset: i64,
    /// `tok->cur - tok->line_start` when the token was produced, which CPython uses as
    /// the column of errors raised on tokens that carry no position.
    pub cur_col: i64,
    /// Whether `tok->cur == tok->buf` when the token was produced.
    pub cur_at_buf: bool,
    /// Bracket nesting depth once the token was produced (`token->level`).
    pub level: usize,
}

impl Token {
    pub fn text<'a>(&self, buf: &'a [u8]) -> &'a [u8] {
        &buf[self.start..self.end]
    }
}

/// A `SyntaxError` the tokenizer raised itself (`_PyTokenizer_syntaxerror`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Raised {
    pub lineno: u32,
    pub offset: i64,
    pub msg: String,
}

/// How tokenizing stopped, when it stopped on an error token.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    /// Index of the error token in `Tokens::tokens`.
    pub index: usize,
    pub done: Done,
    pub raised: Option<Raised>,
    /// Innermost unclosed bracket: (char, lineno, byte column).
    pub open_paren: Option<(u8, u32, i64)>,
    pub fstring_depth: usize,
    /// `tok->lineno` and `tok->cur - tok->buf` at failure.
    pub lineno: u32,
    pub cur_from_buf: i64,
}

pub(crate) struct Tokens {
    /// SyntaxWarnings raised while lexing, with the index of the token being lexed.
    pub warnings: Vec<(usize, SyntaxWarning)>,
    pub buf: Vec<u8>,
    /// Length of `buf` without the newline the tokenizer appends to unterminated input:
    /// error lines are re-read from the file, which does not have it.
    pub source_len: usize,
    pub tokens: Vec<Token>,
    pub failure: Option<Failure>,
}

impl Tokens {
    /// Whether parsing could raise any SyntaxWarning: the tokenizer raised one, or a
    /// literal holds an escape that may be invalid. Over-approximates the latter.
    pub fn may_warn(&self) -> bool {
        if !self.warnings.is_empty() {
            return true;
        }
        self.tokens.iter().any(|t| {
            let text = t.text(&self.buf);
            let prefix: Vec<u8> = text
                .iter()
                .take_while(|b| b.is_ascii_alphabetic())
                .map(u8::to_ascii_lowercase)
                .collect();
            let bytes = prefix.contains(&b'b');
            match t.kind {
                Kind::String if prefix.contains(&b'r') => false,
                Kind::String | Kind::FStringMiddle => text.windows(2).any(|pair| {
                    pair[0] == b'\\'
                        && match pair[1] {
                            b'\n'
                            | b'\\'
                            | b'\''
                            | b'"'
                            | b'a'
                            | b'b'
                            | b'f'
                            | b'n'
                            | b'r'
                            | b't'
                            | b'v'
                            | b'x'
                            | b'0'..=b'3' => false,
                            b'u' | b'U' | b'N' => bytes,
                            _ => true,
                        }
                }),
                _ => false,
            }
        })
    }

    /// Whether a decimal integer literal exceeds CPython's 4300-digit conversion limit,
    /// which only the parser's number handling rejects.
    pub fn has_oversized_int(&self) -> bool {
        self.tokens.iter().any(|t| {
            t.kind == Kind::Number
                && t.end - t.start > 4300
                && super::actions::too_many_digits(&String::from_utf8_lossy(t.text(&self.buf)))
                    .is_some()
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModeKind {
    Regular,
    FString,
}

#[derive(Clone, Copy)]
struct Mode {
    kind: ModeKind,
    curly_bracket_depth: i32,
    curly_bracket_expr_start_depth: i32,
    quote: i32,
    quote_size: usize,
    raw: bool,
    start: usize,
    multi_line_start: usize,
    line_start: u32,
    debug: bool,
    in_format_spec: bool,
}

impl Mode {
    fn regular() -> Mode {
        Mode {
            kind: ModeKind::Regular,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: 0,
            quote: 0,
            quote_size: 0,
            raw: false,
            start: 0,
            multi_line_start: 0,
            line_start: 0,
            debug: false,
            in_format_spec: false,
        }
    }

    fn inside_expr(&self) -> bool {
        self.curly_bracket_expr_start_depth >= 0
    }
}

struct Lexer {
    buf: Vec<u8>,
    cur: usize,
    inp: usize,
    line_start: usize,
    buf_start: usize,
    start: Option<usize>,
    multi_line_start: usize,
    done: Done,
    lineno: u32,
    first_lineno: u32,
    col_offset: i64,
    starting_col_offset: i64,
    atbol: bool,
    pendin: i32,
    indent: usize,
    indstack: Vec<i32>,
    altindstack: Vec<i32>,
    parens: Vec<(u8, u32, i64)>,
    modes: Vec<Mode>,
    raised: Option<Raised>,
    policy: Policy,
    token_index: usize,
    warnings: Vec<(usize, SyntaxWarning)>,
}

/// `_PyTokenizer_translate_newlines` with `exec_input`: CRLF and CR become LF, and a
/// final newline is added when missing.
pub(crate) fn translate_newlines(source: &str) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 1);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'\r' {
            out.push(b'\n');
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    if let Some(&last) = out.last() {
        if last != b'\n' {
            out.push(b'\n');
        }
    }
    out
}

fn in_table(table: &[(u32, u32)], ch: u32) -> bool {
    table
        .binary_search_by(|&(lo, hi)| {
            if hi < ch {
                std::cmp::Ordering::Less
            } else if lo > ch {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

pub(crate) fn is_printable(ch: u32) -> bool {
    in_table(PRINTABLE, ch)
}

fn is_ident_start(c: i32) -> bool {
    (b'a' as i32..=b'z' as i32).contains(&c)
        || (b'A' as i32..=b'Z' as i32).contains(&c)
        || c == b'_' as i32
        || c >= 128
}

fn is_ident_char(c: i32) -> bool {
    is_ident_start(c) || is_digit(c)
}

fn is_digit(c: i32) -> bool {
    (b'0' as i32..=b'9' as i32).contains(&c)
}

fn is_xdigit(c: i32) -> bool {
    is_digit(c)
        || (b'a' as i32..=b'f' as i32).contains(&c)
        || (b'A' as i32..=b'F' as i32).contains(&c)
}

fn ch(c: i32) -> char {
    char::from(c as u8)
}

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

/// Number of characters in `bytes` decoded with "replace", as CPython counts columns.
pub(crate) fn char_count(bytes: &[u8]) -> i64 {
    String::from_utf8_lossy(bytes).chars().count() as i64
}

fn two_chars(c1: i32, c2: i32) -> bool {
    let (a, b) = (c1 as u8, c2 as u8);
    if c1 < 0 || c2 < 0 || c1 > 127 || c2 > 127 {
        return false;
    }
    matches!(
        (a, b),
        (b'!', b'=')
            | (b'%', b'=')
            | (b'&', b'=')
            | (b'*', b'*')
            | (b'*', b'=')
            | (b'+', b'=')
            | (b'-', b'=')
            | (b'-', b'>')
            | (b'/', b'/')
            | (b'/', b'=')
            | (b':', b'=')
            | (b'<', b'<')
            | (b'<', b'=')
            | (b'<', b'>')
            | (b'=', b'=')
            | (b'>', b'=')
            | (b'>', b'>')
            | (b'@', b'=')
            | (b'^', b'=')
            | (b'|', b'=')
    )
}

fn three_chars(c1: i32, c2: i32, c3: i32) -> bool {
    if c3 != b'=' as i32 {
        return false;
    }
    matches!(
        (c1 as u8, c2 as u8),
        (b'*', b'*') | (b'/', b'/') | (b'<', b'<') | (b'>', b'>')
    ) || (c1 == b'.' as i32 && c2 == b'.' as i32 && c3 == b'.' as i32)
}

type Step = Result<Kind, ()>;

impl Lexer {
    fn new(buf: Vec<u8>, policy: Policy) -> Lexer {
        Lexer {
            buf,
            cur: 0,
            inp: 0,
            line_start: 0,
            buf_start: 0,
            start: None,
            multi_line_start: 0,
            done: Done::Ok,
            lineno: 0,
            first_lineno: 0,
            col_offset: -1,
            starting_col_offset: -1,
            atbol: true,
            pendin: 0,
            indent: 0,
            indstack: vec![0; MAXINDENT],
            altindstack: vec![0; MAXINDENT],
            parens: Vec::new(),
            modes: vec![Mode::regular()],
            raised: None,
            policy,
            token_index: 0,
            warnings: Vec::new(),
        }
    }

    fn inside_fstring(&self) -> bool {
        self.modes.len() > 1
    }

    fn top(&mut self) -> &mut Mode {
        self.modes.last_mut().expect("mode stack is never empty")
    }

    fn underflow(&mut self) -> bool {
        let end = match self.buf[self.inp..].iter().position(|&b| b == b'\n') {
            Some(i) => self.inp + i + 1,
            None => {
                if self.inp == self.buf.len() {
                    self.done = Done::Eof;
                    return false;
                }
                self.buf.len()
            }
        };
        if self.start.is_none() {
            self.buf_start = self.cur;
        }
        self.line_start = self.cur;
        self.lineno += 1;
        self.col_offset = 0;
        self.inp = end;
        true
    }

    fn nextc(&mut self) -> i32 {
        loop {
            if self.cur != self.inp {
                self.col_offset += 1;
                let c = self.buf[self.cur];
                self.cur += 1;
                return c as i32;
            }
            if self.done != Done::Ok {
                return EOF;
            }
            if !self.underflow() {
                self.cur = self.inp;
                return EOF;
            }
        }
    }

    fn backup(&mut self, c: i32) {
        if c != EOF {
            self.cur -= 1;
            self.col_offset -= 1;
        }
    }

    fn error_known(&mut self, offset: Option<i64>, msg: String) -> Step {
        if self.done == Done::Error {
            return Err(());
        }
        let offset = offset.unwrap_or_else(|| char_count(&self.buf[self.line_start..self.cur]));
        self.raised = Some(Raised {
            lineno: self.lineno,
            offset,
            msg,
        });
        self.done = Done::Error;
        Err(())
    }

    fn error(&mut self, msg: impl Into<String>) -> Step {
        self.error_known(None, msg.into())
    }

    /// `_PyTokenizer_parser_warn`: true when the filters turn it into an error.
    fn warn(&mut self, msg: String) -> bool {
        let lineno = self.lineno;
        match self.policy.action(&msg, lineno) {
            Action::Error => true,
            Action::Ignore => false,
            action => {
                self.warnings.push((
                    self.token_index,
                    SyntaxWarning {
                        lineno,
                        msg,
                        action,
                    },
                ));
                false
            }
        }
    }

    fn indent_error(&mut self) -> Step {
        self.done = Done::TabSpace;
        self.cur = self.inp;
        Err(())
    }

    fn lookahead(&mut self, test: &[u8]) -> bool {
        let mut consumed = 0;
        loop {
            let c = self.nextc();
            if consumed < test.len() && c == test[consumed] as i32 {
                consumed += 1;
                continue;
            }
            let res = consumed == test.len() && !is_ident_char(c);
            self.backup(c);
            while consumed > 0 {
                consumed -= 1;
                self.backup(test[consumed] as i32);
            }
            return res;
        }
    }

    fn verify_end_of_number(&mut self, c: i32, kind: &str) -> Result<(), ()> {
        let r = match u8::try_from(c).ok() {
            Some(b'a') => self.lookahead(b"nd"),
            Some(b'e') => self.lookahead(b"lse"),
            Some(b'f') => self.lookahead(b"or"),
            Some(b'i') => {
                let c2 = self.nextc();
                let r = c2 == b'f' as i32 || c2 == b'n' as i32 || c2 == b's' as i32;
                self.backup(c2);
                r
            }
            Some(b'o') => self.lookahead(b"r"),
            Some(b'n') => self.lookahead(b"ot"),
            _ => false,
        };
        if r {
            self.backup(c);
            let msg = format!("invalid {kind} literal");
            if self.warn(msg.clone()) {
                let _ = self.error(msg);
                return Err(());
            }
            self.nextc();
            return Ok(());
        }
        if c < 128 && is_ident_char(c) {
            self.backup(c);
            let _ = self.error(format!("invalid {kind} literal"));
            return Err(());
        }
        Ok(())
    }

    fn verify_identifier(&mut self) -> Result<(), ()> {
        let start = self.start.expect("identifier has a start");
        let text = String::from_utf8_lossy(&self.buf[start..self.cur]).into_owned();
        let chars: Vec<char> = text.chars().collect();
        let invalid = chars.iter().enumerate().position(|(i, &c)| {
            let table = if i == 0 { XID_START } else { XID_CONTINUE };
            !in_table(table, c as u32)
        });
        let Some(invalid) = invalid else {
            return Ok(());
        };
        let bad = chars[invalid];
        if invalid + 1 < chars.len() {
            let prefix: usize = chars[..=invalid].iter().map(|c| c.len_utf8()).sum();
            self.cur = start + prefix;
        }
        let msg = if is_printable(bad as u32) {
            format!("invalid character '{bad}' (U+{:04X})", bad as u32)
        } else {
            format!("invalid non-printable character U+{:04X}", bad as u32)
        };
        let _ = self.error(msg);
        Err(())
    }

    fn decimal_tail(&mut self) -> Result<i32, ()> {
        loop {
            let mut c;
            loop {
                c = self.nextc();
                if !is_digit(c) {
                    break;
                }
            }
            if c != b'_' as i32 {
                return Ok(c);
            }
            c = self.nextc();
            if !is_digit(c) {
                self.backup(c);
                let _ = self.error("invalid decimal literal");
                return Err(());
            }
        }
    }

    fn continuation_line(&mut self) -> Result<i32, ()> {
        let mut c = self.nextc();
        if c == b'\r' as i32 {
            c = self.nextc();
        }
        if c != b'\n' as i32 {
            self.done = Done::LineCont;
            return Err(());
        }
        c = self.nextc();
        if c == EOF {
            self.done = Done::Eof;
            self.cur = self.inp;
            return Err(());
        }
        self.backup(c);
        Ok(c)
    }

    fn get(&mut self) -> (Step, Option<(usize, usize)>, u32) {
        let mut span = None;
        let step = if self.top().kind == ModeKind::Regular {
            self.normal_mode(&mut span)
        } else {
            self.fstring_mode(&mut span)
        };
        (step, span, self.first_lineno)
    }

    /// Hex, octal and binary literals after the `0x`/`0o`/`0b` prefix letter.
    fn radix_literal(&mut self, kind: &str, valid: fn(i32) -> bool) -> Result<(), ()> {
        let mut c = self.nextc();
        loop {
            if c == b'_' as i32 {
                c = self.nextc();
            }
            if !valid(c) {
                if kind != "hexadecimal" && is_digit(c) {
                    let _ = self.error(format!("invalid digit '{}' in {kind} literal", ch(c)));
                } else {
                    self.backup(c);
                    let _ = self.error(format!("invalid {kind} literal"));
                }
                return Err(());
            }
            loop {
                c = self.nextc();
                if !valid(c) {
                    break;
                }
            }
            if c != b'_' as i32 {
                break;
            }
        }
        if kind != "hexadecimal" && is_digit(c) {
            let _ = self.error(format!("invalid digit '{}' in {kind} literal", ch(c)));
            return Err(());
        }
        self.verify_end_of_number(c, kind)?;
        self.backup(c);
        Ok(())
    }

    /// Everything after the integer part of a decimal number; `stage` says where the
    /// `goto` in CPython would have landed.
    fn float_rest(&mut self, mut c: i32, mut stage: u8) -> Step {
        // 0: after integer part, 1: fraction, 2: exponent, 3: imaginary
        if stage == 0 {
            if c == b'.' as i32 {
                c = self.nextc();
                stage = 1;
            } else {
                stage = 4;
            }
        }
        if stage == 1 {
            if is_digit(c) {
                c = self.decimal_tail()?;
            }
            stage = 4;
        }
        if stage == 4 && (c == b'e' as i32 || c == b'E' as i32) {
            stage = 2;
        }
        if stage == 2 {
            let e = c;
            c = self.nextc();
            if c == b'+' as i32 || c == b'-' as i32 {
                c = self.nextc();
                if !is_digit(c) {
                    self.backup(c);
                    return self.error("invalid decimal literal");
                }
            } else if !is_digit(c) {
                self.backup(c);
                self.verify_end_of_number(e, "decimal")?;
                self.backup(e);
                return Ok(Kind::Number);
            }
            c = self.decimal_tail()?;
            stage = 4;
        }
        if stage == 4 {
            if c == b'j' as i32 || c == b'J' as i32 {
                stage = 3;
            } else {
                self.verify_end_of_number(c, "decimal")?;
            }
        }
        if stage == 3 {
            c = self.nextc();
            self.verify_end_of_number(c, "imaginary")?;
        }
        self.backup(c);
        Ok(Kind::Number)
    }

    fn number(&mut self, mut c: i32) -> Step {
        if c != b'0' as i32 {
            c = self.decimal_tail()?;
            return self.float_rest(c, 0);
        }
        c = self.nextc();
        if c == b'x' as i32 || c == b'X' as i32 {
            self.radix_literal("hexadecimal", is_xdigit)?;
            return Ok(Kind::Number);
        }
        if c == b'o' as i32 || c == b'O' as i32 {
            self.radix_literal("octal", |c| (b'0' as i32..b'8' as i32).contains(&c))?;
            return Ok(Kind::Number);
        }
        if c == b'b' as i32 || c == b'B' as i32 {
            self.radix_literal("binary", |c| c == b'0' as i32 || c == b'1' as i32)?;
            return Ok(Kind::Number);
        }
        let mut nonzero = false;
        loop {
            if c == b'_' as i32 {
                c = self.nextc();
                if !is_digit(c) {
                    self.backup(c);
                    return self.error("invalid decimal literal");
                }
            }
            if c != b'0' as i32 {
                break;
            }
            c = self.nextc();
        }
        let zeros_end = self.cur;
        if is_digit(c) {
            nonzero = true;
            c = self.decimal_tail()?;
        }
        if c == b'.' as i32 {
            c = self.nextc();
            return self.float_rest(c, 1);
        }
        if c == b'e' as i32 || c == b'E' as i32 {
            return self.float_rest(c, 2);
        }
        if c == b'j' as i32 || c == b'J' as i32 {
            return self.float_rest(c, 3);
        }
        if nonzero {
            self.backup(c);
            let start = self.start.expect("number has a start");
            let col = (start + 1 - self.line_start) as i64;
            let _ = zeros_end;
            return self.error_known(
                Some(col),
                "leading zeros in decimal integer literals are not permitted; \
                 use an 0o prefix for octal integers"
                    .into(),
            );
        }
        self.verify_end_of_number(c, "decimal")?;
        self.backup(c);
        Ok(Kind::Number)
    }

    fn fstring_start(&mut self, quote: i32, span: &mut Option<(usize, usize)>) -> Step {
        let start = self.start.expect("f-string has a start");
        let mut quote_size = 1;
        self.first_lineno = self.lineno;
        self.multi_line_start = self.line_start;
        let after = self.nextc();
        if after == quote {
            let after_after = self.nextc();
            if after_after == quote {
                quote_size = 3;
            } else {
                self.backup(after_after);
                self.backup(after);
            }
        }
        if after != quote {
            self.backup(after);
        }
        *span = Some((start, self.cur));
        if self.modes.len() >= MAXFSTRINGLEVEL {
            return self.error("too many nested f-strings");
        }
        let raw = match self.buf[start] {
            b'f' | b'F' => lower(self.buf[start + 1]) == b'r',
            _ => true,
        };
        self.modes.push(Mode {
            kind: ModeKind::FString,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: -1,
            quote,
            quote_size,
            raw,
            start,
            multi_line_start: self.line_start,
            line_start: self.lineno,
            debug: false,
            in_format_spec: false,
        });
        Ok(Kind::FStringStart)
    }

    fn string(&mut self, quote: i32, span: &mut Option<(usize, usize)>) -> Step {
        let start = self.start.expect("string has a start");
        let mut quote_size = 1;
        let mut end_quote_size = 0;
        let mut has_escaped_quote = false;
        self.first_lineno = self.lineno;
        self.multi_line_start = self.line_start;
        let mut c = self.nextc();
        if c == quote {
            c = self.nextc();
            if c == quote {
                quote_size = 3;
            } else {
                end_quote_size = 1;
            }
        }
        if c != quote {
            self.backup(c);
        }
        while end_quote_size != quote_size {
            c = self.nextc();
            if self.done == Done::Error {
                return Err(());
            }
            if c == EOF || (quote_size == 1 && c == b'\n' as i32) {
                self.cur = start + 1;
                self.line_start = self.multi_line_start;
                let detected = self.lineno;
                self.lineno = self.first_lineno;
                if self.inside_fstring() {
                    let mode = *self.top();
                    if mode.quote == quote && mode.quote_size == quote_size {
                        return self.error("f-string: expecting '}'");
                    }
                }
                if quote_size == 3 {
                    let _ = self.error(format!(
                        "unterminated triple-quoted string literal (detected at line {detected})"
                    ));
                    if c != b'\n' as i32 {
                        self.done = Done::Eofs;
                    }
                } else {
                    let msg = if has_escaped_quote {
                        format!(
                            "unterminated string literal (detected at line {detected}); \
                             perhaps you escaped the end quote?"
                        )
                    } else {
                        format!("unterminated string literal (detected at line {detected})")
                    };
                    let _ = self.error(msg);
                    if c != b'\n' as i32 {
                        self.done = Done::Eols;
                    }
                }
                return Err(());
            }
            if c == quote {
                end_quote_size += 1;
            } else {
                end_quote_size = 0;
                if c == b'\\' as i32 {
                    c = self.nextc();
                    if c == quote {
                        has_escaped_quote = true;
                    }
                    if c == b'\r' as i32 {
                        self.nextc();
                    }
                }
            }
        }
        *span = Some((start, self.cur));
        Ok(Kind::String)
    }

    fn normal_mode(&mut self, span: &mut Option<(usize, usize)>) -> Step {
        let mode_index = self.modes.len() - 1;
        'nextline: loop {
            self.start = None;
            self.starting_col_offset = -1;
            let mut blankline = false;
            if self.atbol {
                let mut col: i32 = 0;
                let mut altcol: i32 = 0;
                self.atbol = false;
                let mut cont_line_col = 0;
                let mut c;
                loop {
                    c = self.nextc();
                    if c == b' ' as i32 {
                        col += 1;
                        altcol += 1;
                    } else if c == b'\t' as i32 {
                        col = (col / TABSIZE + 1) * TABSIZE;
                        altcol += 1;
                    } else if c == 0x0c {
                        col = 0;
                        altcol = 0;
                    } else if c == b'\\' as i32 {
                        cont_line_col = if cont_line_col != 0 {
                            cont_line_col
                        } else {
                            col
                        };
                        if self.continuation_line().is_err() {
                            return Err(());
                        }
                    } else {
                        break;
                    }
                }
                self.backup(c);
                if c == b'#' as i32 || c == b'\n' as i32 || c == b'\r' as i32 {
                    blankline = true;
                }
                if !blankline && self.parens.is_empty() {
                    if cont_line_col != 0 {
                        col = cont_line_col;
                        altcol = cont_line_col;
                    }
                    let indent = self.indent;
                    if col == self.indstack[indent] {
                        if altcol != self.altindstack[indent] {
                            return self.indent_error();
                        }
                    } else if col > self.indstack[indent] {
                        if indent + 1 >= MAXINDENT {
                            self.done = Done::TooDeep;
                            self.cur = self.inp;
                            return Err(());
                        }
                        if altcol <= self.altindstack[indent] {
                            return self.indent_error();
                        }
                        self.pendin += 1;
                        self.indent += 1;
                        self.indstack[self.indent] = col;
                        self.altindstack[self.indent] = altcol;
                    } else {
                        while self.indent > 0 && col < self.indstack[self.indent] {
                            self.pendin -= 1;
                            self.indent -= 1;
                        }
                        if col != self.indstack[self.indent] {
                            self.done = Done::Dedent;
                            self.cur = self.inp;
                            return Err(());
                        }
                        if altcol != self.altindstack[self.indent] {
                            return self.indent_error();
                        }
                    }
                }
            }

            self.start = Some(self.cur);
            self.starting_col_offset = self.col_offset;

            if self.pendin != 0 {
                if self.pendin < 0 {
                    self.pendin += 1;
                    return Ok(Kind::Dedent);
                }
                self.pendin -= 1;
                return Ok(Kind::Indent);
            }

            let c = self.nextc();
            self.backup(c);

            'again: loop {
                self.start = None;
                let mut c;
                loop {
                    c = self.nextc();
                    if !(c == b' ' as i32 || c == b'\t' as i32 || c == 0x0c) {
                        break;
                    }
                }
                let start = self.cur.saturating_sub(1);
                self.start = Some(start);
                self.starting_col_offset = self.col_offset - 1;

                if c == b'#' as i32 {
                    while c != EOF && c != b'\n' as i32 && c != b'\r' as i32 {
                        c = self.nextc();
                    }
                }

                if c == EOF {
                    if !self.parens.is_empty() {
                        return Err(());
                    }
                    return if self.done == Done::Eof {
                        Ok(Kind::EndMarker)
                    } else {
                        Err(())
                    };
                }

                if is_ident_start(c) {
                    let (mut saw_b, mut saw_r, mut saw_u, mut saw_f) = (false, false, false, false);
                    loop {
                        let b = c as u8;
                        if !(saw_b || saw_u || saw_f) && (b == b'b' || b == b'B') {
                            saw_b = true;
                        } else if !(saw_b || saw_u || saw_r || saw_f) && (b == b'u' || b == b'U') {
                            saw_u = true;
                        } else if !(saw_r || saw_u) && (b == b'r' || b == b'R') {
                            saw_r = true;
                        } else if !(saw_f || saw_b || saw_u) && (b == b'f' || b == b'F') {
                            saw_f = true;
                        } else {
                            break;
                        }
                        c = self.nextc();
                        if c == b'"' as i32 || c == b'\'' as i32 {
                            if saw_f {
                                return self.fstring_start(c, span);
                            }
                            return self.string(c, span);
                        }
                    }
                    let mut nonascii = false;
                    while is_ident_char(c) {
                        if c >= 128 {
                            nonascii = true;
                        }
                        c = self.nextc();
                    }
                    self.backup(c);
                    if nonascii {
                        self.verify_identifier()?;
                    }
                    *span = Some((start, self.cur));
                    return Ok(Kind::Name);
                }

                if c == b'\r' as i32 {
                    c = self.nextc();
                }

                if c == b'\n' as i32 {
                    self.atbol = true;
                    if blankline || !self.parens.is_empty() {
                        continue 'nextline;
                    }
                    *span = Some((start, self.cur - 1));
                    return Ok(Kind::Newline);
                }

                if c == b'.' as i32 {
                    c = self.nextc();
                    if is_digit(c) {
                        let kind = self.float_rest(c, 1)?;
                        *span = Some((start, self.cur));
                        return Ok(kind);
                    } else if c == b'.' as i32 {
                        c = self.nextc();
                        if c == b'.' as i32 {
                            *span = Some((start, self.cur));
                            return Ok(Kind::Op);
                        }
                        self.backup(c);
                        self.backup(b'.' as i32);
                    } else {
                        self.backup(c);
                    }
                    *span = Some((start, self.cur));
                    return Ok(Kind::Op);
                }

                if is_digit(c) {
                    let kind = self.number(c)?;
                    *span = Some((start, self.cur));
                    return Ok(kind);
                }

                if c == b'\'' as i32 || c == b'"' as i32 {
                    return self.string(c, span);
                }

                if c == b'\\' as i32 {
                    if self.continuation_line().is_err() {
                        return Err(());
                    }
                    continue 'again;
                }

                let is_punctuation =
                    c == b':' as i32 || c == b'}' as i32 || c == b'!' as i32 || c == b'{' as i32;
                if is_punctuation && self.inside_fstring() && self.modes[mode_index].inside_expr() {
                    let mode = self.modes[mode_index];
                    let cursor = mode.curly_bracket_depth - i32::from(c != b'{' as i32);
                    if c == b':' as i32 && cursor == mode.curly_bracket_expr_start_depth {
                        let mode = &mut self.modes[mode_index];
                        mode.kind = ModeKind::FString;
                        mode.in_format_spec = true;
                        *span = Some((start, self.cur));
                        return Ok(Kind::Op);
                    }
                }

                {
                    let c2 = self.nextc();
                    if two_chars(c, c2) {
                        let c3 = self.nextc();
                        if !three_chars(c, c2, c3) {
                            self.backup(c3);
                        }
                        *span = Some((start, self.cur));
                        return Ok(Kind::Op);
                    }
                    self.backup(c2);
                }

                match c as u8 {
                    b'(' | b'[' | b'{' if c < 128 => {
                        if self.parens.len() >= MAXLEVEL {
                            return self.error("too many nested parentheses");
                        }
                        self.parens
                            .push((c as u8, self.lineno, (start - self.line_start) as i64));
                        if self.inside_fstring() {
                            self.modes[mode_index].curly_bracket_depth += 1;
                        }
                    }
                    b')' | b']' | b'}' if c < 128 => {
                        if self.inside_fstring()
                            && self.modes[mode_index].curly_bracket_depth == 0
                            && c == b'}' as i32
                        {
                            return self.error("f-string: single '}' is not allowed");
                        }
                        let Some((opening, open_line, _)) = self.parens.pop() else {
                            return self.error(format!("unmatched '{}'", ch(c)));
                        };
                        let matched = matches!(
                            (opening, c as u8),
                            (b'(', b')') | (b'[', b']') | (b'{', b'}')
                        );
                        if !matched {
                            if self.inside_fstring() && opening == b'{' {
                                let mode = self.modes[mode_index];
                                if mode.curly_bracket_depth - 1
                                    == mode.curly_bracket_expr_start_depth
                                {
                                    return self.error(format!("f-string: unmatched '{}'", ch(c)));
                                }
                            }
                            let msg = if open_line != self.lineno {
                                format!(
                                    "closing parenthesis '{}' does not match opening parenthesis '{}' on line {open_line}",
                                    ch(c),
                                    char::from(opening)
                                )
                            } else {
                                format!(
                                    "closing parenthesis '{}' does not match opening parenthesis '{}'",
                                    ch(c),
                                    char::from(opening)
                                )
                            };
                            return self.error(msg);
                        }
                        if self.inside_fstring() {
                            let mode = &mut self.modes[mode_index];
                            mode.curly_bracket_depth -= 1;
                            if mode.curly_bracket_depth < 0 {
                                return self.error(format!("f-string: unmatched '{}'", ch(c)));
                            }
                            let mode = &mut self.modes[mode_index];
                            if c == b'}' as i32
                                && mode.curly_bracket_depth == mode.curly_bracket_expr_start_depth
                            {
                                mode.curly_bracket_expr_start_depth -= 1;
                                mode.kind = ModeKind::FString;
                                mode.in_format_spec = false;
                                mode.debug = false;
                            }
                        }
                    }
                    _ => {}
                }

                if !is_printable(c as u32) {
                    return self.error(format!("invalid non-printable character U+{c:04X}"));
                }

                if c == b'=' as i32 && self.modes[mode_index].inside_expr() {
                    self.modes[mode_index].debug = true;
                }

                *span = Some((start, self.cur));
                return Ok(Kind::Op);
            }
        }
    }

    fn fstring_mode(&mut self, span: &mut Option<(usize, usize)>) -> Step {
        let start = self.cur;
        self.start = Some(start);
        self.first_lineno = self.lineno;
        self.starting_col_offset = self.col_offset;
        let mut end_quote_size = 0;
        let mut unicode_escape = false;

        let start_char = self.nextc();
        if start_char == b'{' as i32 {
            let peek1 = self.nextc();
            self.backup(peek1);
            self.backup(start_char);
            if peek1 != b'{' as i32 {
                self.top().curly_bracket_expr_start_depth += 1;
                if self.top().curly_bracket_expr_start_depth >= MAX_EXPR_NESTING {
                    return self.error("f-string: expressions nested too deeply");
                }
                self.top().kind = ModeKind::Regular;
                return self.normal_mode(span);
            }
        } else {
            self.backup(start_char);
        }

        let mode = *self.top();
        let mut at_end = true;
        for _ in 0..mode.quote_size {
            let q = self.nextc();
            if q != mode.quote {
                self.backup(q);
                at_end = false;
                break;
            }
        }
        if at_end {
            *span = Some((start, self.cur));
            self.modes.pop();
            return Ok(Kind::FStringEnd);
        }

        self.multi_line_start = self.line_start;
        while end_quote_size != mode.quote_size {
            let c = self.nextc();
            if self.done == Done::Error {
                return Err(());
            }
            let current = *self.top();
            let in_format_spec = current.in_format_spec && current.inside_expr();
            if c == EOF || (mode.quote_size == 1 && c == b'\n' as i32) {
                if in_format_spec && c == b'\n' as i32 {
                    if mode.quote_size == 1 {
                        return self.error(
                            "f-string: newlines are not allowed in format specifiers for single quoted f-strings",
                        );
                    }
                    self.backup(c);
                    self.top().kind = ModeKind::Regular;
                    self.top().in_format_spec = false;
                    *span = Some((start, self.cur));
                    return Ok(Kind::FStringMiddle);
                }
                self.cur = current.start + 1;
                self.line_start = current.multi_line_start;
                let detected = self.lineno;
                self.lineno = current.line_start;
                if mode.quote_size == 3 {
                    let _ = self.error(format!(
                        "unterminated triple-quoted f-string literal (detected at line {detected})"
                    ));
                    if c != b'\n' as i32 {
                        self.done = Done::Eofs;
                    }
                    return Err(());
                }
                return self.error(format!(
                    "unterminated f-string literal (detected at line {detected})"
                ));
            }

            if c == mode.quote {
                end_quote_size += 1;
                continue;
            }
            end_quote_size = 0;

            if c == b'{' as i32 {
                let peek = self.nextc();
                if peek != b'{' as i32 || in_format_spec {
                    self.backup(peek);
                    self.backup(c);
                    self.top().curly_bracket_expr_start_depth += 1;
                    if self.top().curly_bracket_expr_start_depth >= MAX_EXPR_NESTING {
                        return self.error("f-string: expressions nested too deeply");
                    }
                    self.top().kind = ModeKind::Regular;
                    self.top().in_format_spec = false;
                    *span = Some((start, self.cur));
                } else {
                    *span = Some((start, self.cur - 1));
                }
                return Ok(Kind::FStringMiddle);
            } else if c == b'}' as i32 {
                if unicode_escape {
                    *span = Some((start, self.cur));
                    return Ok(Kind::FStringMiddle);
                }
                let peek = self.nextc();
                let cursor = self.top().curly_bracket_depth;
                if peek == b'}' as i32 && !in_format_spec && cursor == 0 {
                    *span = Some((start, self.cur - 1));
                } else {
                    self.backup(peek);
                    self.backup(c);
                    self.top().kind = ModeKind::Regular;
                    self.top().in_format_spec = false;
                    *span = Some((start, self.cur));
                }
                return Ok(Kind::FStringMiddle);
            } else if c == b'\\' as i32 {
                let mut peek = self.nextc();
                if peek == b'\r' as i32 {
                    peek = self.nextc();
                }
                if peek == b'{' as i32 || peek == b'}' as i32 {
                    if !mode.raw {
                        let msg = format!("invalid escape sequence '\\{}'", ch(peek));
                        if self.warn(msg.clone()) {
                            return self.error(msg);
                        }
                    }
                    self.backup(peek);
                    continue;
                }
                if !mode.raw && peek == b'N' as i32 {
                    let p = self.nextc();
                    if p == b'{' as i32 {
                        unicode_escape = true;
                    } else {
                        self.backup(p);
                    }
                }
            }
        }
        for _ in 0..mode.quote_size {
            self.backup(mode.quote);
        }
        *span = Some((start, self.cur));
        Ok(Kind::FStringMiddle)
    }
}

/// Tokenize `source` the way CPython's parser would see it, stopping at the first error.
pub(crate) fn tokenize(source: &str, policy: Policy) -> Tokens {
    let buf = translate_newlines(source);
    let ends_open = !source.is_empty() && !source.ends_with('\n') && !source.ends_with('\r');
    let source_len = buf.len() - usize::from(ends_open);
    let mut lexer = Lexer::new(buf, policy);
    let mut tokens = Vec::new();
    loop {
        lexer.token_index = tokens.len();
        let (step, span, first_lineno) = lexer.get();
        let kind = step.unwrap_or(Kind::Error);
        let is_string = matches!(kind, Kind::String | Kind::FStringMiddle);
        let lineno = if is_string {
            first_lineno
        } else {
            lexer.lineno
        };
        let (start, end, col, end_col) = match span {
            Some((s, e)) => (s, e, lexer.starting_col_offset, lexer.col_offset),
            None => (lexer.cur, lexer.cur, -1, -1),
        };
        tokens.push(Token {
            kind,
            start,
            end,
            lineno,
            col_offset: col,
            end_lineno: lexer.lineno,
            end_col_offset: end_col,
            cur_col: (lexer.cur.saturating_sub(lexer.line_start)) as i64,
            cur_at_buf: lexer.cur == lexer.buf_start,
            level: lexer.parens.len(),
        });
        match kind {
            Kind::EndMarker => {
                return Tokens {
                    warnings: std::mem::take(&mut lexer.warnings),
                    source_len,
                    buf: lexer.buf,
                    tokens,
                    failure: None,
                };
            }
            Kind::Error => {
                let failure = Failure {
                    index: tokens.len() - 1,
                    done: lexer.done,
                    raised: lexer.raised.take(),
                    open_paren: lexer.parens.last().copied(),
                    fstring_depth: lexer.modes.len() - 1,
                    lineno: lexer.lineno,
                    cur_from_buf: lexer.cur as i64 - lexer.buf_start as i64,
                };
                return Tokens {
                    warnings: std::mem::take(&mut lexer.warnings),
                    source_len,
                    buf: lexer.buf,
                    tokens,
                    failure: Some(failure),
                };
            }
            _ => {}
        }
    }
}
