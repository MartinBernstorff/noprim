//! Python values as a parsed TOML document or a CLI override holds them, and their
//! `repr`, which pydantic quotes in every validation error.
use super::printable::NON_PRINTABLE;
use crate::model::Preset;
use core::cmp::Ordering;
use core::fmt::Write as _;

/// A UTC offset in seconds, as `datetime.timezone` holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offset(pub i32);

/// A Python value of one of the types TOML and Typer produce.
#[derive(Clone, Debug, PartialEq)]
pub enum PyValue {
    /// `None`.
    None,
    /// A `bool`.
    Bool(bool),
    /// Arbitrary precision, kept as Python's decimal `repr` ("-12", "0").
    Int(String),
    /// A `float`.
    Float(f64),
    /// A `str`.
    Str(String),
    /// A `list`.
    List(Vec<Self>),
    /// A `tuple`.
    Tuple(Vec<Self>),
    /// Insertion-ordered, as a Python dict.
    Dict(Vec<(String, Self)>),
    /// A `datetime.date`.
    Date {
        /// The year.
        year: u32,
        /// The month, 1 to 12.
        month: u32,
        /// The day of the month.
        day: u32,
    },
    /// A `datetime.datetime`, naive or with a fixed offset.
    DateTime {
        /// The year.
        year: u32,
        /// The month, 1 to 12.
        month: u32,
        /// The day of the month.
        day: u32,
        /// The hour, 0 to 23.
        hour: u32,
        /// The minute.
        minute: u32,
        /// The second.
        second: u32,
        /// The microsecond.
        micros: u32,
        /// The UTC offset; `None` for a naive datetime.
        tzinfo: Option<Offset>,
    },
    /// A `datetime.time`.
    Time {
        /// The hour, 0 to 23.
        hour: u32,
        /// The minute.
        minute: u32,
        /// The second.
        second: u32,
        /// The microsecond.
        micros: u32,
    },
    /// A `Preset` member, as Typer hands it over.
    Preset(Preset),
}

impl PyValue {
    /// The `int` `value`.
    #[must_use]
    pub fn int(value: i64) -> Self {
        Self::Int(value.to_string())
    }

    /// `type(value).__name__`.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::None => "NoneType",
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Float(_) => "float",
            Self::Str(_) => "str",
            Self::List(_) => "list",
            Self::Tuple(_) => "tuple",
            Self::Dict(_) => "dict",
            Self::Date { .. } => "date",
            Self::DateTime { .. } => "datetime",
            Self::Time { .. } => "time",
            Self::Preset(_) => "Preset",
        }
    }

    /// `repr(value)`.
    #[must_use]
    pub fn repr(&self) -> String {
        let mut out = String::new();
        self.write_repr(&mut out);
        out
    }

    fn write_repr(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("None"),
            Self::Bool(true) => out.push_str("True"),
            Self::Bool(false) => out.push_str("False"),
            Self::Int(digits) => out.push_str(digits),
            Self::Float(value) => out.push_str(&float_repr(*value)),
            Self::Str(text) => out.push_str(&str_repr(text)),
            Self::List(items) => {
                out.push('[');
                write_items(items, out);
                out.push(']');
            }
            Self::Tuple(items) => {
                out.push('(');
                write_items(items, out);
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            Self::Dict(entries) => write_dict(entries, out),
            Self::Date { year, month, day } => {
                write!(out, "datetime.date({year}, {month}, {day})").unwrap_or_default();
            }
            Self::DateTime { .. } | Self::Time { .. } => self.write_clock_repr(out),
            Self::Preset(preset) => {
                let member = match preset {
                    Preset::Core => "CORE",
                    Preset::All => "ALL",
                };
                write!(out, "<Preset.{member}: '{}'>", preset.as_str()).unwrap_or_default();
            }
        }
    }

    /// `repr` of a `datetime` or `time`; nothing for any other value.
    fn write_clock_repr(&self, out: &mut String) {
        match self {
            Self::DateTime {
                year,
                month,
                day,
                hour,
                minute,
                second,
                micros,
                tzinfo,
            } => {
                write!(
                    out,
                    "datetime.datetime({year}, {month}, {day}, {hour}, {minute}"
                )
                .unwrap_or_default();
                write_seconds(*second, *micros, out);
                if let Some(offset) = tzinfo {
                    out.push_str(", tzinfo=");
                    out.push_str(&timezone_repr(*offset));
                }
                out.push(')');
            }
            Self::Time {
                hour,
                minute,
                second,
                micros,
            } => {
                write!(out, "datetime.time({hour}, {minute}").unwrap_or_default();
                write_seconds(*second, *micros, out);
                out.push(')');
            }
            Self::None
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::Str(_)
            | Self::List(_)
            | Self::Tuple(_)
            | Self::Dict(_)
            | Self::Date { .. }
            | Self::Preset(_) => {}
        }
    }
}

fn write_items(items: &[PyValue], out: &mut String) {
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        item.write_repr(out);
    }
}

fn write_dict(entries: &[(String, PyValue)], out: &mut String) {
    out.push('{');
    for (index, (key, value)) in entries.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&str_repr(key));
        out.push_str(": ");
        value.write_repr(out);
    }
    out.push('}');
}

fn write_seconds(second: u32, micros: u32, out: &mut String) {
    if micros != 0 {
        write!(out, ", {second}, {micros}").unwrap_or_default();
    } else if second != 0 {
        write!(out, ", {second}").unwrap_or_default();
    } else {
        // Python leaves out a zero second and microsecond.
    }
}

/// Seconds in a day, the unit `timedelta` normalises negative offsets by.
const DAY: i32 = 86_400;

fn timezone_repr(offset: Offset) -> String {
    if offset.0 == 0_i32 {
        return "datetime.timezone.utc".to_owned();
    }
    let delta = if offset.0 > 0_i32 {
        format!("datetime.timedelta(seconds={})", offset.0)
    } else {
        let days = offset.0.div_euclid(DAY);
        let seconds = offset.0.rem_euclid(DAY);
        if seconds == 0_i32 {
            format!("datetime.timedelta(days={days})")
        } else {
            format!("datetime.timedelta(days={days}, seconds={seconds})")
        }
    };
    format!("datetime.timezone({delta})")
}

fn is_printable(character: char) -> bool {
    let code = u32::from(character);
    NON_PRINTABLE
        .binary_search_by(|&(low, high)| {
            if high < code {
                Ordering::Less
            } else if low > code {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_err()
}

/// `repr(text)` for a `str`.
#[must_use]
pub fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len().strict_add(2));
    out.push(quote);
    for character in text.chars() {
        let code = u32::from(character);
        match character {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ if character == quote => {
                out.push('\\');
                out.push(character);
            }
            _ if code < 0x20 || code == 0x7f => write!(out, "\\x{code:02x}").unwrap_or_default(),
            _ if code < 0x7f || is_printable(character) => out.push(character),
            _ if code <= 0xff => write!(out, "\\x{code:02x}").unwrap_or_default(),
            _ if code <= 0xffff => write!(out, "\\u{code:04x}").unwrap_or_default(),
            _ => write!(out, "\\U{code:08x}").unwrap_or_default(),
        }
    }
    out.push(quote);
    out
}

/// The shortest round-tripping decimal digits of a finite, positive `value`, and the
/// exponent of the first: `value == 0.DIGITS * 10**(exponent + 1)`.
fn shortest_digits(value: f64) -> Option<(String, i32)> {
    let sci = format!("{value:e}");
    let (mantissa, exponent) = sci.split_once('e')?;
    let digits = mantissa
        .chars()
        .filter(|character| *character != '.')
        .collect();
    Some((digits, exponent.parse().ok()?))
}

/// The digits with the decimal point `decpt` places in (`0.DIGITS * 10**decpt`).
fn fixed_notation(digits: &str, decpt: i32) -> String {
    let point = match usize::try_from(decpt) {
        Ok(point) if point > 0 => point,
        _ => {
            let zeros = (decpt..0_i32).count();
            return format!("0.{}{digits}", "0".repeat(zeros));
        }
    };
    match digits.split_at_checked(point) {
        Some((whole, fraction)) if !fraction.is_empty() => format!("{whole}.{fraction}"),
        _ => format!(
            "{digits}{}.0",
            "0".repeat(point.saturating_sub(digits.len()))
        ),
    }
}

/// The digits as `D.DDDe±XX`, with `exponent` the power of ten of the first.
fn scientific_notation(digits: &str, exponent: i32) -> String {
    let (first, rest) = digits.split_at_checked(1).unwrap_or((digits, ""));
    let mantissa = if rest.is_empty() {
        first.to_owned()
    } else {
        format!("{first}.{rest}")
    };
    let exp_sign = if exponent < 0_i32 { '-' } else { '+' };
    format!("{mantissa}e{exp_sign}{:02}", exponent.unsigned_abs())
}

/// `repr(value)` for a `float`: the shortest round-tripping digits, in fixed
/// notation for exponents in [-4, 16) and scientific otherwise.
#[must_use]
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0_f64 { "inf" } else { "-inf" }.to_owned();
    }
    if value == 0.0_f64 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    // `LowerExp` always writes a mantissa and an integer exponent.
    let Some((digits, exponent)) = shortest_digits(value.abs()) else {
        return value.to_string();
    };
    let sign = if value < 0.0_f64 { "-" } else { "" };
    // Python's decpt: the value is 0.DIGITS * 10**decpt.
    let decpt = exponent.strict_add(1);
    let body = if (-3_i32..=16_i32).contains(&decpt) {
        fixed_notation(&digits, decpt)
    } else {
        scientific_notation(&digits, exponent)
    };
    format!("{sign}{body}")
}

/// pydantic-core's `input_value` rendering: a repr over 50 bytes keeps at most its
/// first 25 and last 24 bytes, cut at character boundaries, around "...".
#[must_use]
pub fn truncated(repr: &str) -> String {
    if repr.len() <= 50 {
        return repr.to_owned();
    }
    let (head, _) = repr.split_at(repr.floor_char_boundary(25));
    let (_, tail) = repr.split_at(repr.ceil_char_boundary(repr.len().saturating_sub(24)));
    format!("{head}...{tail}")
}

#[cfg(test)]
mod tests {
    use super::{float_repr, str_repr};

    #[test]
    #[expect(
        clippy::excessive_precision,
        reason = "the excess digits are the point: repr must round them the way Python does"
    )]
    fn floats_repr_like_python() {
        for (value, expected) in [
            (1e16_f64, "1e+16"),
            (1e15_f64, "1000000000000000.0"),
            (1.5e-5_f64, "1.5e-05"),
            (0.0001_f64, "0.0001"),
            (123_456_789.123_456_789_f64, "123456789.12345679"),
            // 1 / 3.
            (0.333_333_333_333_333_3_f64, "0.3333333333333333"),
            (1e301_f64, "1e+301"),
            (-2.5_f64, "-2.5"),
        ] {
            assert_eq!(float_repr(value), expected);
        }
    }

    #[test]
    fn strings_repr_like_python() {
        assert_eq!(str_repr("it's"), "\"it's\"");
        assert_eq!(str_repr("a\"b'c"), "'a\"b\\'c'");
        assert_eq!(
            str_repr("tab\there\n\x00\x7f\u{80}\u{200b}\u{1F600}\u{d7ff}"),
            "'tab\\there\\n\\x00\\x7f\\x80\\u200b\u{1F600}\\ud7ff'"
        );
    }
}
