//! String literal handling from `Parser/string_parser.c` and the string helpers of
//! `Parser/action_helpers.c`: only the parts that can raise.

use std::rc::Rc;

use super::actions::pos_of;
use super::peg::{Parser, Pos, Ty, V};
use super::warnings::{Action, SyntaxWarning};

fn kind_of(v: &V) -> &str {
    match v {
        V::Node(n) => n.kind,
        _ => "",
    }
}

fn arg(v: &V, i: usize) -> V {
    match v {
        V::Node(n) => n.args.get(i).cloned().unwrap_or(V::Null),
        _ => V::Null,
    }
}

fn seq(v: &V) -> Vec<V> {
    match v {
        V::Seq(items) => items.as_ref().clone(),
        V::Null => Vec::new(),
        other => vec![other.clone()],
    }
}

fn tag(v: &V) -> String {
    match arg(v, 0) {
        V::Ident(t) => t.to_string(),
        _ => String::new(),
    }
}

/// `UnicodeDecodeError.__str__` for the `unicodeescape` codec.
fn unicode_error(body: &[u8], start: usize, end: usize, reason: &str) -> String {
    if end == start + 1 && start < body.len() {
        format!(
            "(unicode error) 'unicodeescape' codec can't decode byte 0x{:02x} in position {start}: {reason}",
            body[start]
        )
    } else {
        format!(
            "(unicode error) 'unicodeescape' codec can't decode bytes in position {start}-{}: {reason}",
            end - 1
        )
    }
}

/// A decoded literal: the buffer CPython decoded and the offset in it of the first
/// invalid escape (the character after the backslash, or an octal escape's digits).
pub(super) struct Decoded {
    buf: Vec<u8>,
    first_invalid: Option<usize>,
}

const VALID_ESCAPES: &[u8] = b"\n\\'\"bfnrtva";

/// `decode_unicode_with_escapes`: Err is the error message when decoding fails.
pub(super) fn decode_unicode(s: &[u8]) -> Result<Decoded, String> {
    // Non-ASCII characters become `\UXXXXXXXX` first, and positions in the error
    // refer to that rewritten buffer.
    let mut buf = Vec::with_capacity(s.len() * 2);
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'\\' {
            buf.push(b'\\');
            i += 1;
            if i >= s.len() || s[i] & 0x80 != 0 {
                buf.extend_from_slice(b"u005c");
                if i >= s.len() {
                    break;
                }
            }
        }
        if s[i] & 0x80 != 0 {
            let start = i;
            while i < s.len() && s[i] & 0x80 != 0 {
                i += 1;
            }
            for ch in String::from_utf8_lossy(&s[start..i]).chars() {
                buf.extend_from_slice(format!("\\U{:08x}", ch as u32).as_bytes());
            }
        } else {
            buf.push(s[i]);
            i += 1;
        }
    }
    let b = &buf;
    let n = b.len();
    let mut i = 0;
    let mut first_invalid = None;
    while i < n {
        let c = b[i];
        i += 1;
        if c != b'\\' {
            continue;
        }
        let start = i - 1;
        if i >= n {
            return Err(unicode_error(b, start, n, "\\ at end of string"));
        }
        let c = b[i];
        i += 1;
        let (count, message) = match c {
            b'0'..=b'7' => {
                let mut value = u32::from(c - b'0');
                let mut k = 0;
                while k < 2 && i < n && (b'0'..=b'7').contains(&b[i]) {
                    value = value * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    k += 1;
                }
                if value > 0o377 && first_invalid.is_none() {
                    first_invalid = Some(i - 3);
                }
                continue;
            }
            b'x' => (2, "truncated \\xXX escape"),
            b'u' => (4, "truncated \\uXXXX escape"),
            b'U' => (8, "truncated \\UXXXXXXXX escape"),
            b'N' => {
                let message = "malformed \\N character escape";
                if i >= n {
                    return Err(unicode_error(b, start, n, message));
                }
                let mut message = message;
                if b[i] == b'{' {
                    i += 1;
                    let name_start = i;
                    while i < n && b[i] != b'}' {
                        i += 1;
                    }
                    if i >= n {
                        return Err(unicode_error(b, start, n, message));
                    }
                    if i > name_start {
                        let name = String::from_utf8_lossy(&b[name_start..i]).into_owned();
                        i += 1;
                        if unicode_names2::character(&name).is_some() {
                            continue;
                        }
                        message = "unknown Unicode character name";
                    }
                }
                return Err(unicode_error(b, start, i, message));
            }
            c if VALID_ESCAPES.contains(&c) => continue,
            _ => {
                if first_invalid.is_none() {
                    first_invalid = Some(i - 1);
                }
                continue;
            }
        };
        let mut ch: u32 = 0;
        for _ in 0..count {
            if i >= n {
                return Err(unicode_error(b, start, n, message));
            }
            let Some(d) = (b[i] as char).to_digit(16) else {
                return Err(unicode_error(b, start, i, message));
            };
            ch = ch.wrapping_mul(16).wrapping_add(d);
            i += 1;
        }
        if ch > 0x10FFFF {
            return Err(unicode_error(b, start, i, "illegal Unicode character"));
        }
    }
    Ok(Decoded { buf, first_invalid })
}

/// `_PyBytes_DecodeEscape2`: Err is the error message when decoding fails.
fn decode_bytes(s: &[u8]) -> Result<Decoded, String> {
    let mut first_invalid = None;
    let mut i = 0;
    while i < s.len() {
        if s[i] != b'\\' {
            i += 1;
            continue;
        }
        let backslash = i;
        i += 1;
        if i == s.len() {
            return Err("(value error) Trailing \\ in string".into());
        }
        let c = s[i];
        i += 1;
        match c {
            b'x' => {
                let hex = |k: usize| s.get(k).is_some_and(|d| d.is_ascii_hexdigit());
                if i + 1 < s.len() && hex(i) && hex(i + 1) {
                    i += 2;
                    continue;
                }
                return Err(format!(
                    "(value error) invalid \\x escape at position {backslash}"
                ));
            }
            b'0'..=b'7' => {
                let mut value = u32::from(c - b'0');
                let mut k = 0;
                while k < 2 && i < s.len() && (b'0'..=b'7').contains(&s[i]) {
                    value = value * 8 + u32::from(s[i] - b'0');
                    i += 1;
                    k += 1;
                }
                if value > 0o377 && first_invalid.is_none() {
                    first_invalid = Some(i - 3);
                }
            }
            c if VALID_ESCAPES.contains(&c) => {}
            _ => {
                if first_invalid.is_none() {
                    first_invalid = Some(i - 1);
                }
            }
        }
    }
    Ok(Decoded {
        buf: s.to_vec(),
        first_invalid,
    })
}

/// `warn_invalid_escape_sequence`: warn about `decoded`'s first invalid escape, as
/// raised against token `index`. Err when the filters make it an error.
fn warn_invalid_escape(p: &mut Parser, decoded: &Decoded, index: usize) -> Result<(), ()> {
    if p.call_invalid_rules {
        return Ok(());
    }
    let Some(at) = decoded.first_invalid else {
        return Ok(());
    };
    let buf = &decoded.buf;
    let c = buf[at];
    if matches!(p.ty(index), Ty::FstringMiddle | Ty::FstringEnd) && matches!(c, b'{' | b'}') {
        // The tokenizer has already warned about these.
        return Ok(());
    }
    let msg = if (b'4'..=b'7').contains(&c) {
        let digits = String::from_utf8_lossy(&buf[at..(at + 3).min(buf.len())]).into_owned();
        format!("invalid octal escape sequence '\\{digits}'")
    } else {
        format!("invalid escape sequence '\\{}'", char::from(c))
    };
    let token = p.token(index);
    let (token_line, token_col) = (token.lineno, token.col_offset);
    let mut lineno = token_line;
    let mut col = token_col;
    for &b in &buf[..at] {
        if b == b'\n' {
            lineno += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    if lineno == token_line {
        let text = p.text(index);
        let first = text.first().copied().filter(|q| matches!(q, b'\'' | b'"'));
        if let Some(quote) = first {
            col += text
                .iter()
                .take_while(|&&b| matches!(b, b'\'' | b'"'))
                .filter(|&&b| b == quote)
                .count() as i64;
        }
    }
    match p.ctx.policy.action(&msg, lineno) {
        Action::Ignore => Ok(()),
        Action::Error => {
            p.known_err_token = Some(index);
            p.raise_at(i64::from(lineno), col, msg);
            Err(())
        }
        action => {
            p.warnings.push(SyntaxWarning {
                lineno,
                msg,
                action,
            });
            Ok(())
        }
    }
}

/// The body of a string token, without prefix and quotes, plus (bytes, raw) flags.
fn body(text: &[u8]) -> (&[u8], bool, bool) {
    let mut i = 0;
    let (mut bytes, mut raw) = (false, false);
    while i < text.len() && text[i].is_ascii_alphabetic() {
        match text[i] {
            b'b' | b'B' => bytes = true,
            b'r' | b'R' => raw = true,
            _ => {}
        }
        i += 1;
    }
    let quote = text[i];
    let triple = text.len() >= i + 6 && text[i + 1] == quote && text[i + 2] == quote;
    let q = if triple { 3 } else { 1 };
    (&text[i + q..text.len() - q], bytes, raw)
}

/// `_PyPegen_constant_from_string`.
pub(super) fn constant_from_string(p: &mut Parser, token: &V) -> V {
    let V::Tok(index) = token else { return V::Null };
    let text = p.text(*index).to_vec();
    let (s, bytes, raw) = body(&text);
    let raw = raw || !s.contains(&b'\\');
    let pos = pos_of(p, token);
    if bytes {
        if s.iter().any(|&c| c >= 0x80) {
            let pos = pos.expect("token position");
            p.raise_at(
                pos.lineno,
                pos.col + 1,
                "bytes can only contain ASCII literal characters".into(),
            );
            return V::Null;
        }
        if !raw {
            match decode_bytes(s) {
                Ok(decoded) => {
                    if warn_invalid_escape(p, &decoded, *index).is_err() {
                        return V::Null;
                    }
                }
                Err(msg) => {
                    p.raise_error(false, msg);
                    return V::Null;
                }
            }
        }
        return V::node("Constant", vec![V::Ident("bytes")], pos);
    }
    if !raw {
        match decode_unicode(s) {
            Ok(decoded) => {
                if warn_invalid_escape(p, &decoded, *index).is_err() {
                    return V::Null;
                }
            }
            Err(msg) => {
                p.raise_error(false, msg);
                return V::Null;
            }
        }
    }
    V::node("Constant", vec![V::Ident("str")], pos)
}

/// `_PyPegen_concatenate_strings`.
pub(super) fn concatenate(p: &mut Parser, strings: &V, pos: Option<Pos>) -> V {
    let items = seq(strings);
    let (mut bytes, mut unicode, mut fstring) = (false, false, false);
    for item in &items {
        if kind_of(item) == "Constant" {
            if tag(item) == "bytes" {
                bytes = true;
            } else {
                unicode = true;
            }
        } else {
            fstring = true;
        }
    }
    if bytes && (unicode || fstring) {
        p.raise_error(false, "cannot mix bytes and nonbytes literals".into());
        return V::Null;
    }
    if bytes {
        return V::node("Constant", vec![V::Ident("bytes")], pos);
    }
    if !fstring && items.len() == 1 {
        return items[0].clone();
    }
    if fstring {
        return V::node("JoinedStr", vec![V::Seq(Rc::new(items))], pos);
    }
    V::node("Constant", vec![V::Ident("str")], pos)
}

/// `_PyPegen_joined_str`, which decodes the literal parts of an f-string.
pub(super) fn joined_str(p: &mut Parser, start: &V, parts: &V, end: &V) -> V {
    let raw = match start {
        V::Tok(i) => p.text(*i).iter().any(|c| matches!(c, b'r' | b'R')),
        _ => false,
    };
    for part in seq(parts) {
        if kind_of(&part) != "Constant" || tag(&part) != "fstring_part" {
            continue;
        }
        let V::Tok(index) = arg(&part, 1) else {
            continue;
        };
        let text = p.text(index).to_vec();
        let text: &[u8] = if text == b"{{" || text == b"}}" {
            &text[..1]
        } else {
            &text
        };
        if raw || !text.contains(&b'\\') {
            continue;
        }
        // `_PyPegen_decode_fstring_part` reports against the closing token.
        let reported = match end {
            V::Tok(i) => *i,
            _ => index,
        };
        match decode_unicode(text) {
            Ok(decoded) => {
                if warn_invalid_escape(p, &decoded, reported).is_err() {
                    return V::Null;
                }
            }
            Err(msg) => {
                p.raise_error(false, msg);
                return V::Null;
            }
        }
    }
    let pos = match (pos_of(p, start), pos_of(p, end)) {
        (Some(first), Some(last)) => Some(Pos {
            end_lineno: last.end_lineno,
            end_col: last.end_col,
            ..first
        }),
        _ => None,
    };
    V::node("JoinedStr", vec![parts.clone()], pos)
}

/// `_PyPegen_decoded_constant_from_token`, for the literal parts of format specs.
pub(super) fn decoded_constant(p: &mut Parser, token: &V) -> V {
    let V::Tok(index) = token else { return V::Null };
    let text = p.text(*index).to_vec();
    match decode_unicode(&text) {
        Ok(decoded) => {
            if warn_invalid_escape(p, &decoded, *index).is_err() {
                return V::Null;
            }
        }
        Err(msg) => {
            // CPython lets the UnicodeDecodeError itself escape here; a SyntaxError
            // is the closest this port can say.
            p.raise_error(false, msg);
            return V::Null;
        }
    }
    V::node("Constant", vec![V::Ident("str")], pos_of(p, token))
}

/// `_PyPegen_formatted_value`: conversion characters must be one of s, r, a.
pub(super) fn formatted_value(p: &mut Parser, values: &[V], pos: Option<Pos>) -> V {
    let conversion = values.get(3).cloned().unwrap_or(V::Null);
    if !conversion.is_null() {
        let conv = arg(&conversion, 0);
        let id = match arg(&conv, 0) {
            V::Str(s) => s.to_string(),
            _ => String::new(),
        };
        if id.chars().count() > 1 || !matches!(id.as_str(), "s" | "r" | "a") {
            let msg =
                format!("f-string: invalid conversion character '{id}': expected 's', 'r', or 'a'");
            match pos_of(p, &conv) {
                Some(at) => p.raise_at(at.lineno, at.col + 1, msg),
                None => p.raise_error(false, msg),
            }
            return V::Null;
        }
    }
    let debug = values.get(2).is_some_and(|v| !v.is_null());
    let kind = if debug { "JoinedStr" } else { "FormattedValue" };
    V::node(kind, vec![values.get(1).cloned().unwrap_or(V::Null)], pos)
}
