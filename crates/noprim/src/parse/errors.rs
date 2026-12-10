use super::SyntaxFailure;
use super::peg;
use super::tokenizer::{Done, Failure, Token, TokenStream, char_count};
use super::warnings::{Policy, SyntaxWarning};

#[derive(Debug)]
pub struct Ctx<'tokens> {
    pub toks: &'tokens TokenStream,
    pub policy: &'tokens Policy,
}

impl<'tokens> Ctx<'tokens> {
    fn file_line(&self, lineno: u32) -> Option<&'tokens [u8]> {
        line_of(self.toks.buf.get(..self.toks.source_len)?, lineno)
    }

    #[must_use]
    pub fn char_offset(&self, lineno: u32, byte_offset: i64) -> i64 {
        offset_in(self.file_line(lineno).unwrap_or_default(), byte_offset)
    }

    #[must_use]
    pub fn char_offset_or_current(&self, lineno: u32, current: u32, byte_offset: i64) -> i64 {
        let line = self
            .file_line(lineno)
            .or_else(|| line_of(&self.toks.buf, current));
        offset_in(line.unwrap_or_default(), byte_offset)
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "the tokenizer always ends the stream with an ENDMARKER or error token, so it is never empty"
    )]
    fn clamped_token(&self, index: usize) -> &'tokens Token {
        let tokens = &self.toks.tokens;
        &tokens[index.min(tokens.len().saturating_sub(1))]
    }

    #[must_use]
    pub fn at_token<M>(&self, index: usize, msg: M) -> SyntaxFailure
    where
        M: Into<String>,
    {
        let token = self.clamped_token(index);
        let column = self.char_offset(token.lineno, token.col_offset.strict_add(1));
        SyntaxFailure::new(token.lineno, column, msg)
    }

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

    #[must_use]
    pub fn never_closed(&self, (paren, lineno, col): (u8, u32, i64)) -> SyntaxFailure {
        let column = self.char_offset(lineno, col.strict_add(1));
        SyntaxFailure::new(
            lineno,
            column,
            format!("'{}' was never closed", char::from(paren)),
        )
    }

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

fn line_of(buf: &[u8], lineno: u32) -> Option<&[u8]> {
    let index = usize::try_from(lineno.checked_sub(1)?).ok()?;
    buf.split_inclusive(|&byte| byte == b'\n').nth(index)
}

fn offset_in(line: &[u8], byte_offset: i64) -> i64 {
    let Ok(end) = usize::try_from(byte_offset) else {
        return byte_offset;
    };
    line.get(..end)
        .map_or_else(|| char_count(line).strict_add(1), char_count)
}

#[must_use]
pub fn diagnose(
    toks: &TokenStream,
    policy: &Policy,
) -> (Option<SyntaxFailure>, Vec<SyntaxWarning>) {
    let ctx = Ctx { toks, policy };
    let (verdict, warnings) = peg::run(&ctx);
    (verdict.err().map(|raised| raised.failure), warnings)
}
