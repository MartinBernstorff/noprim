//! Locating errors the way `CPython` 3.13 does: columns are re-derived from byte offsets
//! against the source line, and tokenizer failures map to the messages `pegen` gives.

use super::SyntaxFailure;
use super::peg;
use super::tokenizer::{Done, Failure, Token, TokenStream, char_count};
use super::warnings::{Policy, SyntaxWarning};

/// What error locating needs: the tokenized source and the warning filters.
#[derive(Debug)]
pub struct Ctx<'tokens> {
    /// The tokenizer's output, including the buffer it read.
    pub toks: &'tokens TokenStream,
    /// The warning filters in force.
    pub policy: &'tokens Policy,
}

impl<'tokens> Ctx<'tokens> {
    /// Line `lineno` of the input, newline included, as `CPython` re-reads it for errors
    /// from the file; `None` past its last line.
    fn file_line(&self, lineno: u32) -> Option<&'tokens [u8]> {
        line_of(self.toks.buf.get(..self.toks.source_len)?, lineno)
    }

    /// `_PyPegen_byte_offset_to_character_offset` against line `lineno`.
    #[must_use]
    pub fn char_offset(&self, lineno: u32, byte_offset: i64) -> i64 {
        offset_in(self.file_line(lineno).unwrap_or_default(), byte_offset)
    }

    /// As `char_offset`, but where the file has no line `lineno` `CPython` measures
    /// against the line the tokenizer is on, which is line `current` of its buffer.
    #[must_use]
    pub fn char_offset_or_current(&self, lineno: u32, current: u32, byte_offset: i64) -> i64 {
        let line = self
            .file_line(lineno)
            .or_else(|| line_of(&self.toks.buf, current));
        offset_in(line.unwrap_or_default(), byte_offset)
    }

    /// Token `index`, or the last token when `index` is past the end, as `pegen`'s
    /// `p->tokens[p->fill-1]` clamps.
    #[expect(
        clippy::indexing_slicing,
        reason = "the tokenizer always ends the stream with an ENDMARKER or error token, so it is never empty"
    )]
    fn clamped_token(&self, index: usize) -> &'tokens Token {
        let tokens = &self.toks.tokens;
        &tokens[index.min(tokens.len().saturating_sub(1))]
    }

    /// `RAISE_SYNTAX_ERROR_KNOWN_LOCATION` on token `index`.
    #[must_use]
    pub fn at_token<M>(&self, index: usize, msg: M) -> SyntaxFailure
    where
        M: Into<String>,
    {
        let token = self.clamped_token(index);
        let column = self.char_offset(token.lineno, token.col_offset.strict_add(1));
        SyntaxFailure::new(token.lineno, column, msg)
    }

    /// `_PyPegen_raise_error` with `use_mark == 0`: the last token fetched, falling back
    /// on the tokenizer's position for tokens that carry none.
    #[must_use]
    pub fn at_last_token<M>(&self, index: usize, msg: M) -> SyntaxFailure
    where
        M: Into<String>,
    {
        let token = self.clamped_token(index);
        let byte = if token.col_offset == -1 {
            if token.cur_at_buf { 0 } else { token.cur_col }
        } else {
            token.col_offset.strict_add(1)
        };
        let column = self.char_offset(token.lineno, byte);
        SyntaxFailure::new(token.lineno, column, msg)
    }

    /// The "'(' was never closed" error for the bracket `paren` opened at `lineno`, `col`.
    #[must_use]
    pub fn never_closed(&self, (paren, lineno, col): (u8, u32, i64)) -> SyntaxFailure {
        let column = self.char_offset(lineno, col.strict_add(1));
        SyntaxFailure::new(
            lineno,
            column,
            format!("'{}' was never closed", char::from(paren)),
        )
    }

    /// The error `CPython` raises when the parser itself pulls the failing token.
    #[must_use]
    pub fn reached(&self, failure: &Failure) -> SyntaxFailure {
        if let Some(raised) = &failure.raised {
            return SyntaxFailure::new(raised.lineno, raised.offset, raised.msg.clone());
        }
        let lineno = failure.lineno;
        match failure.done {
            Done::TabSpace => SyntaxFailure::new(
                lineno,
                self.char_offset(lineno, 1),
                "inconsistent use of tabs and spaces in indentation",
            ),
            Done::TooDeep => SyntaxFailure::new(
                lineno,
                self.char_offset(lineno, 1),
                "too many levels of indentation",
            ),
            Done::LineCont => SyntaxFailure::new(
                lineno,
                self.char_offset(lineno, failure.cur_from_buf),
                "unexpected character after line continuation character",
            ),
            Done::Dedent => self.at_last_token(
                failure.index,
                "unindent does not match any outer indentation level",
            ),
            Done::Eof => failure.open_paren.map_or_else(
                || self.at_last_token(failure.index, "unexpected EOF while parsing"),
                |paren| self.never_closed(paren),
            ),
            Done::Running | Done::Error | Done::Eofs | Done::Eols => {
                SyntaxFailure::new(lineno, self.char_offset(lineno, 1), "unknown parsing error")
            }
        }
    }
}

/// Line `lineno` (1-based) of `buf`, newline included; `None` past its last line.
fn line_of(buf: &[u8], lineno: u32) -> Option<&[u8]> {
    let index = usize::try_from(lineno.checked_sub(1)?).ok()?;
    buf.split_inclusive(|&byte| byte == b'\n').nth(index)
}

/// The character offset of `byte_offset` in `line`: negative offsets pass through,
/// and offsets past the end count one past the line's last character.
fn offset_in(line: &[u8], byte_offset: i64) -> i64 {
    let Ok(end) = usize::try_from(byte_offset) else {
        return byte_offset;
    };
    line.get(..end)
        .map_or_else(|| char_count(line).strict_add(1), char_count)
}

/// `CPython`'s verdict on the tokenized source: `None` when `ast.parse` accepts it.
#[must_use]
pub fn diagnose(
    toks: &TokenStream,
    policy: &Policy,
) -> (Option<SyntaxFailure>, Vec<SyntaxWarning>) {
    let ctx = Ctx { toks, policy };
    let (verdict, warnings) = peg::run(&ctx);
    (verdict.err().map(|raised| raised.failure), warnings)
}
