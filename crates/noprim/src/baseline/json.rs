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

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Bool(bool),
    /// An integer literal: optional `-`, then digits.
    Int(String),
    Float(f64),
    Str(String),
    Array(Vec<Value>),
    /// Every pair, duplicates included, in document order.
    Object(Vec<(String, Value)>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    at: usize,
    depth: usize,
}

/// jiter's recursion limit, counting the document's own object: pydantic accepts 200
/// arrays nested inside it and rejects 201.
const MAX_DEPTH: usize = 201;

impl<'a> Parser<'a> {
    fn skip_whitespace(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn literal(&mut self, word: &str) -> Option<()> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Some(())
        } else {
            None
        }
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
            b'-' if self.text[self.at..].starts_with("-Infinity") => {
                self.at += "-Infinity".len();
                Some(Value::Float(f64::NEG_INFINITY))
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<()> {
        self.depth += 1;
        (self.depth <= MAX_DEPTH).then_some(())
    }

    fn object(&mut self) -> Option<Value> {
        self.nested()?;
        self.at += 1;
        let mut pairs = Vec::new();
        self.skip_whitespace();
        if self.peek()? == b'}' {
            self.at += 1;
            self.depth -= 1;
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
            self.at += 1;
            let value = self.value()?;
            pairs.push((key, value));
            self.skip_whitespace();
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    self.depth -= 1;
                    return Some(Value::Object(pairs));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self) -> Option<Value> {
        self.nested()?;
        self.at += 1;
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek()? == b']' {
            self.at += 1;
            self.depth -= 1;
            return Some(Value::Array(items));
        }
        loop {
            items.push(self.value()?);
            self.skip_whitespace();
            match self.peek()? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    self.depth -= 1;
                    return Some(Value::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.at += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let c = self.text[self.at..].chars().next()?;
            self.at += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => {
                    let escape = self.peek()?;
                    self.at += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = match first {
                                0xd800..=0xdbff => {
                                    if !self.text[self.at..].starts_with("\\u") {
                                        return None;
                                    }
                                    self.at += 2;
                                    let second = self.hex4()?;
                                    if !(0xdc00..=0xdfff).contains(&second) {
                                        return None;
                                    }
                                    0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                                }
                                0xdc00..=0xdfff => return None,
                                code => code,
                            };
                            out.push(char::from_u32(code)?);
                        }
                        _ => return None,
                    }
                }
                c if (c as u32) < 0x20 => return None,
                c => out.push(c),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while let Some(b'0'..=b'9') = self.peek() {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        let integral = self.at;
        if self.digits() == 0 {
            return None;
        }
        if self.bytes[integral] == b'0' && self.at - integral > 1 {
            return None;
        }
        let mut float = false;
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return None;
            }
            float = true;
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.at += 1;
            if let Some(b'+' | b'-') = self.peek() {
                self.at += 1;
            }
            if self.digits() == 0 {
                return None;
            }
            float = true;
        }
        let spelled = &self.text[start..self.at];
        if float {
            spelled.parse::<f64>().ok().map(Value::Float)
        } else {
            Some(Value::Int(spelled.to_string()))
        }
    }
}

fn parse(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut parser = Parser {
        bytes,
        text,
        at: 0,
        depth: 0,
    };
    let value = parser.value()?;
    parser.skip_whitespace();
    (parser.at == bytes.len()).then_some(value)
}

/// A validated integer, kept as text so a version of any size prints as Python would.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Version(String);

impl Version {
    pub(crate) fn is_current(&self) -> bool {
        self.0 == "2"
    }

    /// Below the current version.
    pub(crate) fn is_outdated(&self) -> bool {
        self.0.starts_with('-') || self.0 == "0" || self.0 == "1"
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Sign and digits, without leading zeros, `-0` folded into `0`.
fn canonical(negative: bool, digits: &str) -> Version {
    let trimmed = digits.trim_start_matches('0');
    if trimmed.is_empty() {
        return Version("0".to_string());
    }
    Version(format!("{}{trimmed}", if negative { "-" } else { "" }))
}

/// Python's `int()` grammar over ASCII digits: a sign, then digits with single
/// underscores between them.
fn integer_text(text: &str) -> Option<Version> {
    let (negative, unsigned) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    if unsigned.is_empty()
        || unsigned.starts_with('_')
        || unsigned.ends_with('_')
        || unsigned.contains("__")
    {
        return None;
    }
    if !unsigned.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return None;
    }
    let digits: String = unsigned.chars().filter(|c| *c != '_').collect();
    if digits.len() > 4300 {
        return None;
    }
    Some(canonical(negative, &digits))
}

/// pydantic's lax `int` from a JSON value.
fn as_int(value: &Value) -> Option<Version> {
    match value {
        Value::Int(spelled) => {
            let (negative, digits) = match spelled.strip_prefix('-') {
                Some(digits) => (true, digits),
                None => (false, spelled.as_str()),
            };
            Some(canonical(negative, digits))
        }
        Value::Float(number) => {
            // 2**63, which no i64 reaches.
            let limit = 9_223_372_036_854_775_808.0_f64;
            if !number.is_finite() || number.fract() != 0.0 || *number >= limit || *number <= -limit
            {
                return None;
            }
            Some(Version((*number as i64).to_string()))
        }
        Value::Bool(flag) => Some(Version(if *flag { "1" } else { "0" }.to_string())),
        Value::Str(text) => {
            let text = text.trim();
            if let Some(version) = integer_text(text) {
                return Some(version);
            }
            let (whole, fraction) = text.split_once('.')?;
            if fraction.is_empty() || !fraction.bytes().all(|b| b == b'0') {
                return None;
            }
            integer_text(whole)
        }
        _ => None,
    }
}

/// A model field: the last pair with that key, as pydantic looks it up.
fn field<'v>(pairs: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
    pairs
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

fn string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    }
}

pub(crate) struct Document {
    pub(crate) version: Version,
    pub(crate) keys: Vec<BaselineKey>,
}

/// `_Document.model_validate_json(bytes)`: None where pydantic raises.
pub(crate) fn read_document(bytes: &[u8]) -> Option<Document> {
    let Value::Object(top) = parse(bytes)? else {
        return None;
    };
    let version = as_int(field(&top, "version")?)?;
    let Value::Object(files) = field(&top, "files")? else {
        return None;
    };
    // A dict validates every pair, and a later duplicate replaces an earlier one.
    let mut by_file: indexmap::IndexMap<String, Vec<BaselineKey>> = indexmap::IndexMap::new();
    for (filename, entries) in files {
        let Value::Array(entries) = entries else {
            return None;
        };
        let mut keys = Vec::new();
        for entry in entries {
            let Value::Object(entry) = entry else {
                return None;
            };
            let code = string(field(entry, "code"))?;
            let surface = Surface::parse(&string(field(entry, "surface"))?)?;
            let qualname = string(field(entry, "qualname"))?;
            let annotation = string(field(entry, "annotation"))?;
            keys.push(BaselineKey {
                filename: Filename(filename.clone()),
                qualname: Qualname(qualname),
                surface: SurfaceKey(surface),
                annotation: AnnotationText(annotation),
                code: RuleCode(code),
            });
        }
        by_file.insert(filename.clone(), keys);
    }
    Some(Document {
        version,
        keys: by_file.into_values().flatten().collect(),
    })
}

/// `json.dumps(text)` with `ensure_ascii=True`.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// `_Serialised.of(baseline)`: `keys` must be sorted.
pub(crate) fn serialise<'k>(keys: impl IntoIterator<Item = &'k BaselineKey>) -> String {
    let mut groups: Vec<(&str, Vec<&BaselineKey>)> = Vec::new();
    for key in keys {
        match groups.last_mut() {
            Some((filename, group)) if *filename == key.filename.0 => group.push(key),
            _ => groups.push((&key.filename.0, vec![key])),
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
            .map(|(filename, keys)| {
                let entries: Vec<String> = keys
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
        read_document(document.as_bytes()).map(|document| document.version.to_string())
    }

    #[test]
    fn quotes_like_json_dumps() {
        assert_eq!(
            quoted("a\"b\\c\n\x01\x7fé\u{1f600}"),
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
