//! Python `repr` of literal values, as CPython 3.13 writes them.
use ruff_python_ast::Int;

use super::printable::NON_PRINTABLE;

/// `_INFSTR`: `"1e" + repr(sys.float_info.max_10_exp + 1)`.
const INFSTR: &str = "1e309";

/// `str.isprintable()` for a single character.
pub(super) fn is_printable(c: char) -> bool {
    let cp = c as u32;
    if (0x20..0x7f).contains(&cp) {
        return true;
    }
    NON_PRINTABLE
        .binary_search_by(|&(start, end)| {
            if end < cp {
                std::cmp::Ordering::Less
            } else if start > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_err()
}

/// `c.encode("unicode_escape").decode("ascii")` for a character that needs escaping.
pub(super) fn push_unicode_escape(out: &mut String, c: char) {
    let cp = c as u32;
    match c {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        _ if cp < 0x20 || (0x7f..0x100).contains(&cp) => {
            out.push_str(&format!("\\x{cp:02x}"));
        }
        _ if cp < 0x80 => out.push(c),
        _ if cp < 0x10000 => out.push_str(&format!("\\u{cp:04x}")),
        _ => out.push_str(&format!("\\U{cp:08x}")),
    }
}

/// `repr(str)`.
pub(super) fn str_repr(value: &str) -> String {
    let codepoints: Vec<u32> = value.chars().map(u32::from).collect();
    codepoints_repr(&codepoints)
}

/// `repr(str)` for a string given as codepoints, which (unlike a Rust `str`)
/// may contain lone surrogates.
pub(super) fn codepoints_repr(value: &[u32]) -> String {
    let quote = if value.contains(&u32::from('\'')) && !value.contains(&u32::from('"')) {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for &cp in value {
        match char::from_u32(cp) {
            Some(c) if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            Some('\t') => out.push_str("\\t"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            _ if cp < 0x20 || cp == 0x7f => out.push_str(&format!("\\x{cp:02x}")),
            Some(c) if cp < 0x7f || is_printable(c) => out.push(c),
            _ if cp <= 0xff => out.push_str(&format!("\\x{cp:02x}")),
            _ if cp <= 0xffff => out.push_str(&format!("\\u{cp:04x}")),
            _ => out.push_str(&format!("\\U{cp:08x}")),
        }
    }
    out.push(quote);
    out
}

/// Ruff decodes a lone-surrogate escape such as `\ud800` to U+FFFD, where
/// CPython keeps the surrogate. Re-scan the literal's source (`literal`, with
/// prefix and quotes) alongside ruff's decoded `value` and put the surrogates
/// back. Returns `None` if the two cannot be aligned.
pub(super) fn recover_surrogates(literal: &str, value: &str) -> Option<Vec<u32>> {
    let prefix_len = literal.find(['\'', '"'])?;
    if literal[..prefix_len].contains(['r', 'R']) {
        return None;
    }
    let rest = &literal[prefix_len..];
    let quote_len = if rest.starts_with("\"\"\"") || rest.starts_with("'''") {
        3
    } else {
        1
    };
    let body = rest.get(quote_len..rest.len().checked_sub(quote_len)?)?;
    let bytes = body.as_bytes();
    let mut decoded = value.chars();
    let mut out = Vec::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            let c = body[index..].chars().next()?;
            index += c.len_utf8();
            if c == '\r' && bytes.get(index) == Some(&b'\n') {
                // CRLF is read as a single newline.
                index += 1;
            }
            out.push(u32::from(decoded.next()?));
            continue;
        }
        let escape = *bytes.get(index + 1)?;
        match escape {
            // Line continuation: produces nothing.
            b'\n' => index += 2,
            b'\r' => {
                index += 2;
                if bytes.get(index) == Some(&b'\n') {
                    index += 1;
                }
            }
            b'u' | b'U' => {
                let width = if escape == b'u' { 4 } else { 8 };
                let cp = u32::from_str_radix(body.get(index + 2..index + 2 + width)?, 16).ok()?;
                let c = decoded.next()?;
                out.push(if (0xD800..=0xDFFF).contains(&cp) {
                    cp
                } else {
                    u32::from(c)
                });
                index += 2 + width;
            }
            b'x' => {
                out.push(u32::from(decoded.next()?));
                index += 4;
            }
            b'N' => {
                out.push(u32::from(decoded.next()?));
                index += body[index..].find('}')? + 1;
            }
            b'0'..=b'7' => {
                out.push(u32::from(decoded.next()?));
                index += 2;
                for _ in 0..2 {
                    if matches!(bytes.get(index), Some(b'0'..=b'7')) {
                        index += 1;
                    }
                }
            }
            b'\\' | b'\'' | b'"' | b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => {
                out.push(u32::from(decoded.next()?));
                index += 2;
            }
            _ => {
                // Unknown escape: the backslash is kept and the next character
                // is read on its own.
                out.push(u32::from(decoded.next()?));
                index += 1;
            }
        }
    }
    if decoded.next().is_some() {
        return None;
    }
    Some(out)
}

/// `repr(bytes)`.
pub(super) fn bytes_repr(value: &[u8]) -> String {
    let quote = if value.contains(&b'\'') && !value.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    let mut out = String::with_capacity(value.len() + 3);
    out.push('b');
    out.push(quote as char);
    for &byte in value {
        match byte {
            _ if byte == quote || byte == b'\\' => {
                out.push('\\');
                out.push(byte as char);
            }
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            _ if !(0x20..0x7f).contains(&byte) => out.push_str(&format!("\\x{byte:02x}")),
            _ => out.push(byte as char),
        }
    }
    out.push(quote as char);
    out
}

/// `repr(int)`: decimal, whatever the literal's base or underscores.
pub(super) fn int_repr(value: &Int) -> String {
    if let Some(small) = value.as_u64() {
        return small.to_string();
    }
    let text = value.to_string().to_ascii_lowercase().replace('_', "");
    let (radix, digits) = if let Some(rest) = text.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = text.strip_prefix("0o") {
        (8, rest)
    } else if let Some(rest) = text.strip_prefix("0b") {
        (2, rest)
    } else {
        (10, text.as_str())
    };
    to_decimal(digits, radix)
}

/// Convert a digit string in `radix` to decimal, with arbitrary precision.
fn to_decimal(digits: &str, radix: u32) -> String {
    const BASE: u64 = 1_000_000_000;
    // Little-endian limbs in base 10^9.
    let mut limbs: Vec<u64> = vec![0];
    for digit in digits.chars() {
        let mut carry = u64::from(digit.to_digit(radix).expect("valid digit"));
        for limb in &mut limbs {
            let value = *limb * u64::from(radix) + carry;
            *limb = value % BASE;
            carry = value / BASE;
        }
        while carry > 0 {
            limbs.push(carry % BASE);
            carry /= BASE;
        }
    }
    let mut out = limbs.last().expect("non-empty").to_string();
    for limb in limbs.iter().rev().skip(1) {
        out.push_str(&format!("{limb:09}"));
    }
    out
}

/// Shortest round-trip digits and the decimal point position (`decpt`), as in
/// `_Py_dg_dtoa` mode 0: the value is `0.<digits> * 10**decpt`.
fn shortest_digits(value: f64) -> (String, i32) {
    let formatted = format!("{:e}", value.abs());
    let (mantissa, exponent) = formatted.split_once('e').expect("exponent form");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let exponent: i32 = exponent.parse().expect("integer exponent");
    (digits, exponent + 1)
}

/// `PyOS_double_to_string(value, 'r', 0, flags)`; `add_dot_0` is `Py_DTSF_ADD_DOT_0`.
fn float_to_string(value: f64, add_dot_0: bool) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}inf");
    }
    let (digits, decpt) = shortest_digits(value);
    let ndigits = digits.len() as i32;
    let body = if decpt <= -4 || decpt > 16 {
        let exponent = decpt - 1;
        let mut out = digits[..1].to_string();
        if ndigits > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        out.push_str(&format!("e{exponent_sign}{:02}", exponent.abs()));
        out
    } else if decpt <= 0 {
        format!("0.{}{digits}", "0".repeat((-decpt) as usize))
    } else if decpt >= ndigits {
        let mut out = format!("{digits}{}", "0".repeat((decpt - ndigits) as usize));
        if add_dot_0 {
            out.push_str(".0");
        }
        out
    } else {
        let (integer, fraction) = digits.split_at(decpt as usize);
        format!("{integer}.{fraction}")
    };
    format!("{sign}{body}")
}

/// `_write_constant` for a float: `repr` with infinities replaced.
pub(super) fn constant_float(value: f64) -> String {
    substitute_infinities(&float_to_string(value, true))
}

/// `_write_constant` for a complex: `repr` with infinities replaced.
pub(super) fn constant_complex(real: f64, imag: f64) -> String {
    let repr = if real == 0.0 && real.is_sign_positive() {
        format!("{}j", float_to_string(imag, false))
    } else {
        let imag_text = float_to_string(imag, false);
        let imag_text = if imag_text.starts_with('-') {
            imag_text
        } else {
            format!("+{imag_text}")
        };
        format!("({}{imag_text}j)", float_to_string(real, false))
    };
    substitute_infinities(&repr)
}

fn substitute_infinities(repr: &str) -> String {
    repr.replace("inf", INFSTR)
        .replace("nan", &format!("({INFSTR}-{INFSTR})"))
}
