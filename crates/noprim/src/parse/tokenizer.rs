//! A port of `CPython` 3.13's tokenizer (`Parser/lexer/lexer.c`).
//!
//! It reads string input and produces no extra tokens. It exists for its errors: which
//! token fails, with which message, where, and what state (paren stack, f-string
//! nesting) the tokenizer is in when it does. Token positions follow `CPython`'s
//! conventions: `lineno` is 1-based, `col_offset` is a byte offset from the start of
//! the physical line, and -1 when `CPython` records none.

use core::cmp::Ordering;
use core::mem;

use super::actions;
use super::unicode_tables::{PRINTABLE, XID_CONTINUE, XID_START};
use super::warnings::{Action, Policy, SyntaxWarning};

const EOF: i32 = -1;
const TABSIZE: i32 = 8;
const MAXINDENT: usize = 100;
const MAXLEVEL: usize = 200;
const MAXFSTRINGLEVEL: usize = 150;
const MAX_EXPR_NESTING: i32 = 3;

/// A token's type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A name or keyword.
    Name,
    /// A number.
    Number,
    /// A string literal.
    String,
    /// The start of an f-string.
    FStringStart,
    /// Literal text inside an f-string.
    FStringMiddle,
    /// The end of an f-string.
    FStringEnd,
    /// A logical line's end.
    Newline,
    /// An indent.
    Indent,
    /// A dedent.
    Dedent,
    /// An operator.
    Operator,
    /// The end of input.
    EndMarker,
    /// The token the tokenizer failed on.
    Error,
}

/// `tok->done` once the tokenizer has stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    /// `E_OK`: still running.
    Running,
    /// `E_EOF`: input ran out.
    Eof,
    /// `E_ERROR`: a `SyntaxError` was raised.
    Error,
    /// `E_TABSPACE`: inconsistent tabs and spaces.
    TabSpace,
    /// `E_DEDENT`: a dedent to no enclosing level.
    Dedent,
    /// `E_TOODEEP`: too many indentation levels.
    TooDeep,
    /// `E_LINECONT`: a character after a line continuation.
    LineCont,
    /// `E_EOFS`: input ended inside a triple-quoted string.
    Eofs,
    /// `E_EOLS`: a line ended inside a single-quoted string.
    Eols,
}

/// One token and the tokenizer state `CPython` consults when it is the culprit.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    /// The token's type.
    pub kind: Kind,
    /// Start of the byte range in the tokenizer's buffer, when `CPython` records one.
    pub start: usize,
    /// End of the byte range in the tokenizer's buffer.
    pub end: usize,
    /// The line the token starts on.
    pub lineno: u32,
    /// Byte column of the start, or -1.
    pub col_offset: i64,
    /// The line the token ends on.
    pub end_lineno: u32,
    /// Byte column of the end, or -1.
    pub end_col_offset: i64,
    /// `tok->cur - tok->line_start` when the token was produced, which `CPython` uses as
    /// the column of errors raised on tokens that carry no position.
    pub cur_col: i64,
    /// Whether `tok->cur == tok->buf` when the token was produced.
    pub cur_at_buf: bool,
    /// Bracket nesting depth once the token was produced (`token->level`).
    pub level: usize,
}

/// What a lookup past the end of an empty token list finds; tokenizing always produces
/// at least the final token, so it is never returned in practice.
static NO_TOKEN: Token = Token {
    kind: Kind::EndMarker,
    start: 0,
    end: 0,
    lineno: 0,
    col_offset: -1,
    end_lineno: 0,
    end_col_offset: -1,
    cur_col: 0,
    cur_at_buf: false,
    level: 0,
};

impl Token {
    /// The token's bytes in `buf`.
    #[must_use]
    pub fn text<'buf>(&self, buf: &'buf [u8]) -> &'buf [u8] {
        buf.get(self.start..self.end).unwrap_or_default()
    }
}

/// A `SyntaxError` the tokenizer raised itself (`_PyTokenizer_syntaxerror`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raised {
    /// The line it was raised on.
    pub lineno: u32,
    /// The character offset `CPython` reports.
    pub offset: i64,
    /// The message.
    pub msg: String,
}

/// How tokenizing stopped, when it stopped on an error token.
#[derive(Clone, Debug)]
pub struct Failure {
    /// Index of the error token in `TokenStream::tokens`.
    pub index: usize,
    /// Why the tokenizer stopped.
    pub done: Done,
    /// The `SyntaxError` it raised, if it raised one.
    pub raised: Option<Raised>,
    /// Innermost unclosed bracket: (char, lineno, byte column).
    pub open_paren: Option<(u8, u32, i64)>,
    /// How many f-strings were open.
    pub fstring_depth: usize,
    /// `tok->lineno` at failure.
    pub lineno: u32,
    /// `tok->cur - tok->buf` at failure.
    pub cur_from_buf: i64,
}

/// Everything tokenizing a source produced.
#[derive(Debug)]
pub struct TokenStream {
    /// `SyntaxWarnings` raised while lexing, with the index of the token being lexed.
    pub warnings: Vec<(usize, SyntaxWarning)>,
    /// The source with newlines translated.
    pub buf: Vec<u8>,
    /// Length of `buf` without the newline the tokenizer appends to unterminated input:
    /// error lines are re-read from the file, which does not have it.
    pub source_len: usize,
    /// The tokens, ending with `ENDMARKER` or an error token.
    pub tokens: Vec<Token>,
    /// How tokenizing failed, if it did.
    pub failure: Option<Failure>,
}

/// Whether the escape `\` + `next` may be an invalid escape sequence.
const fn escape_may_warn(next: u8, bytes: bool) -> bool {
    match next {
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
}

impl TokenStream {
    /// The token at `index`, or the last one when `index` is past the end.
    #[must_use]
    pub fn token(&self, index: usize) -> &Token {
        self.tokens
            .get(index)
            .or_else(|| self.tokens.last())
            .unwrap_or(&NO_TOKEN)
    }

    /// Whether parsing could raise any `SyntaxWarning`: the tokenizer raised one, or a
    /// literal holds an escape that may be invalid. Over-approximates the latter.
    #[must_use]
    pub fn may_warn(&self) -> bool {
        if !self.warnings.is_empty() {
            return true;
        }
        self.tokens.iter().any(|token| {
            let text = token.text(&self.buf);
            let prefix: Vec<u8> = text
                .iter()
                .take_while(|byte| byte.is_ascii_alphabetic())
                .map(u8::to_ascii_lowercase)
                .collect();
            let bytes = prefix.contains(&b'b');
            match token.kind {
                Kind::String if prefix.contains(&b'r') => false,
                Kind::String | Kind::FStringMiddle => text
                    .windows(2)
                    .any(|pair| matches!(pair, [b'\\', next] if escape_may_warn(*next, bytes))),
                Kind::Name
                | Kind::Number
                | Kind::FStringStart
                | Kind::FStringEnd
                | Kind::Newline
                | Kind::Indent
                | Kind::Dedent
                | Kind::Operator
                | Kind::EndMarker
                | Kind::Error => false,
            }
        })
    }

    /// Whether a decimal integer literal exceeds `CPython`'s 4300-digit conversion limit,
    /// which only the parser's number handling rejects.
    #[must_use]
    pub fn has_oversized_int(&self) -> bool {
        self.tokens.iter().any(|token| {
            token.kind == Kind::Number
                && token.end.strict_sub(token.start) > 4300
                && actions::too_many_digits(&String::from_utf8_lossy(token.text(&self.buf)))
                    .is_some()
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModeKind {
    Regular,
    FString,
}

/// `tokenizer_mode`: one level of f-string nesting, or the regular mode outside them.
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
    in_format_spec: bool,
}

impl Mode {
    const fn regular() -> Self {
        Self {
            kind: ModeKind::Regular,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: 0,
            quote: 0,
            quote_size: 0,
            raw: false,
            start: 0,
            multi_line_start: 0,
            line_start: 0,
            in_format_spec: false,
        }
    }

    const fn inside_expr(&self) -> bool {
        self.curly_bracket_expr_start_depth >= 0
    }
}

/// A string literal being lexed: where it starts and how it is quoted.
#[derive(Clone, Copy)]
struct Literal {
    start: usize,
    quote: i32,
    quote_size: usize,
}

/// What lexing from the start of a token found.
enum Lexed {
    Token(Kind),
    /// A blank line or a newline inside brackets: start over on the next line.
    NextLine,
    /// A line continuation: carry on lexing the same logical line.
    Again,
}

/// Where `float_rest` picks up, in place of the `goto`s in `CPython`.
#[derive(Clone, Copy)]
enum Stage {
    AfterInteger,
    Fraction,
    Exponent,
    Imaginary,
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
    /// `indstack` and `altindstack` as (col, altcol) pairs; the base level is never
    /// popped.
    indents: Vec<(i32, i32)>,
    parens: Vec<(u8, u32, i64)>,
    /// The innermost mode, and below it the modes it is nested in.
    mode: Mode,
    enclosing: Vec<Mode>,
    raised: Option<Raised>,
    policy: Policy,
    token_index: usize,
    warnings: Vec<(usize, SyntaxWarning)>,
}

/// `_PyTokenizer_translate_newlines` with `exec_input`: CRLF and CR become LF, and a
/// final newline is added when missing.
#[must_use]
pub fn translate_newlines(source: &str) -> Vec<u8> {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().strict_add(1));
    let mut rest = bytes.iter().peekable();
    while let Some(&byte) = rest.next() {
        if byte == b'\r' {
            out.push(b'\n');
            let _crlf: Option<&u8> = rest.next_if_eq(&&b'\n');
        } else {
            out.push(byte);
        }
    }
    if let Some(&last) = out.last()
        && last != b'\n'
    {
        out.push(b'\n');
    }
    out
}

fn in_table(table: &[(u32, u32)], code: u32) -> bool {
    table
        .binary_search_by(|&(low, high)| {
            if high < code {
                Ordering::Less
            } else if low > code {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

/// `str.isprintable` for one code point.
#[must_use]
pub fn is_printable(code: u32) -> bool {
    in_table(PRINTABLE, code)
}

/// The low byte of a character, as C's `(unsigned char)` cast keeps it.
const fn low_byte(byte: i32) -> u8 {
    let [low, ..] = byte.to_le_bytes();
    low
}

/// A character reinterpreted as unsigned, as C's `(unsigned int)` cast does.
const fn as_unsigned(byte: i32) -> u32 {
    u32::from_le_bytes(byte.to_le_bytes())
}

/// A byte count as a column: buffers never exceed `isize::MAX` bytes, so it always fits.
fn to_i64(count: usize) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn is_ident_start(byte: i32) -> bool {
    matches!(u8::try_from(byte), Ok(b'a'..=b'z' | b'A'..=b'Z' | b'_')) || byte >= 128
}

fn is_ident_char(byte: i32) -> bool {
    is_ident_start(byte) || is_digit(byte)
}

fn is_digit(byte: i32) -> bool {
    matches!(u8::try_from(byte), Ok(b'0'..=b'9'))
}

fn is_xdigit(byte: i32) -> bool {
    matches!(
        u8::try_from(byte),
        Ok(b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F')
    )
}

fn is_octal(byte: i32) -> bool {
    matches!(u8::try_from(byte), Ok(b'0'..=b'7'))
}

fn is_binary(byte: i32) -> bool {
    matches!(u8::try_from(byte), Ok(b'0' | b'1'))
}

fn is_quote(byte: i32) -> bool {
    byte == i32::from(b'"') || byte == i32::from(b'\'')
}

/// The character a byte stands for in an error message.
fn display_byte(byte: i32) -> char {
    char::from(low_byte(byte))
}

/// Number of characters in `bytes` decoded with "replace", as `CPython` counts columns.
#[must_use]
pub fn char_count(bytes: &[u8]) -> i64 {
    to_i64(String::from_utf8_lossy(bytes).chars().count())
}

fn two_chars(first: i32, second: i32) -> bool {
    let (Ok(left), Ok(right)) = (u8::try_from(first), u8::try_from(second)) else {
        return false;
    };
    if !left.is_ascii() || !right.is_ascii() {
        return false;
    }
    matches!(
        (left, right),
        (
            b'!' | b'%'
                | b'&'
                | b'*'
                | b'+'
                | b'-'
                | b'/'
                | b':'
                | b'<'
                | b'='
                | b'>'
                | b'@'
                | b'^'
                | b'|',
            b'='
        ) | (b'*', b'*')
            | (b'-' | b'<' | b'>', b'>')
            | (b'/', b'/')
            | (b'<', b'<')
    )
}

fn three_chars(first: i32, second: i32, third: i32) -> bool {
    third == i32::from(b'=')
        && matches!(
            (low_byte(first), low_byte(second)),
            (b'*', b'*') | (b'/', b'/') | (b'<', b'<') | (b'>', b'>')
        )
}

/// The number literal kind a `0x`, `0o` or `0b` prefix letter starts, and its digits.
/// Whether a character is a digit of some kind.
type DigitTest = fn(i32) -> bool;

fn radix(byte: i32) -> Option<(&'static str, DigitTest)> {
    match u8::try_from(byte) {
        Ok(b'x' | b'X') => Some(("hexadecimal", is_xdigit)),
        Ok(b'o' | b'O') => Some(("octal", is_octal)),
        Ok(b'b' | b'B') => Some(("binary", is_binary)),
        Ok(_) | Err(_) => None,
    }
}

const PREFIX_B: u8 = 1;
const PREFIX_R: u8 = 2;
const PREFIX_U: u8 = 4;
const PREFIX_F: u8 = 8;

/// The string prefix letter `byte` is, as a bit.
const fn prefix_bit(byte: i32) -> u8 {
    match low_byte(byte) {
        b'b' | b'B' => PREFIX_B,
        b'r' | b'R' => PREFIX_R,
        b'u' | b'U' => PREFIX_U,
        b'f' | b'F' => PREFIX_F,
        _ => 0,
    }
}

/// The prefix letters that rule out another one: no `bu`, `ur`, `bf`, `ff` and so on.
const fn prefix_conflicts(bit: u8) -> u8 {
    match bit {
        PREFIX_B => PREFIX_B | PREFIX_U | PREFIX_F,
        PREFIX_R => PREFIX_R | PREFIX_U,
        PREFIX_U => PREFIX_B | PREFIX_R | PREFIX_U | PREFIX_F,
        PREFIX_F => PREFIX_F | PREFIX_B | PREFIX_U,
        _ => 0,
    }
}

const fn brackets_match(opening: u8, closing: u8) -> bool {
    matches!(
        (opening, closing),
        (b'(', b')') | (b'[', b']') | (b'{', b'}')
    )
}

const fn first_nonzero(current: i32, col: i32) -> i32 {
    if current != 0 { current } else { col }
}

type Step = Result<Kind, ()>;
type Span = Option<(usize, usize)>;

impl Lexer {
    fn new(buf: Vec<u8>, policy: Policy) -> Self {
        Self {
            buf,
            cur: 0,
            inp: 0,
            line_start: 0,
            buf_start: 0,
            start: None,
            multi_line_start: 0,
            done: Done::Running,
            lineno: 0,
            first_lineno: 0,
            col_offset: -1,
            starting_col_offset: -1,
            atbol: true,
            pendin: 0,
            indents: vec![(0, 0)],
            parens: Vec::new(),
            mode: Mode::regular(),
            enclosing: Vec::new(),
            raised: None,
            policy,
            token_index: 0,
            warnings: Vec::new(),
        }
    }

    const fn inside_fstring(&self) -> bool {
        !self.enclosing.is_empty()
    }

    fn pop_mode(&mut self) {
        if let Some(outer) = self.enclosing.pop() {
            self.mode = outer;
        }
    }

    fn underflow(&mut self) -> bool {
        let newline = self
            .buf
            .get(self.inp..)
            .and_then(|rest| rest.iter().position(|&byte| byte == b'\n'));
        let end = if let Some(offset) = newline {
            self.inp.strict_add(offset).strict_add(1)
        } else {
            if self.inp == self.buf.len() {
                self.done = Done::Eof;
                return false;
            }
            self.buf.len()
        };
        if self.start.is_none() {
            self.buf_start = self.cur;
        }
        self.line_start = self.cur;
        self.lineno = self.lineno.strict_add(1);
        self.col_offset = 0;
        self.inp = end;
        true
    }

    fn nextc(&mut self) -> i32 {
        loop {
            if self.cur != self.inp
                && let Some(&byte) = self.buf.get(self.cur)
            {
                self.col_offset = self.col_offset.strict_add(1);
                self.cur = self.cur.strict_add(1);
                return i32::from(byte);
            }
            if self.done != Done::Running {
                return EOF;
            }
            if !self.underflow() {
                self.cur = self.inp;
                return EOF;
            }
        }
    }

    const fn backup(&mut self, byte: i32) {
        if byte != EOF {
            self.cur = self.cur.strict_sub(1);
            self.col_offset = self.col_offset.strict_sub(1);
        }
    }

    fn error_known<T>(&mut self, offset: Option<i64>, msg: String) -> Result<T, ()> {
        if self.done == Done::Error {
            return Err(());
        }
        let column = offset.unwrap_or_else(|| {
            char_count(self.buf.get(self.line_start..self.cur).unwrap_or_default())
        });
        self.raised = Some(Raised {
            lineno: self.lineno,
            offset: column,
            msg,
        });
        self.done = Done::Error;
        Err(())
    }

    fn error<T, M>(&mut self, msg: M) -> Result<T, ()>
    where
        M: Into<String>,
    {
        self.error_known(None, msg.into())
    }

    /// `_PyTokenizer_parser_warn`: true when the filters turn it into an error.
    fn warn(&mut self, msg: String) -> bool {
        let lineno = self.lineno;
        match self.policy.action(&msg, lineno) {
            Action::Error => true,
            Action::Ignore => false,
            action @ (Action::Default | Action::Always | Action::Module | Action::Once) => {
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

    const fn indent_error<T>(&mut self) -> Result<T, ()> {
        self.done = Done::TabSpace;
        self.cur = self.inp;
        Err(())
    }

    fn lookahead(&mut self, test: &[u8]) -> bool {
        let mut consumed = 0_usize;
        let mut byte = self.nextc();
        while let Some(&expected) = test.get(consumed)
            && byte == i32::from(expected)
        {
            consumed = consumed.strict_add(1);
            byte = self.nextc();
        }
        let matched = consumed == test.len() && !is_ident_char(byte);
        self.backup(byte);
        for &expected in test.iter().take(consumed).rev() {
            self.backup(i32::from(expected));
        }
        matched
    }

    /// Whether a keyword that may follow a number without a space starts at `byte`.
    fn keyword_follows(&mut self, byte: i32) -> bool {
        match u8::try_from(byte) {
            Ok(b'a') => self.lookahead(b"nd"),
            Ok(b'e') => self.lookahead(b"lse"),
            Ok(b'f') => self.lookahead(b"or"),
            Ok(b'i') => {
                let next = self.nextc();
                self.backup(next);
                next == i32::from(b'f') || next == i32::from(b'n') || next == i32::from(b's')
            }
            Ok(b'o') => self.lookahead(b"r"),
            Ok(b'n') => self.lookahead(b"ot"),
            Ok(_) | Err(_) => false,
        }
    }

    fn verify_end_of_number(&mut self, byte: i32, kind: &str) -> Result<(), ()> {
        if self.keyword_follows(byte) {
            self.backup(byte);
            let msg = format!("invalid {kind} literal");
            if self.warn(msg.clone()) {
                return self.error(msg);
            }
            let _keyword_start = self.nextc();
            return Ok(());
        }
        if byte < 128_i32 && is_ident_char(byte) {
            self.backup(byte);
            return self.error(format!("invalid {kind} literal"));
        }
        Ok(())
    }

    fn verify_identifier(&mut self, start: usize) -> Result<(), ()> {
        let raw = self.buf.get(start..self.cur).unwrap_or_default();
        let text = String::from_utf8_lossy(raw).into_owned();
        let invalid = text.chars().enumerate().find(|&(index, chr)| {
            let table = if index == 0 { XID_START } else { XID_CONTINUE };
            !in_table(table, u32::from(chr))
        });
        let Some((index, bad)) = invalid else {
            return Ok(());
        };
        if index.strict_add(1) < text.chars().count() {
            let prefix: usize = text
                .chars()
                .take(index.strict_add(1))
                .map(char::len_utf8)
                .sum();
            self.cur = start.strict_add(prefix);
        }
        let code = u32::from(bad);
        let msg = if is_printable(code) {
            format!("invalid character '{bad}' (U+{code:04X})")
        } else {
            format!("invalid non-printable character U+{code:04X}")
        };
        self.error(msg)
    }

    fn skip_while(&mut self, accept: DigitTest) -> i32 {
        let mut byte = self.nextc();
        while accept(byte) {
            byte = self.nextc();
        }
        byte
    }

    /// The digit after a `_` in a number, which must be there.
    fn digit_after_underscore(&mut self) -> Result<i32, ()> {
        let byte = self.nextc();
        if !is_digit(byte) {
            self.backup(byte);
            return self.error("invalid decimal literal");
        }
        Ok(byte)
    }

    fn decimal_tail(&mut self) -> Result<i32, ()> {
        loop {
            let byte = self.skip_while(is_digit);
            if byte != i32::from(b'_') {
                return Ok(byte);
            }
            let _digit: i32 = self.digit_after_underscore()?;
        }
    }

    fn continuation_line(&mut self) -> Result<(), ()> {
        let mut byte = self.nextc();
        if byte == i32::from(b'\r') {
            byte = self.nextc();
        }
        if byte != i32::from(b'\n') {
            self.done = Done::LineCont;
            return Err(());
        }
        byte = self.nextc();
        if byte == EOF {
            self.done = Done::Eof;
            self.cur = self.inp;
            return Err(());
        }
        self.backup(byte);
        Ok(())
    }

    fn next_step(&mut self) -> (Step, Span, u32) {
        let mut span = None;
        let step = if self.mode.kind == ModeKind::Regular {
            self.normal_mode(&mut span)
        } else {
            self.fstring_mode(&mut span)
        };
        (step, span, self.first_lineno)
    }

    fn bad_radix_digit(&mut self, kind: &str, byte: i32) -> Result<(), ()> {
        if kind != "hexadecimal" && is_digit(byte) {
            return self.error(format!(
                "invalid digit '{}' in {kind} literal",
                display_byte(byte)
            ));
        }
        self.backup(byte);
        self.error(format!("invalid {kind} literal"))
    }

    /// Hex, octal and binary literals after the `0x`/`0o`/`0b` prefix letter.
    fn radix_literal(&mut self, kind: &str, valid: DigitTest) -> Result<(), ()> {
        let mut byte = self.nextc();
        loop {
            if byte == i32::from(b'_') {
                byte = self.nextc();
            }
            if !valid(byte) {
                return self.bad_radix_digit(kind, byte);
            }
            byte = self.skip_while(valid);
            if byte != i32::from(b'_') {
                break;
            }
        }
        if kind != "hexadecimal" && is_digit(byte) {
            return self.error(format!(
                "invalid digit '{}' in {kind} literal",
                display_byte(byte)
            ));
        }
        self.verify_end_of_number(byte, kind)?;
        self.backup(byte);
        Ok(())
    }

    /// Everything after the integer part of a decimal number; `stage` says where the
    /// `goto` in `CPython` would have landed.
    fn float_rest(&mut self, byte: i32, stage: Stage) -> Step {
        match stage {
            Stage::AfterInteger if byte == i32::from(b'.') => {
                let next = self.nextc();
                self.float_rest(next, Stage::Fraction)
            }
            Stage::AfterInteger => self.after_mantissa(byte),
            Stage::Fraction => {
                let end = if is_digit(byte) {
                    self.decimal_tail()?
                } else {
                    byte
                };
                self.after_mantissa(end)
            }
            Stage::Exponent => self.exponent(byte),
            Stage::Imaginary => self.imaginary(),
        }
    }

    fn after_mantissa(&mut self, byte: i32) -> Step {
        if byte == i32::from(b'e') || byte == i32::from(b'E') {
            return self.exponent(byte);
        }
        self.suffix(byte)
    }

    /// The exponent, from its `e` on.
    fn exponent(&mut self, marker: i32) -> Step {
        let mut byte = self.nextc();
        let signed = byte == i32::from(b'+') || byte == i32::from(b'-');
        if signed {
            byte = self.nextc();
        }
        if !is_digit(byte) {
            self.backup(byte);
            return if signed {
                self.error("invalid decimal literal")
            } else {
                self.verify_end_of_number(marker, "decimal")?;
                self.backup(marker);
                Ok(Kind::Number)
            };
        }
        let end = self.decimal_tail()?;
        self.suffix(end)
    }

    /// After the mantissa and exponent: a `j` or the end of the number.
    fn suffix(&mut self, byte: i32) -> Step {
        if byte == i32::from(b'j') || byte == i32::from(b'J') {
            return self.imaginary();
        }
        self.verify_end_of_number(byte, "decimal")?;
        self.backup(byte);
        Ok(Kind::Number)
    }

    fn imaginary(&mut self) -> Step {
        let byte = self.nextc();
        self.verify_end_of_number(byte, "imaginary")?;
        self.backup(byte);
        Ok(Kind::Number)
    }

    fn number(&mut self, start: usize, first: i32) -> Step {
        if first != i32::from(b'0') {
            let byte = self.decimal_tail()?;
            return self.float_rest(byte, Stage::AfterInteger);
        }
        let byte = self.nextc();
        if let Some((kind, valid)) = radix(byte) {
            self.radix_literal(kind, valid)?;
            return Ok(Kind::Number);
        }
        self.zero_number(start, byte)
    }

    /// A decimal number starting with `0`, whose next character is `byte`.
    fn zero_number(&mut self, start: usize, after_zero: i32) -> Step {
        let mut byte = after_zero;
        loop {
            if byte == i32::from(b'_') {
                byte = self.digit_after_underscore()?;
            }
            if byte != i32::from(b'0') {
                break;
            }
            byte = self.nextc();
        }
        let nonzero = is_digit(byte);
        if nonzero {
            byte = self.decimal_tail()?;
        }
        if byte == i32::from(b'.') {
            let next = self.nextc();
            return self.float_rest(next, Stage::Fraction);
        }
        if byte == i32::from(b'e') || byte == i32::from(b'E') {
            return self.float_rest(byte, Stage::Exponent);
        }
        if byte == i32::from(b'j') || byte == i32::from(b'J') {
            return self.float_rest(byte, Stage::Imaginary);
        }
        if nonzero {
            self.backup(byte);
            let col = to_i64(start.strict_add(1).strict_sub(self.line_start));
            return self.error_known(
                Some(col),
                "leading zeros in decimal integer literals are not permitted; \
                 use an 0o prefix for octal integers"
                    .into(),
            );
        }
        self.verify_end_of_number(byte, "decimal")?;
        self.backup(byte);
        Ok(Kind::Number)
    }

    fn fstring_start(&mut self, start: usize, quote: i32, span: &mut Span) -> Step {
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
        if self.enclosing.len().strict_add(1) >= MAXFSTRINGLEVEL {
            return self.error("too many nested f-strings");
        }
        let raw = match self.buf.get(start..) {
            Some([b'f' | b'F', second, ..]) => second.eq_ignore_ascii_case(&b'r'),
            Some(_) | None => true,
        };
        let nested = Mode {
            kind: ModeKind::FString,
            curly_bracket_depth: 0,
            curly_bracket_expr_start_depth: -1,
            quote,
            quote_size,
            raw,
            start,
            multi_line_start: self.line_start,
            line_start: self.lineno,
            in_format_spec: false,
        };
        let outer = mem::replace(&mut self.mode, nested);
        self.enclosing.push(outer);
        Ok(Kind::FStringStart)
    }

    /// After a backslash in a string: whether it escaped the quote.
    fn string_escape(&mut self, quote: i32) -> bool {
        let next = self.nextc();
        if next == i32::from(b'\r') {
            let _line_end = self.nextc();
        }
        next == quote
    }

    fn string(&mut self, start: usize, quote: i32, span: &mut Span) -> Step {
        let mut quote_size = 1;
        let mut end_quote_size = 0;
        let mut has_escaped_quote = false;
        self.first_lineno = self.lineno;
        self.multi_line_start = self.line_start;
        let mut byte = self.nextc();
        if byte == quote {
            byte = self.nextc();
            if byte == quote {
                quote_size = 3;
            } else {
                end_quote_size = 1;
            }
        }
        if byte != quote {
            self.backup(byte);
        }
        let literal = Literal {
            start,
            quote,
            quote_size,
        };
        while end_quote_size != quote_size {
            byte = self.nextc();
            if self.done == Done::Error {
                return Err(());
            }
            if byte == EOF || (quote_size == 1 && byte == i32::from(b'\n')) {
                return self.unterminated_string(literal, byte, has_escaped_quote);
            }
            if byte == quote {
                end_quote_size = end_quote_size.strict_add(1);
                continue;
            }
            end_quote_size = 0;
            if byte == i32::from(b'\\') {
                has_escaped_quote |= self.string_escape(quote);
            }
        }
        *span = Some((start, self.cur));
        Ok(Kind::String)
    }

    fn unterminated_string(&mut self, literal: Literal, byte: i32, escaped_quote: bool) -> Step {
        self.cur = literal.start.strict_add(1);
        self.line_start = self.multi_line_start;
        let detected = self.lineno;
        self.lineno = self.first_lineno;
        if self.inside_fstring()
            && self.mode.quote == literal.quote
            && self.mode.quote_size == literal.quote_size
        {
            return self.error("f-string: expecting '}'");
        }
        if literal.quote_size == 3 {
            let raised = self.error(format!(
                "unterminated triple-quoted string literal (detected at line {detected})"
            ));
            if byte != i32::from(b'\n') {
                self.done = Done::Eofs;
            }
            return raised;
        }
        let msg = if escaped_quote {
            format!(
                "unterminated string literal (detected at line {detected}); \
                 perhaps you escaped the end quote?"
            )
        } else {
            format!("unterminated string literal (detected at line {detected})")
        };
        let raised = self.error(msg);
        if byte != i32::from(b'\n') {
            self.done = Done::Eols;
        }
        raised
    }

    fn normal_mode(&mut self, span: &mut Span) -> Step {
        loop {
            self.start = None;
            self.starting_col_offset = -1;
            let blankline = self.atbol && self.line_indentation()?;
            self.start = Some(self.cur);
            self.starting_col_offset = self.col_offset;
            if let Some(kind) = self.pending_indent() {
                return Ok(kind);
            }
            let byte = self.nextc();
            self.backup(byte);
            if let Some(kind) = self.logical_line_token(blankline, span)? {
                return Ok(kind);
            }
        }
    }

    /// Measures a new line's indentation and queues its INDENT or DEDENT tokens;
    /// returns whether the line is blank.
    fn line_indentation(&mut self) -> Result<bool, ()> {
        self.atbol = false;
        let mut col: i32 = 0;
        let mut altcol: i32 = 0;
        let mut cont_line_col = 0_i32;
        let byte = loop {
            let byte = self.nextc();
            match u8::try_from(byte) {
                Ok(b' ') => {
                    col = col.strict_add(1);
                    altcol = altcol.strict_add(1);
                }
                Ok(b'\t') => {
                    col = col.strict_div(TABSIZE).strict_add(1).strict_mul(TABSIZE);
                    altcol = altcol.strict_add(1);
                }
                Ok(0x0c) => {
                    col = 0_i32;
                    altcol = 0_i32;
                }
                Ok(b'\\') => {
                    cont_line_col = first_nonzero(cont_line_col, col);
                    self.continuation_line()?;
                }
                Ok(_) | Err(_) => break byte,
            }
        };
        self.backup(byte);
        let blankline =
            byte == i32::from(b'#') || byte == i32::from(b'\n') || byte == i32::from(b'\r');
        if blankline || !self.parens.is_empty() {
            return Ok(blankline);
        }
        if cont_line_col != 0_i32 {
            col = cont_line_col;
            altcol = cont_line_col;
        }
        self.apply_indentation(col, altcol)?;
        Ok(false)
    }

    fn top_indent(&self) -> (i32, i32) {
        self.indents.last().copied().unwrap_or_default()
    }

    fn apply_indentation(&mut self, col: i32, altcol: i32) -> Result<(), ()> {
        let (top_col, top_altcol) = self.top_indent();
        match col.cmp(&top_col) {
            Ordering::Equal if altcol != top_altcol => self.indent_error(),
            Ordering::Equal => Ok(()),
            Ordering::Greater => self.indent_more(col, altcol),
            Ordering::Less => self.dedent_to(col, altcol),
        }
    }

    fn indent_more(&mut self, col: i32, altcol: i32) -> Result<(), ()> {
        if self.indents.len() >= MAXINDENT {
            self.done = Done::TooDeep;
            self.cur = self.inp;
            return Err(());
        }
        if altcol <= self.top_indent().1 {
            return self.indent_error();
        }
        self.pendin = self.pendin.strict_add(1);
        self.indents.push((col, altcol));
        Ok(())
    }

    fn dedent_to(&mut self, col: i32, altcol: i32) -> Result<(), ()> {
        while self.indents.len() > 1 && col < self.top_indent().0 {
            self.pendin = self.pendin.strict_sub(1);
            let _level: Option<(i32, i32)> = self.indents.pop();
        }
        let (top_col, top_altcol) = self.top_indent();
        if col != top_col {
            self.done = Done::Dedent;
            self.cur = self.inp;
            return Err(());
        }
        if altcol != top_altcol {
            return self.indent_error();
        }
        Ok(())
    }

    const fn pending_indent(&mut self) -> Option<Kind> {
        if self.pendin == 0_i32 {
            return None;
        }
        if self.pendin < 0_i32 {
            self.pendin = self.pendin.strict_add(1);
            return Some(Kind::Dedent);
        }
        self.pendin = self.pendin.strict_sub(1);
        Some(Kind::Indent)
    }

    /// The next token on the logical line, or `None` to start over on the next line.
    fn logical_line_token(&mut self, blankline: bool, span: &mut Span) -> Result<Option<Kind>, ()> {
        loop {
            let (start, byte) = self.skip_blanks();
            match self.lex_at(start, byte, blankline, span)? {
                Lexed::Token(kind) => return Ok(Some(kind)),
                Lexed::NextLine => return Ok(None),
                Lexed::Again => {}
            }
        }
    }

    /// Skips spaces, tabs and form feeds; returns where the token starts and its first
    /// character.
    fn skip_blanks(&mut self) -> (usize, i32) {
        self.start = None;
        let mut byte = self.nextc();
        while byte == i32::from(b' ') || byte == i32::from(b'\t') || byte == 0x0c_i32 {
            byte = self.nextc();
        }
        let start = self.cur.saturating_sub(1);
        self.start = Some(start);
        self.starting_col_offset = self.col_offset.strict_sub(1);
        (start, byte)
    }

    fn lex_at(
        &mut self,
        start: usize,
        first: i32,
        blankline: bool,
        span: &mut Span,
    ) -> Result<Lexed, ()> {
        let mut byte = first;
        if byte == i32::from(b'#') {
            while byte != EOF && byte != i32::from(b'\n') && byte != i32::from(b'\r') {
                byte = self.nextc();
            }
        }
        if byte == EOF {
            return self.end_of_input().map(Lexed::Token);
        }
        if is_ident_start(byte) {
            return self.name_or_string(start, byte, span).map(Lexed::Token);
        }
        if byte == i32::from(b'\r') {
            byte = self.nextc();
        }
        if byte == i32::from(b'\n') {
            return Ok(self.newline(start, blankline, span));
        }
        if byte == i32::from(b'.') {
            return self.dot(start, span).map(Lexed::Token);
        }
        if is_digit(byte) {
            let kind = self.number(start, byte)?;
            *span = Some((start, self.cur));
            return Ok(Lexed::Token(kind));
        }
        if is_quote(byte) {
            return self.string(start, byte, span).map(Lexed::Token);
        }
        if byte == i32::from(b'\\') {
            self.continuation_line()?;
            return Ok(Lexed::Again);
        }
        self.operator(start, byte, span).map(Lexed::Token)
    }

    fn end_of_input(&self) -> Step {
        if !self.parens.is_empty() || self.done != Done::Eof {
            return Err(());
        }
        Ok(Kind::EndMarker)
    }

    fn name_or_string(&mut self, start: usize, first: i32, span: &mut Span) -> Step {
        let mut byte = first;
        let mut seen = 0_u8;
        loop {
            let bit = prefix_bit(byte);
            if bit == 0 || seen & prefix_conflicts(bit) != 0 {
                break;
            }
            seen |= bit;
            byte = self.nextc();
            if is_quote(byte) {
                return self.quoted(start, byte, seen & PREFIX_F != 0, span);
            }
        }
        let mut nonascii = false;
        while is_ident_char(byte) {
            nonascii |= byte >= 128_i32;
            byte = self.nextc();
        }
        self.backup(byte);
        if nonascii {
            self.verify_identifier(start)?;
        }
        *span = Some((start, self.cur));
        Ok(Kind::Name)
    }

    fn quoted(&mut self, start: usize, quote: i32, formatted: bool, span: &mut Span) -> Step {
        if formatted {
            self.fstring_start(start, quote, span)
        } else {
            self.string(start, quote, span)
        }
    }

    const fn newline(&mut self, start: usize, blankline: bool, span: &mut Span) -> Lexed {
        self.atbol = true;
        if blankline || !self.parens.is_empty() {
            return Lexed::NextLine;
        }
        *span = Some((start, self.cur.strict_sub(1)));
        Lexed::Token(Kind::Newline)
    }

    fn dot(&mut self, start: usize, span: &mut Span) -> Step {
        let byte = self.nextc();
        if is_digit(byte) {
            let kind = self.float_rest(byte, Stage::Fraction)?;
            *span = Some((start, self.cur));
            return Ok(kind);
        }
        if byte == i32::from(b'.') {
            let third = self.nextc();
            if third == i32::from(b'.') {
                *span = Some((start, self.cur));
                return Ok(Kind::Operator);
            }
            self.backup(third);
            self.backup(i32::from(b'.'));
        } else {
            self.backup(byte);
        }
        *span = Some((start, self.cur));
        Ok(Kind::Operator)
    }

    fn operator(&mut self, start: usize, byte: i32, span: &mut Span) -> Step {
        if self.format_spec_colon(byte) || self.two_char_operator(byte) {
            *span = Some((start, self.cur));
            return Ok(Kind::Operator);
        }
        match low_byte(byte) {
            b'(' | b'[' | b'{' => self.open_bracket(start, byte)?,
            b')' | b']' | b'}' => self.close_bracket(byte)?,
            _ => {}
        }
        if !is_printable(as_unsigned(byte)) {
            return self.error(format!("invalid non-printable character U+{byte:04X}"));
        }
        *span = Some((start, self.cur));
        Ok(Kind::Operator)
    }

    /// A `:` that starts an f-string replacement field's format spec.
    fn format_spec_colon(&mut self, byte: i32) -> bool {
        if byte != i32::from(b':') || !self.inside_fstring() || !self.mode.inside_expr() {
            return false;
        }
        if self.mode.curly_bracket_depth.strict_sub(1) != self.mode.curly_bracket_expr_start_depth {
            return false;
        }
        self.mode.kind = ModeKind::FString;
        self.mode.in_format_spec = true;
        true
    }

    /// Consumes the rest of a two- or three-character operator starting with `byte`.
    fn two_char_operator(&mut self, byte: i32) -> bool {
        let second = self.nextc();
        if !two_chars(byte, second) {
            self.backup(second);
            return false;
        }
        let third = self.nextc();
        if !three_chars(byte, second, third) {
            self.backup(third);
        }
        true
    }

    fn open_bracket(&mut self, start: usize, byte: i32) -> Result<(), ()> {
        if self.parens.len() >= MAXLEVEL {
            return self.error("too many nested parentheses");
        }
        let col = to_i64(start.strict_sub(self.line_start));
        self.parens.push((low_byte(byte), self.lineno, col));
        if self.inside_fstring() {
            self.mode.curly_bracket_depth = self.mode.curly_bracket_depth.strict_add(1);
        }
        Ok(())
    }

    fn close_bracket(&mut self, byte: i32) -> Result<(), ()> {
        if self.inside_fstring()
            && self.mode.curly_bracket_depth == 0_i32
            && byte == i32::from(b'}')
        {
            return self.error("f-string: single '}' is not allowed");
        }
        let Some((opening, open_line, _)) = self.parens.pop() else {
            return self.error(format!("unmatched '{}'", display_byte(byte)));
        };
        if !brackets_match(opening, low_byte(byte)) {
            return self.mismatched_bracket(opening, open_line, byte);
        }
        if self.inside_fstring() {
            return self.close_fstring_bracket(byte);
        }
        Ok(())
    }

    fn mismatched_bracket(&mut self, opening: u8, open_line: u32, byte: i32) -> Result<(), ()> {
        if self.inside_fstring()
            && opening == b'{'
            && self.mode.curly_bracket_depth.strict_sub(1)
                == self.mode.curly_bracket_expr_start_depth
        {
            return self.error(format!("f-string: unmatched '{}'", display_byte(byte)));
        }
        let msg = if open_line == self.lineno {
            format!(
                "closing parenthesis '{}' does not match opening parenthesis '{}'",
                display_byte(byte),
                char::from(opening)
            )
        } else {
            format!(
                "closing parenthesis '{}' does not match opening parenthesis '{}' on line {open_line}",
                display_byte(byte),
                char::from(opening)
            )
        };
        self.error(msg)
    }

    fn close_fstring_bracket(&mut self, byte: i32) -> Result<(), ()> {
        let depth = self.mode.curly_bracket_depth.strict_sub(1);
        self.mode.curly_bracket_depth = depth;
        if depth < 0_i32 {
            return self.error(format!("f-string: unmatched '{}'", display_byte(byte)));
        }
        if byte == i32::from(b'}') && depth == self.mode.curly_bracket_expr_start_depth {
            self.mode.curly_bracket_expr_start_depth =
                self.mode.curly_bracket_expr_start_depth.strict_sub(1);
            self.mode.kind = ModeKind::FString;
            self.mode.in_format_spec = false;
        }
        Ok(())
    }

    /// Enters a replacement field's expression: one more level, back to regular mode.
    fn open_expression(&mut self) -> Result<(), ()> {
        let depth = self.mode.curly_bracket_expr_start_depth.strict_add(1);
        self.mode.curly_bracket_expr_start_depth = depth;
        if depth >= MAX_EXPR_NESTING {
            return self.error("f-string: expressions nested too deeply");
        }
        self.mode.kind = ModeKind::Regular;
        Ok(())
    }

    fn fstring_mode(&mut self, span: &mut Span) -> Step {
        let start = self.cur;
        self.start = Some(start);
        self.first_lineno = self.lineno;
        self.starting_col_offset = self.col_offset;

        let start_char = self.nextc();
        if start_char == i32::from(b'{') {
            let peek = self.nextc();
            self.backup(peek);
            self.backup(start_char);
            if peek != i32::from(b'{') {
                self.open_expression()?;
                return self.normal_mode(span);
            }
        } else {
            self.backup(start_char);
        }

        if self.at_closing_quote() {
            *span = Some((start, self.cur));
            self.pop_mode();
            return Ok(Kind::FStringEnd);
        }
        self.multi_line_start = self.line_start;
        self.fstring_middle(start, span)
    }

    /// Consumes the f-string's closing quote if it comes next.
    fn at_closing_quote(&mut self) -> bool {
        let mode = self.mode;
        for _ in 0..mode.quote_size {
            let quote = self.nextc();
            if quote != mode.quote {
                self.backup(quote);
                return false;
            }
        }
        true
    }

    fn fstring_middle(&mut self, start: usize, span: &mut Span) -> Step {
        let mode = self.mode;
        let mut end_quote_size = 0;
        let mut unicode_escape = false;
        while end_quote_size != mode.quote_size {
            let byte = self.nextc();
            if self.done == Done::Error {
                return Err(());
            }
            let in_format_spec = self.mode.in_format_spec && self.mode.inside_expr();
            if byte == EOF || (mode.quote_size == 1 && byte == i32::from(b'\n')) {
                return self.fstring_line_end(start, byte, span);
            }
            if byte == mode.quote {
                end_quote_size = end_quote_size.strict_add(1);
                continue;
            }
            end_quote_size = 0;
            match u8::try_from(byte) {
                Ok(b'{') => return self.fstring_open_brace(start, in_format_spec, span),
                Ok(b'}') if unicode_escape => {
                    *span = Some((start, self.cur));
                    return Ok(Kind::FStringMiddle);
                }
                Ok(b'}') => return Ok(self.fstring_close_brace(start, in_format_spec, span)),
                Ok(b'\\') => unicode_escape |= self.fstring_escape(mode.raw)?,
                Ok(_) | Err(_) => {}
            }
        }
        for _ in 0..mode.quote_size {
            self.backup(mode.quote);
        }
        *span = Some((start, self.cur));
        Ok(Kind::FStringMiddle)
    }

    /// The f-string's line or input ended inside it.
    fn fstring_line_end(&mut self, start: usize, byte: i32, span: &mut Span) -> Step {
        let current = self.mode;
        let in_format_spec = current.in_format_spec && current.inside_expr();
        if in_format_spec && byte == i32::from(b'\n') {
            if current.quote_size == 1 {
                return self.error(
                    "f-string: newlines are not allowed in format specifiers for single quoted f-strings",
                );
            }
            self.backup(byte);
            self.mode.kind = ModeKind::Regular;
            self.mode.in_format_spec = false;
            *span = Some((start, self.cur));
            return Ok(Kind::FStringMiddle);
        }
        self.cur = current.start.strict_add(1);
        self.line_start = current.multi_line_start;
        let detected = self.lineno;
        self.lineno = current.line_start;
        if current.quote_size == 3 {
            let raised = self.error(format!(
                "unterminated triple-quoted f-string literal (detected at line {detected})"
            ));
            if byte != i32::from(b'\n') {
                self.done = Done::Eofs;
            }
            return raised;
        }
        self.error(format!(
            "unterminated f-string literal (detected at line {detected})"
        ))
    }

    fn fstring_open_brace(&mut self, start: usize, in_format_spec: bool, span: &mut Span) -> Step {
        let peek = self.nextc();
        if peek != i32::from(b'{') || in_format_spec {
            self.backup(peek);
            self.backup(i32::from(b'{'));
            self.open_expression()?;
            self.mode.in_format_spec = false;
            *span = Some((start, self.cur));
        } else {
            *span = Some((start, self.cur.strict_sub(1)));
        }
        Ok(Kind::FStringMiddle)
    }

    fn fstring_close_brace(&mut self, start: usize, in_format_spec: bool, span: &mut Span) -> Kind {
        let peek = self.nextc();
        let cursor = self.mode.curly_bracket_depth;
        if peek == i32::from(b'}') && !in_format_spec && cursor == 0_i32 {
            *span = Some((start, self.cur.strict_sub(1)));
        } else {
            self.backup(peek);
            self.backup(i32::from(b'}'));
            self.mode.kind = ModeKind::Regular;
            self.mode.in_format_spec = false;
            *span = Some((start, self.cur));
        }
        Kind::FStringMiddle
    }

    /// After a backslash in an f-string: whether it starts a `\N{...}` escape.
    fn fstring_escape(&mut self, raw: bool) -> Result<bool, ()> {
        let mut peek = self.nextc();
        if peek == i32::from(b'\r') {
            peek = self.nextc();
        }
        if peek == i32::from(b'{') || peek == i32::from(b'}') {
            self.escaped_brace(raw, peek)?;
            self.backup(peek);
            return Ok(false);
        }
        if raw || peek != i32::from(b'N') {
            return Ok(false);
        }
        let next = self.nextc();
        if next == i32::from(b'{') {
            return Ok(true);
        }
        self.backup(next);
        Ok(false)
    }

    /// `\{` or `\}` in a non-raw f-string is an invalid escape sequence.
    fn escaped_brace(&mut self, raw: bool, brace: i32) -> Result<(), ()> {
        if raw {
            return Ok(());
        }
        let msg = format!("invalid escape sequence '\\{}'", display_byte(brace));
        if self.warn(msg.clone()) {
            return self.error(msg);
        }
        Ok(())
    }

    /// Lexes the next token and records it with the state `CPython` reports errors from.
    fn next_token(&mut self, index: usize) -> Token {
        self.token_index = index;
        let (step, span, first_lineno) = self.next_step();
        let kind = step.unwrap_or(Kind::Error);
        let lineno = if matches!(kind, Kind::String | Kind::FStringMiddle) {
            first_lineno
        } else {
            self.lineno
        };
        let (start, end, col, end_col) = match span {
            Some((begin, finish)) => (begin, finish, self.starting_col_offset, self.col_offset),
            None => (self.cur, self.cur, -1, -1),
        };
        Token {
            kind,
            start,
            end,
            lineno,
            col_offset: col,
            end_lineno: self.lineno,
            end_col_offset: end_col,
            cur_col: to_i64(self.cur.saturating_sub(self.line_start)),
            cur_at_buf: self.cur == self.buf_start,
            level: self.parens.len(),
        }
    }

    fn failure(&mut self, index: usize) -> Failure {
        Failure {
            index,
            done: self.done,
            raised: self.raised.take(),
            open_paren: self.parens.last().copied(),
            fstring_depth: self.enclosing.len(),
            lineno: self.lineno,
            cur_from_buf: to_i64(self.cur).strict_sub(to_i64(self.buf_start)),
        }
    }

    fn finish(
        self,
        tokens: Vec<Token>,
        source_len: usize,
        failure: Option<Failure>,
    ) -> TokenStream {
        TokenStream {
            warnings: self.warnings,
            source_len,
            buf: self.buf,
            tokens,
            failure,
        }
    }
}

/// Tokenize `source` the way `CPython`'s parser would see it, stopping at the first error.
#[must_use]
pub fn tokenize(source: &str, policy: Policy) -> TokenStream {
    let buf = translate_newlines(source);
    let ends_open = !source.is_empty() && !source.ends_with('\n') && !source.ends_with('\r');
    let source_len = buf.len().strict_sub(usize::from(ends_open));
    let mut lexer = Lexer::new(buf, policy);
    let mut tokens = Vec::new();
    loop {
        let token = lexer.next_token(tokens.len());
        let index = tokens.len();
        tokens.push(token);
        if token.kind == Kind::EndMarker {
            return lexer.finish(tokens, source_len, None);
        }
        if token.kind == Kind::Error {
            let failure = lexer.failure(index);
            return lexer.finish(tokens, source_len, Some(failure));
        }
    }
}
