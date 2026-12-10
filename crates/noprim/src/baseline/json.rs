//! Reading a baseline document the way `_Document.model_validate_json` does, and
//! writing one the way `json.dumps(document, indent=2)` does.
//!
//! pydantic parses with jiter, which is laxer than `serde_json` in ways a hand-edited
//! file can reach (`NaN`, `Infinity`, integers of any size), and validates in lax
//! mode, where a version may be `2.0`, `"2"` or `true`. Both are reproduced here
//! rather than approximated, since the difference decides between "not a valid
//! noprim baseline" and "unsupported baseline version".
use crate::model::{
    AnnotationText, BaselineKey, Filename, Qualname, RuleCode, Surface, SurfaceKey,
};
use core::fmt;
use core::fmt::Write as _;
use core::str::from_utf8;
use indexmap::IndexMap;

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Bool(bool),
    /// An integer literal: optional `-`, then digits.
    Int(String),
    Float(f64),
    Str(String),
    Array(Vec<Self>),
    /// Every pair, duplicates included, in document order.
    Object(Vec<(String, Self)>),
}

/// A cursor over the document: what is left to parse, and how deeply nested it is.
struct Parser<'doc> {
    rest: &'doc str,
    depth: usize,
}

/// jiter's recursion limit, counting the document's own object: pydantic accepts 200
/// arrays nested inside it and rejects 201.
const MAX_DEPTH: usize = 201;

impl<'doc> Parser<'doc> {
    fn skip_whitespace(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }

    const fn peek(&self) -> Option<u8> {
        self.rest.as_bytes().first().copied()
    }

    /// Consumes the next character, if there is one.
    fn next_char(&mut self) -> Option<char> {
        let mut chars = self.rest.chars();
        let character = chars.next();
        self.rest = chars.as_str();
        character
    }

    fn literal(&mut self, word: &str) -> Option<()> {
        self.rest = self.rest.strip_prefix(word)?;
        Some(())
    }

    /// Consumes `count` bytes, all of which have been checked to be ASCII.
    fn take(&mut self, count: usize) -> Option<&'doc str> {
        let (taken, after) = self.rest.split_at_checked(count)?;
        self.rest = after;
        Some(taken)
    }

    fn value(&mut self) -> Option<Value> {
        self.skip_whitespace();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Value::Str),
            b't' => self.literal("true").map(|()| Value::Bool(true)),
            b'f' => self.literal("false").map(|()| Value::Bool(false)),
            b'n' => self.literal("null").map(|()| Value::Null),
            b'N' => self.literal("NaN").map(|()| Value::Float(f64::NAN)),
            b'I' => self
                .literal("Infinity")
                .map(|()| Value::Float(f64::INFINITY)),
            b'-' if self.rest.starts_with("-Infinity") => self
                .literal("-Infinity")
                .map(|()| Value::Float(f64::NEG_INFINITY)),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<()> {
        self.depth = self.depth.strict_add(1);
        (self.depth <= MAX_DEPTH).then_some(())
    }

    /// Consumes a closing bracket and leaves its level of nesting.
    fn close(&mut self) {
        let _bracket = self.next_char();
        self.depth = self.depth.strict_sub(1);
    }

    fn object(&mut self) -> Option<Value> {
        self.nested()?;
        let _brace = self.next_char();
        let mut pairs = Vec::new();
        self.skip_whitespace();
        if self.peek()? == b'}' {
            self.close();
            return Some(Value::Object(pairs));
        }
        loop {
            self.skip_whitespace();
            if self.peek()? != b'"' {
                return None;
            }
            let key = self.string()?;
            self.skip_whitespace();
            if self.peek()? != b':' {
                return None;
            }
            let _colon = self.next_char();
            let value = self.value()?;
            pairs.push((key, value));
            self.skip_whitespace();
            match self.peek()? {
                b',' => {
                    let _comma = self.next_char();
                }
                b'}' => {
                    self.close();
                    return Some(Value::Object(pairs));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self) -> Option<Value> {
        self.nested()?;
        let _bracket = self.next_char();
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek()? == b']' {
            self.close();
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_whitespace();
            match self.peek()? {
                b',' => {
                    let _comma = self.next_char();
                }
                b']' => {
                    self.close();
                    return Some(Value::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.rest.get(..4)?;
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let _digits = self.take(4)?;
        u32::from_str_radix(digits, 16).ok()
    }

    /// The character a `\u` escape spells, pairing surrogates as JSON does.
    fn unicode_escape(&mut self) -> Option<char> {
        let first = self.hex4()?;
        let code = match first {
            0xd800..=0xdbff => {
                self.literal("\\u")?;
                let second = self.hex4()?;
                if !(0xdc00..=0xdfff).contains(&second) {
                    return None;
                }
                first
                    .strict_sub(0xd800)
                    .strict_mul(0x400)
                    .strict_add(second.strict_sub(0xdc00))
                    .strict_add(0x10000)
            }
            0xdc00..=0xdfff => return None,
            code => code,
        };
        char::from_u32(code)
    }

    /// The character the escape after a backslash spells.
    fn escape(&mut self) -> Option<char> {
        match self.next_char()? {
            '"' => Some('"'),
            '\\' => Some('\\'),
            '/' => Some('/'),
            'b' => Some('\x08'),
            'f' => Some('\x0c'),
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'u' => self.unicode_escape(),
            _ => None,
        }
    }

    fn string(&mut self) -> Option<String> {
        let _quote = self.next_char();
        let mut out = String::new();
        loop {
            match self.next_char()? {
                '"' => return Some(out),
                '\\' => out.push(self.escape()?),
                '\u{0}'..='\u{1f}' => return None,
                character => out.push(character),
            }
        }
    }

    /// Consumes a run of ASCII digits, possibly empty.
    fn digits(&mut self) -> &'doc str {
        let count = self.rest.bytes().take_while(u8::is_ascii_digit).count();
        self.take(count).unwrap_or_default()
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.rest;
        if self.peek() == Some(b'-') {
            let _minus = self.next_char();
        }
        let integral = self.digits();
        if integral.is_empty() || (integral.starts_with('0') && integral.len() > 1) {
            return None;
        }
        let fraction = self.peek() == Some(b'.');
        if fraction {
            let _point = self.next_char();
            if self.digits().is_empty() {
                return None;
            }
        }
        let exponent = matches!(self.peek(), Some(b'e' | b'E'));
        if exponent {
            let _marker = self.next_char();
            if let Some(b'+' | b'-') = self.peek() {
                let _sign = self.next_char();
            }
            if self.digits().is_empty() {
                return None;
            }
        }
        let spelled = start.get(..start.len().strict_sub(self.rest.len()))?;
        if fraction || exponent {
            spelled.parse::<f64>().ok().map(Value::Float)
        } else {
            Some(Value::Int(spelled.to_owned()))
        }
    }
}

fn parse(bytes: &[u8]) -> Option<Value> {
    let mut parser = Parser {
        rest: from_utf8(bytes).ok()?,
        depth: 0,
    };
    let value = parser.value()?;
    parser.skip_whitespace();
    parser.rest.is_empty().then_some(value)
}

/// A validated integer, kept as text so a version of any size prints as Python would.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version(String);

impl Version {
    /// The version this noprim writes.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.0 == "2"
    }

    /// Below the current version.
    #[must_use]
    pub fn is_outdated(&self) -> bool {
        self.0.starts_with('-') || self.0 == "0" || self.0 == "1"
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Sign and digits, without leading zeros, `-0` folded into `0`.
fn canonical(negative: bool, digits: &str) -> Version {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Version("0".to_owned());
    }
    Version(format!("{}{trimmed}", if negative { "-" } else { "" }))
}

/// Python's `int()` grammar over ASCII digits: a sign, then digits with single
/// underscores between them.
fn integer_text(text: &str) -> Option<Version> {
    let (negative, unsigned) = text
        .strip_prefix('-')
        .map(|rest| (true, rest))
        .or_else(|| text.strip_prefix('+').map(|rest| (false, rest)))
        .unwrap_or((false, text));
    if unsigned.is_empty()
        || unsigned.starts_with('_')
        || unsigned.ends_with('_')
        || unsigned.contains("__")
    {
        return None;
    }
    if !unsigned
        .bytes()
        .all(|byte| byte.is_ascii_digit() || byte == b'_')
    {
        return None;
    }
    let digits: String = unsigned
        .chars()
        .filter(|character| *character != '_')
        .collect();
    if digits.len() > 4300 {
        return None;
    }
    Some(canonical(negative, &digits))
}

/// pydantic's lax `int` from a whole float below 2**63 in magnitude, which no i64
/// reaches; printed exactly, as `int(number)` would.
fn float_int(number: f64) -> Option<Version> {
    if !number.is_finite() || number.fract() != 0.0_f64 || number.abs() >= 2.0_f64.powi(63) {
        return None;
    }
    Some(canonical(
        number.is_sign_negative(),
        &format!("{:.0}", number.abs()),
    ))
}

/// pydantic's lax `int` from a JSON value.
fn as_int(value: &Value) -> Option<Version> {
    match value {
        Value::Int(spelled) => {
            let (negative, digits) = spelled
                .strip_prefix('-')
                .map_or((false, spelled.as_str()), |digits| (true, digits));
            Some(canonical(negative, digits))
        }
        Value::Float(number) => float_int(*number),
        Value::Bool(flag) => Some(Version(if *flag { "1" } else { "0" }.to_owned())),
        Value::Str(text) => {
            let trimmed = text.trim();
            if let Some(version) = integer_text(trimmed) {
                return Some(version);
            }
            let (whole, fraction) = trimmed.split_once('.')?;
            if fraction.is_empty() || !fraction.bytes().all(|byte| byte == b'0') {
                return None;
            }
            integer_text(whole)
        }
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// A model field: the last pair with that key, as pydantic looks it up.
fn field<'pairs>(pairs: &'pairs [(String, Value)], name: &str) -> Option<&'pairs Value> {
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Str(text) => Some(text.clone()),
        Value::Null
        | Value::Bool(_)
        | Value::Int(_)
        | Value::Float(_)
        | Value::Array(_)
        | Value::Object(_) => None,
    }
}

/// A baseline document: its version and every key it records, file by file.
#[derive(Debug)]
pub struct Document {
    /// The document's `version`, as pydantic validates it.
    pub version: Version,
    /// The keys, in document order with later duplicate files replacing earlier ones.
    pub keys: Vec<BaselineKey>,
}

/// The keys one file's entries record; `None` where pydantic raises.
fn file_keys(filename: &str, entries: &Value) -> Option<Vec<BaselineKey>> {
    let Value::Array(items) = entries else {
        return None;
    };
    let mut keys = Vec::new();
    for item in items {
        let Value::Object(entry) = item else {
            return None;
        };
        let code = string(field(entry, "code"))?;
        let surface = Surface::parse(&string(field(entry, "surface"))?)?;
        let qualname = string(field(entry, "qualname"))?;
        let annotation = string(field(entry, "annotation"))?;
        keys.push(BaselineKey {
            filename: Filename(filename.to_owned()),
            qualname: Qualname(qualname),
            surface: SurfaceKey(surface),
            annotation: AnnotationText(annotation),
            code: RuleCode(code),
        });
    }
    Some(keys)
}

/// `_Document.model_validate_json(bytes)`: None where pydantic raises.
#[must_use]
pub fn read_document(bytes: &[u8]) -> Option<Document> {
    let Value::Object(top) = parse(bytes)? else {
        return None;
    };
    let version = as_int(field(&top, "version")?)?;
    let Value::Object(files) = field(&top, "files")? else {
        return None;
    };
    // A dict validates every pair, and a later duplicate replaces an earlier one.
    let mut by_file: IndexMap<String, Vec<BaselineKey>> = IndexMap::new();
    for (filename, entries) in files {
        let keys = file_keys(filename, entries)?;
        let _replaced = by_file.insert(filename.clone(), keys);
    }
    Some(Document {
        version,
        keys: by_file.into_values().flatten().collect(),
    })
}

/// `json.dumps(text)` with `ensure_ascii=True`.
fn quoted(text: &str) -> String {
    // A capacity hint only, so saturating changes nothing.
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(character),
            _ => {
                let mut units = [0_u16; 2];
                for unit in character.encode_utf16(&mut units) {
                    write!(out, "\\u{unit:04x}").unwrap_or_default();
                }
            }
        }
    }
    out.push('"');
    out
}

/// `_Serialised.of(baseline)`: `keys` must be sorted.
pub fn serialise<'key, Keys>(keys: Keys) -> String
where
    Keys: IntoIterator<Item = &'key BaselineKey>,
{
    let mut groups: Vec<(&str, Vec<&BaselineKey>)> = Vec::new();
    for key in keys {
        if let Some((filename, group)) = groups.last_mut()
            && *filename == key.filename.0
        {
            group.push(key);
        } else {
            groups.push((&key.filename.0, vec![key]));
        }
    }
    groups.sort_by(|left, right| left.0.cmp(right.0));
    let mut out = String::from("{\n  \"version\": 2,\n  \"files\": ");
    if groups.is_empty() {
        out.push_str("{}");
    } else {
        out.push_str("{\n");
        let files: Vec<String> = groups
            .iter()
            .map(|(filename, group)| {
                let entries: Vec<String> = group
                    .iter()
                    .map(|key| {
                        format!(
                            "      {{\n        \"code\": {},\n        \"surface\": {},\n        \"qualname\": {},\n        \"annotation\": {}\n      }}",
                            quoted(&key.code.0),
                            quoted(key.surface.0.as_str()),
                            quoted(&key.qualname.0),
                            quoted(&key.annotation.0),
                        )
                    })
                    .collect();
                format!("    {}: [\n{}\n    ]", quoted(filename), entries.join(",\n"))
            })
            .collect();
        out.push_str(&files.join(",\n"));
        out.push_str("\n  }");
    }
    out.push_str("\n}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(document: &str) -> Option<String> {
        read_document(document.as_bytes()).map(|parsed| parsed.version.to_string())
    }

    #[test]
    fn quotes_like_json_dumps() {
        assert_eq!(
            quoted("a\"b\\c\n\x01\x7f\u{e9}\u{1f600}"),
            "\"a\\\"b\\\\c\\n\\u0001\\u007f\\u00e9\\ud83d\\ude00\""
        );
    }

    #[test]
    fn rejects_lone_surrogates_and_raw_control_characters() {
        assert_eq!(version(r#"{"version":2,"files":{},"x":"\ud800"}"#), None);
        assert_eq!(version("{\"version\":2,\"files\":{\"a\tb\":[]}}"), None);
        assert_eq!(
            version(r#"{"version":2,"files":{"a\u0000b":[]}}"#),
            Some("2".into())
        );
    }

    #[test]
    fn nests_as_deep_as_jiter_does() {
        let nested = |n: usize| {
            format!(
                "{{\"version\":2,\"files\":{{}},\"x\":{}{}}}",
                "[".repeat(n),
                "]".repeat(n)
            )
        };
        assert_eq!(version(&nested(200)), Some("2".into()));
        assert_eq!(version(&nested(201)), None);
    }

    #[test]
    fn accepts_what_jiter_accepts() {
        assert_eq!(
            version(r#"{"version":2,"files":{},"x":NaN}"#),
            Some("2".into())
        );
        assert_eq!(
            version(r#"{"version":2,"files":{},"x":-Infinity}"#),
            Some("2".into())
        );
        assert_eq!(
            version(r#"{"version":2,"files":{},"x":1e400}"#),
            Some("2".into())
        );
        assert_eq!(version(r#"{"version":2,"files":{},"x":-NaN}"#), None);
        assert_eq!(version(r#"{"version":2,"files":{},"x":+1}"#), None);
        assert_eq!(version("\u{feff}{\"version\":2,\"files\":{}}"), None);
        assert_eq!(version("{\"version\":2,\"files\":{}}\x0c"), None);
    }
}
