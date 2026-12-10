//! Python values as a parsed TOML document or a CLI override holds them, and their
//! `repr`, which pydantic quotes in every validation error.
use super::printable::NON_PRINTABLE;
use crate::model::Preset;

/// A UTC offset in seconds, as `datetime.timezone` holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Offset(pub i32);

#[derive(Clone, Debug, PartialEq)]
pub enum PyValue {
    None,
    Bool(bool),
    /// Arbitrary precision, kept as Python's decimal `repr` ("-12", "0").
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<PyValue>),
    Tuple(Vec<PyValue>),
    /// Insertion-ordered, as a Python dict.
    Dict(Vec<(String, PyValue)>),
    Date {
        year: u32,
        month: u32,
        day: u32,
    },
    DateTime {
        year: u32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
        micros: u32,
        tz: Option<Offset>,
    },
    Time {
        hour: u32,
        minute: u32,
        second: u32,
        micros: u32,
    },
    /// A `Preset` member, as Typer hands it over.
    Preset(Preset),
}

impl PyValue {
    pub fn int(value: i64) -> PyValue {
        PyValue::Int(value.to_string())
    }

    /// `type(value).__name__`.
    pub fn type_name(&self) -> &'static str {
        match self {
            PyValue::None => "NoneType",
            PyValue::Bool(_) => "bool",
            PyValue::Int(_) => "int",
            PyValue::Float(_) => "float",
            PyValue::Str(_) => "str",
            PyValue::List(_) => "list",
            PyValue::Tuple(_) => "tuple",
            PyValue::Dict(_) => "dict",
            PyValue::Date { .. } => "date",
            PyValue::DateTime { .. } => "datetime",
            PyValue::Time { .. } => "time",
            PyValue::Preset(_) => "Preset",
        }
    }

    /// `repr(value)`.
    pub fn repr(&self) -> String {
        let mut out = String::new();
        self.write_repr(&mut out);
        out
    }

    fn write_repr(&self, out: &mut String) {
        match self {
            PyValue::None => out.push_str("None"),
            PyValue::Bool(true) => out.push_str("True"),
            PyValue::Bool(false) => out.push_str("False"),
            PyValue::Int(digits) => out.push_str(digits),
            PyValue::Float(value) => out.push_str(&float_repr(*value)),
            PyValue::Str(text) => out.push_str(&str_repr(text)),
            PyValue::List(items) => {
                out.push('[');
                write_items(items, out);
                out.push(']');
            }
            PyValue::Tuple(items) => {
                out.push('(');
                write_items(items, out);
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            PyValue::Dict(entries) => {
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
            PyValue::Date { year, month, day } => {
                out.push_str(&format!("datetime.date({year}, {month}, {day})"));
            }
            PyValue::DateTime {
                year,
                month,
                day,
                hour,
                minute,
                second,
                micros,
                tz,
            } => {
                out.push_str(&format!(
                    "datetime.datetime({year}, {month}, {day}, {hour}, {minute}"
                ));
                write_seconds(*second, *micros, out);
                if let Some(offset) = tz {
                    out.push_str(", tzinfo=");
                    out.push_str(&timezone_repr(*offset));
                }
                out.push(')');
            }
            PyValue::Time {
                hour,
                minute,
                second,
                micros,
            } => {
                out.push_str(&format!("datetime.time({hour}, {minute}"));
                write_seconds(*second, *micros, out);
                out.push(')');
            }
            PyValue::Preset(preset) => {
                let member = match preset {
                    Preset::Core => "CORE",
                    Preset::All => "ALL",
                };
                out.push_str(&format!("<Preset.{member}: '{}'>", preset.as_str()));
            }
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

fn write_seconds(second: u32, micros: u32, out: &mut String) {
    if micros != 0 {
        out.push_str(&format!(", {second}, {micros}"));
    } else if second != 0 {
        out.push_str(&format!(", {second}"));
    }
}

fn timezone_repr(offset: Offset) -> String {
    if offset.0 == 0 {
        return "datetime.timezone.utc".to_string();
    }
    let delta = if offset.0 > 0 {
        format!("datetime.timedelta(seconds={})", offset.0)
    } else {
        let days = offset.0.div_euclid(86400);
        let seconds = offset.0.rem_euclid(86400);
        if seconds == 0 {
            format!("datetime.timedelta(days={days})")
        } else {
            format!("datetime.timedelta(days={days}, seconds={seconds})")
        }
    };
    format!("datetime.timezone({delta})")
}

fn is_printable(c: char) -> bool {
    let code = c as u32;
    NON_PRINTABLE
        .binary_search_by(|&(low, high)| {
            if high < code {
                std::cmp::Ordering::Less
            } else if low > code {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_err()
}

/// `repr(text)` for a `str`.
pub fn str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if (c as u32) < 0x7f => out.push(c),
            c if is_printable(c) => out.push(c),
            c if (c as u32) <= 0xff => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) <= 0xffff => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

/// `repr(value)` for a `float`: the shortest round-tripping digits, in fixed
/// notation for exponents in [-4, 16) and scientific otherwise.
pub fn float_repr(value: f64) -> String {
    if value.is_nan() {
        return "nan".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }
    let sci = format!("{:e}", value.abs());
    let (mantissa, exponent) = sci.split_once('e').expect("LowerExp has an exponent");
    let exponent: i32 = exponent.parse().expect("exponent is an integer");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let sign = if value < 0.0 { "-" } else { "" };
    // Python's decpt: the value is 0.DIGITS * 10**decpt.
    let decpt = exponent + 1;
    let body = if -4 < decpt && decpt <= 16 {
        if decpt <= 0 {
            format!("0.{}{}", "0".repeat((-decpt) as usize), digits)
        } else if decpt as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(decpt as usize - digits.len()))
        } else {
            let (whole, fraction) = digits.split_at(decpt as usize);
            format!("{whole}.{fraction}")
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let mantissa = if rest.is_empty() {
            first.to_string()
        } else {
            format!("{first}.{rest}")
        };
        let exp_sign = if exponent < 0 { '-' } else { '+' };
        format!("{mantissa}e{exp_sign}{:02}", exponent.abs())
    };
    format!("{sign}{body}")
}

/// pydantic-core's `input_value` rendering: a repr over 50 bytes keeps at most its
/// first 25 and last 24 bytes, cut at character boundaries, around "...".
pub fn truncated(repr: &str) -> String {
    if repr.len() <= 50 {
        return repr.to_string();
    }
    let mut head = 25;
    while !repr.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = repr.len() - 24;
    while !repr.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}...{}", &repr[..head], &repr[tail..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // The excess digits are the point: repr must round them the way Python does.
    #[allow(clippy::excessive_precision)]
    fn floats_repr_like_python() {
        for (value, expected) in [
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (1.5e-5, "1.5e-05"),
            (0.0001, "0.0001"),
            (123456789.123456789, "123456789.12345679"),
            (1.0 / 3.0, "0.3333333333333333"),
            (1e301, "1e+301"),
            (-2.5, "-2.5"),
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
