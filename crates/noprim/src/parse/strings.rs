//! String literal handling from `Parser/string_parser.c` and the string helpers of
//! `Parser/action_helpers.c`: only the parts that can raise.

use super::actions::{arg, count, kind_of, pos_of, seq};
use super::peg::{Parser, Pos, Terminal, Value};
use super::warnings::{Action, SyntaxWarning};

/// The C identifier a `Constant` node carries as its first argument, or empty.
fn tag(value: &Value) -> String {
    if let Value::Ident(name) = arg(value, 0) {
        name.to_owned()
    } else {
        String::new()
    }
}

/// `UnicodeDecodeError.__str__` for the `unicodeescape` codec.
fn unicode_error(body: &[u8], start: usize, end: usize, reason: &str) -> String {
    if end == start.strict_add(1)
        && let Some(byte) = body.get(start)
    {
        format!(
            "(unicode error) 'unicodeescape' codec can't decode byte 0x{byte:02x} in position {start}: {reason}"
        )
    } else {
        format!(
            "(unicode error) 'unicodeescape' codec can't decode bytes in position {start}-{}: {reason}",
            end.strict_sub(1)
        )
    }
}

/// A decoded literal: the buffer `CPython` decoded and the offset in it of the first
/// invalid escape (the character after the backslash, or an octal escape's digits).
#[derive(Debug)]
pub struct Decoded {
    buf: Vec<u8>,
    first_invalid: Option<usize>,
}

const VALID_ESCAPES: &[u8] = b"\n\\'\"bfnrtva";

/// `decode_unicode_with_escapes`: Err is the error message when decoding fails.
///
/// # Errors
///
/// The `SyntaxError` message `CPython` gives for the first escape it cannot decode.
pub fn decode_unicode(source: &[u8]) -> Result<Decoded, String> {
    // Non-ASCII characters become `\UXXXXXXXX` first, and positions in the error
    // refer to that rewritten buffer.
    let buf = escape_non_ascii(source);
    let first_invalid = scan_unicode_escapes(&buf)?;
    Ok(Decoded { buf, first_invalid })
}

/// `decode_unicode_with_escapes`'s first pass: every non-ASCII character as a
/// `\UXXXXXXXX` escape, and a backslash before one (or at the end) as `\`.
fn escape_non_ascii(source: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(source.len().saturating_mul(2));
    let mut rest = source;
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'\\' {
            buf.push(b'\\');
            rest = tail;
            match rest.first() {
                None => {
                    buf.extend_from_slice(b"u005c");
                    break;
                }
                Some(next) if next & 0x80 != 0 => buf.extend_from_slice(b"u005c"),
                Some(_) => {}
            }
        }
        // The byte after a backslash is copied as it is, even another backslash.
        let Some((&byte, after)) = rest.split_first() else {
            break;
        };
        if byte & 0x80 == 0 {
            buf.push(byte);
            rest = after;
            continue;
        }
        let run = rest
            .iter()
            .position(|next| next & 0x80 == 0)
            .unwrap_or(rest.len());
        let (non_ascii, remainder) = rest.split_at_checked(run).unwrap_or((rest, &[]));
        for character in String::from_utf8_lossy(non_ascii).chars() {
            buf.extend_from_slice(format!("\\U{:08x}", u32::from(character)).as_bytes());
        }
        rest = remainder;
    }
    buf
}

/// The offset of the next backslash at or after `from` in `bytes`.
fn next_backslash(bytes: &[u8], from: usize) -> Option<usize> {
    let offset = bytes.get(from..)?.iter().position(|&byte| byte == b'\\')?;
    Some(from.strict_add(offset))
}

/// `decode_unicode_with_escapes`'s second pass over the rewritten buffer: the offset
/// of the first invalid escape, or the message of the first undecodable one.
fn scan_unicode_escapes(buf: &[u8]) -> Result<Option<usize>, String> {
    let mut first_invalid = None;
    let mut cursor = 0;
    while let Some(start) = next_backslash(buf, cursor) {
        let after = start.strict_add(1);
        let Some(&kind) = buf.get(after) else {
            return Err(unicode_error(buf, start, buf.len(), "\\ at end of string"));
        };
        cursor = after.strict_add(1);
        let (digits, message) = match kind {
            b'0'..=b'7' => {
                let (value, end) = octal_escape(buf, kind, cursor);
                if value > 0o377 {
                    first_invalid = first_invalid.or_else(|| Some(end.strict_sub(3)));
                }
                cursor = end;
                continue;
            }
            b'x' => (2, "truncated \\xXX escape"),
            b'u' => (4, "truncated \\uXXXX escape"),
            b'U' => (8, "truncated \\UXXXXXXXX escape"),
            b'N' => {
                cursor = named_escape_end(buf, start, cursor)?;
                continue;
            }
            _ if VALID_ESCAPES.contains(&kind) => continue,
            _ => {
                first_invalid = first_invalid.or(Some(after));
                continue;
            }
        };
        cursor = hex_escape_end(buf, start, cursor, digits, message)?;
    }
    Ok(first_invalid)
}

/// An octal escape whose first digit `first` was read and whose further digits start
/// at `after`: its value, and the offset past its last digit.
fn octal_escape(bytes: &[u8], first: u8, after: usize) -> (u32, usize) {
    let following = bytes
        .get(after..)
        .unwrap_or_default()
        .iter()
        .take(2)
        .take_while(|byte| (b'0'..=b'7').contains(*byte));
    let mut value = u32::from(first.strict_sub(b'0'));
    let mut end = after;
    for &digit in following {
        value = value
            .strict_mul(8)
            .strict_add(u32::from(digit.strict_sub(b'0')));
        end = end.strict_add(1);
    }
    (value, end)
}

/// A `\N{name}` escape starting at `start` whose `N` ends before `after`: the offset
/// past it, or the error for a malformed escape or an unknown name.
fn named_escape_end(buf: &[u8], start: usize, after: usize) -> Result<usize, String> {
    const MALFORMED: &str = "malformed \\N character escape";
    let Some(&brace) = buf.get(after) else {
        return Err(unicode_error(buf, start, buf.len(), MALFORMED));
    };
    if brace != b'{' {
        return Err(unicode_error(buf, start, after, MALFORMED));
    }
    let name_start = after.strict_add(1);
    let rest = buf.get(name_start..).unwrap_or_default();
    let Some(name_len) = rest.iter().position(|&byte| byte == b'}') else {
        return Err(unicode_error(buf, start, buf.len(), MALFORMED));
    };
    let close = name_start.strict_add(name_len);
    if name_len == 0 {
        return Err(unicode_error(buf, start, close, MALFORMED));
    }
    let past = close.strict_add(1);
    let name = String::from_utf8_lossy(rest.get(..name_len).unwrap_or_default());
    if unicode_names2::character(&name).is_some() {
        Ok(past)
    } else {
        Err(unicode_error(
            buf,
            start,
            past,
            "unknown Unicode character name",
        ))
    }
}

/// A `\x`, `\u` or `\U` escape starting at `start` whose `digits` hex digits start at
/// `after`: the offset past them, or `message` when they are not all there.
fn hex_escape_end(
    buf: &[u8],
    start: usize,
    after: usize,
    digits: usize,
    message: &str,
) -> Result<usize, String> {
    let mut code: u32 = 0;
    let mut end = after;
    for _ in 0..digits {
        let Some(&byte) = buf.get(end) else {
            return Err(unicode_error(buf, start, buf.len(), message));
        };
        let Some(digit) = char::from(byte).to_digit(16) else {
            return Err(unicode_error(buf, start, end, message));
        };
        code = code.wrapping_mul(16).wrapping_add(digit);
        end = end.strict_add(1);
    }
    if code > 0x0010_FFFF {
        return Err(unicode_error(buf, start, end, "illegal Unicode character"));
    }
    Ok(end)
}

/// `_PyBytes_DecodeEscape2`: Err is the error message when decoding fails.
fn decode_bytes(source: &[u8]) -> Result<Decoded, String> {
    let is_hex = |offset: usize| source.get(offset).is_some_and(u8::is_ascii_hexdigit);
    let mut first_invalid = None;
    let mut cursor = 0;
    while let Some(backslash) = next_backslash(source, cursor) {
        let after = backslash.strict_add(1);
        let Some(&kind) = source.get(after) else {
            return Err("(value error) Trailing \\ in string".into());
        };
        cursor = after.strict_add(1);
        match kind {
            b'x' => {
                if !(is_hex(cursor) && is_hex(cursor.strict_add(1))) {
                    return Err(format!(
                        "(value error) invalid \\x escape at position {backslash}"
                    ));
                }
                cursor = cursor.strict_add(2);
            }
            b'0'..=b'7' => {
                let (value, end) = octal_escape(source, kind, cursor);
                if value > 0o377 {
                    first_invalid = first_invalid.or_else(|| Some(end.strict_sub(3)));
                }
                cursor = end;
            }
            _ if VALID_ESCAPES.contains(&kind) => {}
            _ => first_invalid = first_invalid.or(Some(after)),
        }
    }
    Ok(Decoded {
        buf: source.to_vec(),
        first_invalid,
    })
}

/// The body of a string token, without prefix and quotes, plus (bytes, raw) flags.
fn body(text: &[u8]) -> (&[u8], bool, bool) {
    let prefix_len = text
        .iter()
        .position(|byte| !byte.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (prefix, quoted) = text.split_at_checked(prefix_len).unwrap_or((text, &[]));
    let bytes = prefix.iter().any(|byte| matches!(byte, b'b' | b'B'));
    let raw = prefix.iter().any(|byte| matches!(byte, b'r' | b'R'));
    let triple = quoted.len() >= 6
        && matches!(quoted, [first, second, third, ..] if first == second && second == third);
    let quote_len = if triple { 3 } else { 1 };
    let inner = quoted
        .get(quote_len..quoted.len().saturating_sub(quote_len))
        .unwrap_or_default();
    (inner, bytes, raw)
}

/// The position of the escape at `at` in a literal whose token starts at `token_line`,
/// `token_col`: lines and columns advance over the literal's bytes before it.
fn escape_position(before: &[u8], token_line: u32, token_col: i64) -> (u32, i64) {
    let mut lineno = token_line;
    let mut col = token_col;
    for &byte in before {
        if byte == b'\n' {
            lineno = lineno.strict_add(1);
            col = 0;
        } else {
            col = col.strict_add(1);
        }
    }
    (lineno, col)
}

/// The message `warn_invalid_escape_sequence` gives for the escape starting with
/// `escaped`, whose octal digits (if any) start `tail`.
fn invalid_escape_message(escaped: u8, tail: &[u8]) -> String {
    if (b'4'..=b'7').contains(&escaped) {
        let digits = String::from_utf8_lossy(tail.get(..3).unwrap_or(tail)).into_owned();
        format!("invalid octal escape sequence '\\{digits}'")
    } else {
        format!("invalid escape sequence '\\{}'", char::from(escaped))
    }
}

/// The string helpers of `Parser/action_helpers.c`, run against the parser.
pub trait StringHelpers {
    /// `warn_invalid_escape_sequence`: warn about `decoded`'s first invalid escape, as
    /// raised against token `index`. False when the filters make it an error, which
    /// is then raised.
    fn warn_invalid_escape(&mut self, decoded: &Decoded, index: usize) -> bool;

    /// How many of token `index`'s leading quote characters match its first one: the
    /// columns its opening quotes take, when it starts with a quote.
    fn quote_len(&self, index: usize) -> i64;

    /// Whether a literal decoded cleanly: on a decoding error raise it, and warn about
    /// (or, when the filters say so, raise) its first invalid escape against token
    /// `reported`.
    fn accept_decoded(&mut self, decoded: Result<Decoded, String>, reported: usize) -> bool;

    /// `_PyPegen_constant_from_string`.
    fn constant_from_string(&mut self, token: &Value) -> Value;

    /// `_PyPegen_concatenate_strings`.
    fn concatenate(&mut self, strings: &Value, pos: Option<Pos>) -> Value;

    /// `_PyPegen_joined_str`, which decodes the literal parts of an f-string.
    fn joined_str(&mut self, start: &Value, parts: &Value, end: &Value) -> Value;

    /// `_PyPegen_decoded_constant_from_token`, for the literal parts of format specs.
    ///
    /// `CPython` lets the `UnicodeDecodeError` itself escape here; a `SyntaxError` is the
    /// closest this port can say.
    fn decoded_constant(&mut self, token: &Value) -> Value;

    /// `_PyPegen_formatted_value`: conversion characters must be one of s, r, a.
    fn formatted_value(&mut self, values: &[Value], pos: Option<Pos>) -> Value;
}

#[expect(
    clippy::min_ident_chars,
    reason = "min_ident_chars counts the anonymous lifetime `'_` that elided_lifetimes_in_paths requires; naming it instead trips single_use_lifetimes"
)]
impl StringHelpers for Parser<'_> {
    fn warn_invalid_escape(&mut self, decoded: &Decoded, index: usize) -> bool {
        if self.call_invalid_rules {
            return true;
        }
        let Some(at) = decoded.first_invalid else {
            return true;
        };
        let buf = &decoded.buf;
        let tail = buf.get(at..).unwrap_or_default();
        let Some(&escaped) = tail.first() else {
            return true;
        };
        if matches!(
            self.terminal(index),
            Terminal::FstringMiddle | Terminal::FstringEnd
        ) && matches!(escaped, b'{' | b'}')
        {
            // The tokenizer has already warned about these.
            return true;
        }
        let msg = invalid_escape_message(escaped, tail);
        let token = self.token(index);
        let token_line = token.lineno;
        let (lineno, mut col) = escape_position(
            buf.get(..at).unwrap_or_default(),
            token_line,
            token.col_offset,
        );
        if lineno == token_line {
            col = col.strict_add(self.quote_len(index));
        }
        match self.ctx.policy.action(&msg, lineno) {
            Action::Ignore => true,
            Action::Error => {
                self.known_err_token = Some(index);
                self.raise_at(i64::from(lineno), col, msg);
                false
            }
            action @ (Action::Default | Action::Always | Action::Module | Action::Once) => {
                self.warnings.push(SyntaxWarning {
                    lineno,
                    msg,
                    action,
                });
                true
            }
        }
    }

    fn quote_len(&self, index: usize) -> i64 {
        let text = self.text(index);
        let Some(&quote) = text.first().filter(|first| matches!(first, b'\'' | b'"')) else {
            return 0;
        };
        count(
            text.iter()
                .take_while(|&&byte| matches!(byte, b'\'' | b'"'))
                .filter(|&&byte| byte == quote)
                .count(),
        )
    }

    fn accept_decoded(&mut self, decoded: Result<Decoded, String>, reported: usize) -> bool {
        match decoded {
            Ok(decoded_literal) => self.warn_invalid_escape(&decoded_literal, reported),
            Err(msg) => {
                self.raise_error(false, msg);
                false
            }
        }
    }

    fn constant_from_string(&mut self, token: &Value) -> Value {
        let Value::Tok(index) = *token else {
            return Value::Null;
        };
        let text = self.text(index).to_vec();
        let (literal, bytes, raw_prefix) = body(&text);
        let raw = raw_prefix || !literal.contains(&b'\\');
        let pos = self.tok_pos(index);
        if bytes {
            if literal.iter().any(|&byte| byte >= 0x80) {
                self.raise_at(
                    pos.lineno,
                    pos.col.strict_add(1),
                    "bytes can only contain ASCII literal characters".into(),
                );
                return Value::Null;
            }
            if !raw && !self.accept_decoded(decode_bytes(literal), index) {
                return Value::Null;
            }
            return Value::node("Constant", vec![Value::Ident("bytes")], Some(pos));
        }
        if !raw && !self.accept_decoded(decode_unicode(literal), index) {
            return Value::Null;
        }
        Value::node("Constant", vec![Value::Ident("str")], Some(pos))
    }

    fn concatenate(&mut self, strings: &Value, pos: Option<Pos>) -> Value {
        let items = seq(strings);
        let (mut bytes, mut unicode, mut fstring) = (false, false, false);
        for item in &items {
            if kind_of(item) != "Constant" {
                fstring = true;
            } else if tag(item) == "bytes" {
                bytes = true;
            } else {
                unicode = true;
            }
        }
        if bytes && (unicode || fstring) {
            self.raise_error(false, "cannot mix bytes and nonbytes literals".into());
            return Value::Null;
        }
        if bytes {
            return Value::node("Constant", vec![Value::Ident("bytes")], pos);
        }
        if !fstring && let [only] = items.as_slice() {
            return only.clone();
        }
        if fstring {
            return Value::node("JoinedStr", vec![Value::Seq(items.into())], pos);
        }
        Value::node("Constant", vec![Value::Ident("str")], pos)
    }

    fn joined_str(&mut self, start: &Value, parts: &Value, end: &Value) -> Value {
        let raw = if let Value::Tok(start_index) = *start {
            self.text(start_index)
                .iter()
                .any(|byte| matches!(byte, b'r' | b'R'))
        } else {
            false
        };
        for part in seq(parts) {
            if kind_of(&part) != "Constant" || tag(&part) != "fstring_part" {
                continue;
            }
            let Value::Tok(index) = arg(&part, 1) else {
                continue;
            };
            let token_text = self.text(index).to_vec();
            let literal: &[u8] = if token_text == b"{{" || token_text == b"}}" {
                token_text.get(..1).unwrap_or_default()
            } else {
                &token_text
            };
            if raw || !literal.contains(&b'\\') {
                continue;
            }
            // `_PyPegen_decode_fstring_part` reports against the closing token.
            let reported = if let Value::Tok(end_index) = *end {
                end_index
            } else {
                index
            };
            if !self.accept_decoded(decode_unicode(literal), reported) {
                return Value::Null;
            }
        }
        let pos = match (pos_of(self, start), pos_of(self, end)) {
            (Some(first), Some(last)) => Some(Pos {
                end_lineno: last.end_lineno,
                end_col: last.end_col,
                ..first
            }),
            _ => None,
        };
        Value::node("JoinedStr", vec![parts.clone()], pos)
    }

    fn decoded_constant(&mut self, token: &Value) -> Value {
        let Value::Tok(index) = *token else {
            return Value::Null;
        };
        let text = self.text(index).to_vec();
        if !self.accept_decoded(decode_unicode(&text), index) {
            return Value::Null;
        }
        Value::node(
            "Constant",
            vec![Value::Ident("str")],
            Some(self.tok_pos(index)),
        )
    }

    fn formatted_value(&mut self, values: &[Value], pos: Option<Pos>) -> Value {
        let conversion = values.get(3).cloned().unwrap_or(Value::Null);
        if !conversion.is_null() {
            let conv = arg(&conversion, 0);
            let conversion_char = if let Value::Str(text) = arg(&conv, 0) {
                text.to_string()
            } else {
                String::new()
            };
            if conversion_char.chars().count() > 1
                || !matches!(conversion_char.as_str(), "s" | "r" | "a")
            {
                let msg = format!(
                    "f-string: invalid conversion character '{conversion_char}': expected 's', 'r', or 'a'"
                );
                match pos_of(self, &conv) {
                    Some(at) => self.raise_at(at.lineno, at.col.strict_add(1), msg),
                    None => self.raise_error(false, msg),
                }
                return Value::Null;
            }
        }
        let debug = values.get(2).is_some_and(|value| !value.is_null());
        let kind = if debug { "JoinedStr" } else { "FormattedValue" };
        Value::node(
            kind,
            vec![values.get(1).cloned().unwrap_or(Value::Null)],
            pos,
        )
    }
}
