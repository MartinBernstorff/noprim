//! Locating errors the way CPython 3.13 does: columns are re-derived from byte offsets
//! against the source line, and tokenizer failures map to the messages `pegen` gives.

use super::peg;
use super::tokenizer::{char_count, Done, Failure, Tokens};
use super::warnings::{Policy, SyntaxWarning};
use super::SyntaxFailure;

pub(super) struct Ctx<'a> {
    pub toks: &'a Tokens,
    pub policy: &'a Policy,
}

impl Ctx<'_> {
    /// Line `lineno` of the input, newline included, as CPython re-reads it for errors
    /// from the file; `None` past its last line.
    fn file_line(&self, lineno: u32) -> Option<&[u8]> {
        line_of(&self.toks.buf[..self.toks.source_len], lineno)
    }

    /// `_PyPegen_byte_offset_to_character_offset` against line `lineno`.
    pub fn char_offset(&self, lineno: u32, byte_offset: i64) -> i64 {
        offset_in(self.file_line(lineno).unwrap_or(&[]), byte_offset)
    }

    /// As `char_offset`, but where the file has no line `lineno` CPython measures
    /// against the line the tokenizer is on, which is line `current` of its buffer.
    pub fn char_offset_or_current(&self, lineno: u32, current: u32, byte_offset: i64) -> i64 {
        match self.file_line(lineno) {
            Some(line) => offset_in(line, byte_offset),
            None => offset_in(line_of(&self.toks.buf, current).unwrap_or(&[]), byte_offset),
        }
    }

    pub fn failure(&self, line: u32, column: i64, msg: impl Into<String>) -> SyntaxFailure {
        SyntaxFailure {
            line,
            column: column.max(0) as u32,
            msg: msg.into(),
        }
    }

    /// `RAISE_SYNTAX_ERROR_KNOWN_LOCATION` on token `index`.
    pub fn at_token(&self, index: usize, msg: impl Into<String>) -> SyntaxFailure {
        let tokens = &self.toks.tokens;
        let token = &tokens[index.min(tokens.len() - 1)];
        let column = self.char_offset(token.lineno, token.col_offset + 1);
        self.failure(token.lineno, column, msg)
    }

    /// `_PyPegen_raise_error` with `use_mark == 0`: the last token fetched, falling back
    /// on the tokenizer's position for tokens that carry none.
    pub fn at_last_token(&self, index: usize, msg: impl Into<String>) -> SyntaxFailure {
        let tokens = &self.toks.tokens;
        let token = &tokens[index.min(tokens.len() - 1)];
        let byte = if token.col_offset == -1 {
            if token.cur_at_buf {
                0
            } else {
                token.cur_col
            }
        } else {
            token.col_offset + 1
        };
        let column = self.char_offset(token.lineno, byte);
        self.failure(token.lineno, column, msg)
    }

    pub fn never_closed(&self, (paren, lineno, col): (u8, u32, i64)) -> SyntaxFailure {
        let column = self.char_offset(lineno, col + 1);
        self.failure(
            lineno,
            column,
            format!("'{}' was never closed", char::from(paren)),
        )
    }

    /// The error CPython raises when the parser itself pulls the failing token.
    pub fn reached(&self, failure: &Failure) -> SyntaxFailure {
        if let Some(raised) = &failure.raised {
            return self.failure(raised.lineno, raised.offset, raised.msg.clone());
        }
        let lineno = failure.lineno;
        match failure.done {
            Done::TabSpace => self.failure(
                lineno,
                self.char_offset(lineno, 1),
                "inconsistent use of tabs and spaces in indentation",
            ),
            Done::TooDeep => self.failure(
                lineno,
                self.char_offset(lineno, 1),
                "too many levels of indentation",
            ),
            Done::LineCont => self.failure(
                lineno,
                self.char_offset(lineno, failure.cur_from_buf),
                "unexpected character after line continuation character",
            ),
            Done::Dedent => self.at_last_token(
                failure.index,
                "unindent does not match any outer indentation level",
            ),
            Done::Eof => match failure.open_paren {
                Some(paren) => self.never_closed(paren),
                None => self.at_last_token(failure.index, "unexpected EOF while parsing"),
            },
            _ => self.failure(lineno, self.char_offset(lineno, 1), "unknown parsing error"),
        }
    }
}

fn line_of(buf: &[u8], lineno: u32) -> Option<&[u8]> {
    if lineno == 0 {
        return None;
    }
    let mut start = 0;
    for _ in 1..lineno {
        start += buf[start..].iter().position(|&b| b == b'\n')? + 1;
    }
    if start >= buf.len() {
        return None;
    }
    let end = buf[start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(buf.len(), |i| start + i + 1);
    Some(&buf[start..end])
}

fn offset_in(line: &[u8], byte_offset: i64) -> i64 {
    let len = line.len() as i64;
    let col = byte_offset.min(len + 1);
    if col < 0 {
        return col;
    }
    if col > len {
        return char_count(line) + 1;
    }
    char_count(&line[..col as usize])
}

/// CPython's verdict on the tokenized source: `None` when `ast.parse` accepts it.
pub(super) fn diagnose(
    toks: &Tokens,
    policy: &Policy,
) -> (Option<SyntaxFailure>, Vec<SyntaxWarning>) {
    let ctx = Ctx { toks, policy };
    let (verdict, warnings) = peg::run(&ctx);
    (verdict.err().map(|raised| raised.failure), warnings)
}
