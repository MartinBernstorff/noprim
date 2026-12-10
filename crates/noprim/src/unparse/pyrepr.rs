//! Python `repr` of literal values, as `CPython` 3.13 writes them.
use core::cmp::Ordering;
use core::fmt::Write as _;
use core::str::Chars;
use ruff_python_ast::Int;

use super::printable::NON_PRINTABLE;

/// `_INFSTR`: `"1e" + repr(sys.float_info.max_10_exp + 1)`.
const INFSTR: &str = "1e309";

/// `str.isprintable()` for a single character.
#[must_use]
pub fn is_printable(character: char) -> bool {
    let code = u32::from(character);
    if (0x20..0x7f).contains(&code) {
        return true;
    }
    NON_PRINTABLE
        .binary_search_by(|&(start, end)| {
            if end < code {
                Ordering::Less
            } else if start > code {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_err()
}

/// `c.encode("unicode_escape").decode("ascii")` for a character that needs escaping.
pub fn push_unicode_escape(out: &mut String, character: char) {
    let code = u32::from(character);
    match character {
        '\\' => out.push_str("\\\\"),
        '\t' => out.push_str("\\t"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        _ if code < 0x20 || (0x7f..0x100).contains(&code) => {
            write!(out, "\\x{code:02x}").unwrap_or_default();
        }
        _ if code < 0x80 => out.push(character),
        _ if code < 0x10000 => write!(out, "\\u{code:04x}").unwrap_or_default(),
        _ => write!(out, "\\U{code:08x}").unwrap_or_default(),
    }
}

/// `repr(str)`.
#[must_use]
pub fn str_repr(value: &str) -> String {
    let codepoints: Vec<u32> = value.chars().map(u32::from).collect();
    codepoints_repr(&codepoints)
}

/// `repr(str)` for a string given as codepoints, which (unlike a Rust `str`)
/// may contain lone surrogates.
#[must_use]
pub fn codepoints_repr(value: &[u32]) -> String {
    let quote = if value.contains(&u32::from('\'')) && !value.contains(&u32::from('"')) {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(value.len().saturating_add(2));
    out.push(quote);
    for &code in value {
        push_codepoint(&mut out, code, quote);
    }
    out.push(quote);
    out
}

/// One code point of `repr`'s body, escaped the way `repr` escapes it.
fn push_codepoint(out: &mut String, code: u32, quote: char) {
    match char::from_u32(code) {
        Some(character) if character == quote || character == '\\' => {
            out.push('\\');
            out.push(character);
        }
        Some('\t') => out.push_str("\\t"),
        Some('\n') => out.push_str("\\n"),
        Some('\r') => out.push_str("\\r"),
        Some(character)
            if code >= 0x20 && code != 0x7f && (code < 0x7f || is_printable(character)) =>
        {
            out.push(character);
        }
        // Control characters, unprintable characters and lone surrogates.
        Some(_) | None => push_hex_escape(out, code),
    }
}

/// `\xhh`, `\uhhhh` or `\Uhhhhhhhh`, whichever is narrowest for `code`.
fn push_hex_escape(out: &mut String, code: u32) {
    if code <= 0xff {
        write!(out, "\\x{code:02x}").unwrap_or_default();
    } else if code <= 0xffff {
        write!(out, "\\u{code:04x}").unwrap_or_default();
    } else {
        write!(out, "\\U{code:08x}").unwrap_or_default();
    }
}

/// Ruff decodes a lone-surrogate escape such as `\ud800` to U+FFFD, where
/// `CPython` keeps the surrogate.
///
/// Re-scans the literal's source (`literal`, with prefix and quotes) alongside
/// ruff's decoded `value` and puts the surrogates back. Returns `None` if the two
/// cannot be aligned.
#[must_use]
pub fn recover_surrogates(literal: &str, value: &str) -> Option<Vec<u32>> {
    let prefix_len = literal.find(['\'', '"'])?;
    let (prefix, rest) = literal.split_at_checked(prefix_len)?;
    if prefix.contains(['r', 'R']) {
        return None;
    }
    let quote_len = if rest.starts_with("\"\"\"") || rest.starts_with("'''") {
        3
    } else {
        1
    };
    let body = rest.get(quote_len..rest.len().checked_sub(quote_len)?)?;
    let mut scan = SurrogateScan::new(body, value);
    while scan.index < body.len() {
        scan.step()?;
    }
    if scan.decoded.next().is_some() {
        return None;
    }
    Some(scan.out)
}

/// [`recover_surrogates`]' walk over a literal's body.
struct SurrogateScan<'src> {
    /// The literal's source between its quotes.
    body: &'src str,
    /// The byte offset reached in `body`.
    index: usize,
    /// Ruff's decoded characters still to be matched.
    decoded: Chars<'src>,
    /// The code points recovered so far.
    out: Vec<u32>,
}

impl<'src> SurrogateScan<'src> {
    /// A scan of `body` against ruff's decoded `value`, from the start.
    fn new(body: &'src str, value: &'src str) -> Self {
        Self {
            body,
            index: 0,
            decoded: value.chars(),
            out: Vec::with_capacity(value.len()),
        }
    }

    /// The byte at `index`, if any.
    fn byte_at(&self, index: usize) -> Option<u8> {
        self.body.as_bytes().get(index).copied()
    }

    /// Moves `count` bytes on.
    const fn advance(&mut self, count: usize) {
        self.index = self.index.strict_add(count);
    }

    /// Records the next decoded character as it is.
    fn take_decoded(&mut self) -> Option<()> {
        let character = self.decoded.next()?;
        self.out.push(u32::from(character));
        Some(())
    }

    /// Reads one source character or escape sequence.
    fn step(&mut self) -> Option<()> {
        if self.byte_at(self.index) != Some(b'\\') {
            let character = self.body.get(self.index..)?.chars().next()?;
            self.advance(character.len_utf8());
            if character == '\r' && self.byte_at(self.index) == Some(b'\n') {
                // CRLF is read as a single newline.
                self.advance(1);
            }
            return self.take_decoded();
        }
        let escape = self.byte_at(self.index.strict_add(1))?;
        match escape {
            // Line continuation: produces nothing.
            b'\n' => self.advance(2),
            b'\r' => {
                self.advance(2);
                if self.byte_at(self.index) == Some(b'\n') {
                    self.advance(1);
                }
            }
            b'u' | b'U' => return self.unicode_escape(escape),
            b'x' => {
                self.take_decoded()?;
                self.advance(4);
            }
            b'N' => {
                self.take_decoded()?;
                let close = self.body.get(self.index..)?.find('}')?;
                self.advance(close.strict_add(1));
            }
            b'0'..=b'7' => {
                self.take_decoded()?;
                self.advance(2);
                self.skip_octal_digit();
                self.skip_octal_digit();
            }
            b'\\' | b'\'' | b'"' | b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' => {
                self.take_decoded()?;
                self.advance(2);
            }
            _ => {
                // Unknown escape: the backslash is kept and the next character
                // is read on its own.
                self.take_decoded()?;
                self.advance(1);
            }
        }
        Some(())
    }

    /// Steps over one more digit of an octal escape, if there is one.
    fn skip_octal_digit(&mut self) {
        if matches!(self.byte_at(self.index), Some(b'0'..=b'7')) {
            self.advance(1);
        }
    }

    /// A `\uXXXX` or `\UXXXXXXXX` escape: a surrogate is kept as written.
    fn unicode_escape(&mut self, escape: u8) -> Option<()> {
        let width: usize = if escape == b'u' { 4 } else { 8 };
        let digits_start = self.index.strict_add(2);
        let digits_end = digits_start.strict_add(width);
        let code = u32::from_str_radix(self.body.get(digits_start..digits_end)?, 16).ok()?;
        let character = self.decoded.next()?;
        self.out.push(if (0xD800..=0xDFFF).contains(&code) {
            code
        } else {
            u32::from(character)
        });
        self.index = digits_end;
        Some(())
    }
}

/// `repr(bytes)`.
#[must_use]
pub fn bytes_repr(value: &[u8]) -> String {
    let quote = if value.contains(&b'\'') && !value.contains(&b'"') {
        b'"'
    } else {
        b'\''
    };
    let mut out = String::with_capacity(value.len().saturating_add(3));
    out.push('b');
    out.push(char::from(quote));
    for &byte in value {
        match byte {
            _ if byte == quote || byte == b'\\' => {
                out.push('\\');
                out.push(char::from(byte));
            }
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            _ if !(0x20..0x7f).contains(&byte) => {
                write!(out, "\\x{byte:02x}").unwrap_or_default();
            }
            _ => out.push(char::from(byte)),
        }
    }
    out.push(char::from(quote));
    out
}

/// `repr(int)`: decimal, whatever the literal's base or underscores.
#[must_use]
pub fn int_repr(value: &Int) -> String {
    if let Some(small) = value.as_u64() {
        return small.to_string();
    }
    let text = value.to_string().to_ascii_lowercase().replace('_', "");
    let (radix, digits) = [("0x", 16_u32), ("0o", 8_u32), ("0b", 2_u32)]
        .iter()
        .find_map(|&(prefix, radix)| text.strip_prefix(prefix).map(|rest| (radix, rest)))
        .unwrap_or((10_u32, text.as_str()));
    to_decimal(digits, radix)
}

/// Convert a digit string in `radix` to decimal, with arbitrary precision.
fn to_decimal(digits: &str, radix: u32) -> String {
    /// Each limb holds nine decimal digits.
    const BASE: u64 = 1_000_000_000;
    // Little-endian limbs in base 10^9.
    let mut limbs: Vec<u64> = vec![0];
    for digit in digits.chars().filter_map(|digit| digit.to_digit(radix)) {
        let mut carry = u64::from(digit);
        for limb in &mut limbs {
            let value = limb.strict_mul(u64::from(radix)).strict_add(carry);
            *limb = value.strict_rem(BASE);
            carry = value.strict_div(BASE);
        }
        while carry > 0 {
            limbs.push(carry.strict_rem(BASE));
            carry = carry.strict_div(BASE);
        }
    }
    let mut from_top = limbs.iter().rev();
    let mut out = from_top.next().map(ToString::to_string).unwrap_or_default();
    for limb in from_top {
        write!(out, "{limb:09}").unwrap_or_default();
    }
    out
}

/// Shortest round-trip digits and the decimal point position (`decpt`), as in
/// `_Py_dg_dtoa` mode 0: the value is `0.<digits> * 10**decpt`.
fn shortest_digits(value: f64) -> (String, i16) {
    // `{:e}` always writes `<mantissa>e<exponent>`.
    let formatted = format!("{:e}", value.abs());
    let (mantissa, exponent_text) = formatted.split_once('e').unwrap_or((&formatted, "0"));
    let digits: String = mantissa
        .chars()
        .filter(|&character| character != '.')
        .collect();
    let exponent: i16 = exponent_text.parse().unwrap_or_default();
    (digits, exponent.strict_add(1))
}

/// `PyOS_double_to_string(value, 'r', 0, flags)`; `add_dot_0` is `Py_DTSF_ADD_DOT_0`.
fn float_to_string(value: f64, add_dot_0: bool) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if value.is_infinite() {
        return format!("{sign}inf");
    }
    let (digits, decpt) = shortest_digits(value);
    let body = if decpt <= -4 || decpt > 16 {
        scientific(&digits, decpt)
    } else {
        let point = usize::from(decpt.unsigned_abs());
        if decpt <= 0 {
            format!("0.{}{digits}", "0".repeat(point))
        } else if point >= digits.len() {
            let zeros = "0".repeat(point.strict_sub(digits.len()));
            let dot_0 = if add_dot_0 { ".0" } else { "" };
            format!("{digits}{zeros}{dot_0}")
        } else {
            let (integer, fraction) = digits.split_at(point);
            format!("{integer}.{fraction}")
        }
    };
    format!("{sign}{body}")
}

/// `digits` with the point after the first digit and a signed, two-digit exponent.
fn scientific(digits: &str, decpt: i16) -> String {
    let exponent = decpt.strict_sub(1);
    let mut chars = digits.chars();
    let mut out: String = chars.next().map(String::from).unwrap_or_default();
    let rest = chars.as_str();
    if !rest.is_empty() {
        out.push('.');
        out.push_str(rest);
    }
    let exponent_sign = if exponent < 0 { '-' } else { '+' };
    write!(out, "e{exponent_sign}{:02}", exponent.unsigned_abs()).unwrap_or_default();
    out
}

/// `_write_constant` for a float: `repr` with infinities replaced.
#[must_use]
pub fn constant_float(value: f64) -> String {
    substitute_infinities(&float_to_string(value, true))
}

/// `_write_constant` for a complex: `repr` with infinities replaced.
#[must_use]
pub fn constant_complex(real: f64, imag: f64) -> String {
    let repr = if real == 0.0_f64 && real.is_sign_positive() {
        format!("{}j", float_to_string(imag, false))
    } else {
        let imag_text = float_to_string(imag, false);
        let signed_imag = if imag_text.starts_with('-') {
            imag_text
        } else {
            format!("+{imag_text}")
        };
        format!("({}{signed_imag}j)", float_to_string(real, false))
    };
    substitute_infinities(&repr)
}

/// `repr` with `inf` and `nan` spelled as expressions that evaluate to them.
fn substitute_infinities(repr: &str) -> String {
    repr.replace("inf", INFSTR)
        .replace("nan", &format!("({INFSTR}-{INFSTR})"))
}
