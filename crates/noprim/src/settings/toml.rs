//! A line-for-line port of CPython 3.13's `tomllib._parser`, so a malformed config
//! fails with the same `TOMLDecodeError` text ("Invalid value (at line 2, column 9)")
//! and a well-formed one yields the same Python values, in the same order.
use super::pyrepr::{str_repr, Offset, PyValue};
use std::collections::{HashMap, HashSet};

type Key = Vec<String>;
type Parsed<T> = Result<(usize, T), String>;

/// `tomllib.loads(text)`; Err is `str(TOMLDecodeError)`.
pub fn loads(text: &str) -> Result<PyValue, String> {
    let src: Vec<char> = text.replace("\r\n", "\n").chars().collect();
    Parser { src: &src }.document()
}

const FROZEN: u8 = 1;
const EXPLICIT_NEST: u8 = 2;

#[derive(Default)]
struct FlagNode {
    flags: u8,
    recursive: u8,
    nested: HashMap<String, FlagNode>,
}

#[derive(Default)]
struct Flags {
    root: HashMap<String, FlagNode>,
    pending: HashSet<(Key, u8)>,
}

impl Flags {
    fn add_pending(&mut self, key: Key, flag: u8) {
        self.pending.insert((key, flag));
    }

    fn finalize_pending(&mut self) {
        for (key, flag) in std::mem::take(&mut self.pending) {
            self.set(&key, flag, false);
        }
    }

    fn unset_all(&mut self, key: &[String]) {
        let mut cont = &mut self.root;
        for k in &key[..key.len() - 1] {
            match cont.get_mut(k) {
                Some(node) => cont = &mut node.nested,
                None => return,
            }
        }
        cont.remove(&key[key.len() - 1]);
    }

    fn set(&mut self, key: &[String], flag: u8, recursive: bool) {
        let mut cont = &mut self.root;
        for k in &key[..key.len() - 1] {
            cont = &mut cont.entry(k.clone()).or_default().nested;
        }
        let node = cont.entry(key[key.len() - 1].clone()).or_default();
        if recursive {
            node.recursive |= flag;
        } else {
            node.flags |= flag;
        }
    }

    fn is(&self, key: &[String], flag: u8) -> bool {
        if key.is_empty() {
            return false;
        }
        let mut cont = &self.root;
        for k in &key[..key.len() - 1] {
            let Some(inner) = cont.get(k) else {
                return false;
            };
            if inner.recursive & flag != 0 {
                return true;
            }
            cont = &inner.nested;
        }
        match cont.get(&key[key.len() - 1]) {
            Some(node) => (node.flags | node.recursive) & flag != 0,
            None => false,
        }
    }
}

fn entries(value: &mut PyValue) -> Option<&mut Vec<(String, PyValue)>> {
    match value {
        PyValue::Dict(entries) => Some(entries),
        _ => None,
    }
}

fn lookup<'a>(entries: &'a mut [(String, PyValue)], key: &str) -> Option<&'a mut PyValue> {
    entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn contains(entries: &[(String, PyValue)], key: &str) -> bool {
    entries.iter().any(|(k, _)| k == key)
}

/// `NestedDict.get_or_create_nest`; Err is the KeyError.
fn get_or_create_nest<'a>(
    root: &'a mut PyValue,
    key: &[String],
    access_lists: bool,
) -> Result<&'a mut Vec<(String, PyValue)>, ()> {
    let mut cont: &mut PyValue = root;
    for k in key {
        let dict = entries(cont).ok_or(())?;
        if !contains(dict, k) {
            dict.push((k.clone(), PyValue::Dict(Vec::new())));
        }
        cont = lookup(dict, k).expect("just ensured");
        if access_lists {
            if let PyValue::List(items) = cont {
                // An empty list here is an IndexError in Python; tomllib's flags keep
                // it from arising.
                cont = items.last_mut().ok_or(())?;
            }
        }
        if !matches!(cont, PyValue::Dict(_)) {
            return Err(());
        }
    }
    entries(cont).ok_or(())
}

fn append_nest_to_list(root: &mut PyValue, key: &[String]) -> Result<(), ()> {
    let cont = get_or_create_nest(root, &key[..key.len() - 1], true)?;
    let last = &key[key.len() - 1];
    match lookup(cont, last) {
        Some(PyValue::List(items)) => {
            items.push(PyValue::Dict(Vec::new()));
            Ok(())
        }
        Some(_) => Err(()),
        None => {
            cont.push((last.clone(), PyValue::List(vec![PyValue::Dict(Vec::new())])));
            Ok(())
        }
    }
}

fn key_repr(key: &[String]) -> String {
    let items: Vec<String> = key.iter().map(|k| str_repr(k)).collect();
    if items.len() == 1 {
        format!("({},)", items[0])
    } else {
        format!("({})", items.join(", "))
    }
}

fn is_ascii_ctrl(c: char) -> bool {
    (c as u32) < 32 || c as u32 == 127
}

fn illegal_basic(c: char) -> bool {
    is_ascii_ctrl(c) && c != '\t'
}

fn illegal_multiline(c: char) -> bool {
    is_ascii_ctrl(c) && c != '\t' && c != '\n'
}

fn is_ws(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn is_ws_or_newline(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\n'
}

fn is_bare_key(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

struct Parser<'a> {
    src: &'a [char],
}

impl Parser<'_> {
    fn at(&self, pos: usize) -> Option<char> {
        self.src.get(pos).copied()
    }

    fn starts_with(&self, pos: usize, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.at(pos + i) == Some(c))
    }

    fn find(&self, pos: usize, text: &str) -> Option<usize> {
        let needle: Vec<char> = text.chars().collect();
        if pos > self.src.len() {
            return None;
        }
        (pos..=self.src.len().saturating_sub(needle.len()))
            .find(|&i| self.src[i..].starts_with(&needle))
    }

    fn err(&self, pos: usize, msg: &str) -> String {
        let coord = if pos >= self.src.len() {
            "end of document".to_string()
        } else {
            let line = self.src[..pos].iter().filter(|c| **c == '\n').count() + 1;
            let column = if line == 1 {
                pos + 1
            } else {
                let last = self.src[..pos]
                    .iter()
                    .rposition(|c| *c == '\n')
                    .expect("line > 1");
                pos - last
            };
            format!("line {line}, column {column}")
        };
        format!("{msg} (at {coord})")
    }

    fn skip_chars(&self, mut pos: usize, chars: fn(char) -> bool) -> usize {
        while let Some(c) = self.at(pos) {
            if !chars(c) {
                break;
            }
            pos += 1;
        }
        pos
    }

    fn skip_until(
        &self,
        mut pos: usize,
        expect: &str,
        error_on: fn(char) -> bool,
        error_on_eof: bool,
    ) -> Result<usize, String> {
        let new_pos = match self.find(pos, expect) {
            Some(found) => found,
            None => {
                if error_on_eof {
                    return Err(self.err(self.src.len(), &format!("Expected {}", str_repr(expect))));
                }
                self.src.len()
            }
        };
        if self.src[pos..new_pos].iter().any(|c| error_on(*c)) {
            while !error_on(self.src[pos]) {
                pos += 1;
            }
            let found = self.src[pos].to_string();
            return Err(self.err(
                pos,
                &format!("Found invalid character {}", str_repr(&found)),
            ));
        }
        Ok(new_pos)
    }

    fn skip_comment(&self, pos: usize) -> Result<usize, String> {
        if self.at(pos) == Some('#') {
            return self.skip_until(pos + 1, "\n", illegal_basic, false);
        }
        Ok(pos)
    }

    fn skip_comments_and_array_ws(&self, mut pos: usize) -> Result<usize, String> {
        loop {
            let before = pos;
            pos = self.skip_chars(pos, is_ws_or_newline);
            pos = self.skip_comment(pos)?;
            if pos == before {
                return Ok(pos);
            }
        }
    }

    fn document(&self) -> Result<PyValue, String> {
        let mut data = PyValue::Dict(Vec::new());
        let mut flags = Flags::default();
        let mut header: Key = Vec::new();
        let mut pos = 0;
        loop {
            pos = self.skip_chars(pos, is_ws);
            let Some(c) = self.at(pos) else { break };
            if c == '\n' {
                pos += 1;
                continue;
            }
            if is_bare_key(c) || c == '"' || c == '\'' {
                pos = self.key_value_rule(pos, &mut data, &mut flags, &header)?;
                pos = self.skip_chars(pos, is_ws);
            } else if c == '[' {
                let second = self.at(pos + 1);
                flags.finalize_pending();
                let (new_pos, new_header) = if second == Some('[') {
                    self.create_list_rule(pos, &mut data, &mut flags)?
                } else {
                    self.create_dict_rule(pos, &mut data, &mut flags)?
                };
                pos = self.skip_chars(new_pos, is_ws);
                header = new_header;
            } else if c != '#' {
                return Err(self.err(pos, "Invalid statement"));
            }
            pos = self.skip_comment(pos)?;
            let Some(c) = self.at(pos) else { break };
            if c != '\n' {
                return Err(self.err(pos, "Expected newline or end of document after a statement"));
            }
            pos += 1;
        }
        Ok(data)
    }

    fn create_dict_rule(&self, pos: usize, data: &mut PyValue, flags: &mut Flags) -> Parsed<Key> {
        let pos = self.skip_chars(pos + 1, is_ws);
        let (pos, key) = self.parse_key(pos)?;
        if flags.is(&key, EXPLICIT_NEST) || flags.is(&key, FROZEN) {
            return Err(self.err(pos, &format!("Cannot declare {} twice", key_repr(&key))));
        }
        flags.set(&key, EXPLICIT_NEST, false);
        if get_or_create_nest(data, &key, true).is_err() {
            return Err(self.err(pos, "Cannot overwrite a value"));
        }
        if !self.starts_with(pos, "]") {
            return Err(self.err(pos, "Expected ']' at the end of a table declaration"));
        }
        Ok((pos + 1, key))
    }

    fn create_list_rule(&self, pos: usize, data: &mut PyValue, flags: &mut Flags) -> Parsed<Key> {
        let pos = self.skip_chars(pos + 2, is_ws);
        let (pos, key) = self.parse_key(pos)?;
        if flags.is(&key, FROZEN) {
            return Err(self.err(
                pos,
                &format!("Cannot mutate immutable namespace {}", key_repr(&key)),
            ));
        }
        flags.unset_all(&key);
        flags.set(&key, EXPLICIT_NEST, false);
        if append_nest_to_list(data, &key).is_err() {
            return Err(self.err(pos, "Cannot overwrite a value"));
        }
        if !self.starts_with(pos, "]]") {
            return Err(self.err(pos, "Expected ']]' at the end of an array declaration"));
        }
        Ok((pos + 2, key))
    }

    fn key_value_rule(
        &self,
        pos: usize,
        data: &mut PyValue,
        flags: &mut Flags,
        header: &Key,
    ) -> Result<usize, String> {
        let (pos, key, value) = self.parse_key_value_pair(pos)?;
        let (key_parent, key_stem) = key.split_at(key.len() - 1);
        let key_stem = &key_stem[0];
        let abs_key_parent: Key = header.iter().chain(key_parent).cloned().collect();
        for i in 1..key.len() {
            let cont_key: Key = header.iter().chain(&key[..i]).cloned().collect();
            if flags.is(&cont_key, EXPLICIT_NEST) {
                return Err(self.err(
                    pos,
                    &format!("Cannot redefine namespace {}", key_repr(&cont_key)),
                ));
            }
            flags.add_pending(cont_key, EXPLICIT_NEST);
        }
        if flags.is(&abs_key_parent, FROZEN) {
            return Err(self.err(
                pos,
                &format!(
                    "Cannot mutate immutable namespace {}",
                    key_repr(&abs_key_parent)
                ),
            ));
        }
        let Ok(nest) = get_or_create_nest(data, &abs_key_parent, true) else {
            return Err(self.err(pos, "Cannot overwrite a value"));
        };
        if contains(nest, key_stem) {
            return Err(self.err(pos, "Cannot overwrite a value"));
        }
        if matches!(value, PyValue::Dict(_) | PyValue::List(_)) {
            let full: Key = header.iter().chain(&key).cloned().collect();
            flags.set(&full, FROZEN, true);
        }
        nest.push((key_stem.clone(), value));
        Ok(pos)
    }

    fn parse_key_value_pair(&self, pos: usize) -> Result<(usize, Key, PyValue), String> {
        let (pos, key) = self.parse_key(pos)?;
        if self.at(pos) != Some('=') {
            return Err(self.err(pos, "Expected '=' after a key in a key/value pair"));
        }
        let pos = self.skip_chars(pos + 1, is_ws);
        let (pos, value) = self.parse_value(pos)?;
        Ok((pos, key, value))
    }

    fn parse_key(&self, pos: usize) -> Parsed<Key> {
        let (mut pos, part) = self.parse_key_part(pos)?;
        let mut key = vec![part];
        pos = self.skip_chars(pos, is_ws);
        while self.at(pos) == Some('.') {
            pos = self.skip_chars(pos + 1, is_ws);
            let (new_pos, part) = self.parse_key_part(pos)?;
            key.push(part);
            pos = self.skip_chars(new_pos, is_ws);
        }
        Ok((pos, key))
    }

    fn parse_key_part(&self, pos: usize) -> Parsed<String> {
        match self.at(pos) {
            Some(c) if is_bare_key(c) => {
                let end = self.skip_chars(pos, is_bare_key);
                Ok((end, self.src[pos..end].iter().collect()))
            }
            Some('\'') => self.parse_literal_str(pos),
            Some('"') => self.parse_basic_str(pos + 1, false),
            _ => Err(self.err(pos, "Invalid initial character for a key part")),
        }
    }

    fn parse_array(&self, pos: usize) -> Parsed<PyValue> {
        let mut array = Vec::new();
        let mut pos = self.skip_comments_and_array_ws(pos + 1)?;
        if self.starts_with(pos, "]") {
            return Ok((pos + 1, PyValue::List(array)));
        }
        loop {
            let (new_pos, value) = self.parse_value(pos)?;
            array.push(value);
            pos = self.skip_comments_and_array_ws(new_pos)?;
            match self.at(pos) {
                Some(']') => return Ok((pos + 1, PyValue::List(array))),
                Some(',') => {}
                _ => return Err(self.err(pos, "Unclosed array")),
            }
            pos = self.skip_comments_and_array_ws(pos + 1)?;
            if self.starts_with(pos, "]") {
                return Ok((pos + 1, PyValue::List(array)));
            }
        }
    }

    fn parse_inline_table(&self, pos: usize) -> Parsed<PyValue> {
        let mut nested = PyValue::Dict(Vec::new());
        let mut flags = Flags::default();
        let mut pos = self.skip_chars(pos + 1, is_ws);
        if self.starts_with(pos, "}") {
            return Ok((pos + 1, nested));
        }
        loop {
            let (new_pos, key, value) = self.parse_key_value_pair(pos)?;
            pos = new_pos;
            let (key_parent, key_stem) = key.split_at(key.len() - 1);
            let key_stem = &key_stem[0];
            if flags.is(&key, FROZEN) {
                return Err(self.err(
                    pos,
                    &format!("Cannot mutate immutable namespace {}", key_repr(&key)),
                ));
            }
            let Ok(nest) = get_or_create_nest(&mut nested, key_parent, false) else {
                return Err(self.err(pos, "Cannot overwrite a value"));
            };
            if contains(nest, key_stem) {
                return Err(self.err(
                    pos,
                    &format!("Duplicate inline table key {}", str_repr(key_stem)),
                ));
            }
            let is_container = matches!(value, PyValue::Dict(_) | PyValue::List(_));
            nest.push((key_stem.clone(), value));
            pos = self.skip_chars(pos, is_ws);
            match self.at(pos) {
                Some('}') => return Ok((pos + 1, nested)),
                Some(',') => {}
                _ => return Err(self.err(pos, "Unclosed inline table")),
            }
            if is_container {
                flags.set(&key, FROZEN, true);
            }
            pos = self.skip_chars(pos + 1, is_ws);
        }
    }

    fn parse_basic_str_escape(&self, pos: usize, multiline: bool) -> Parsed<String> {
        let escape_id: String = self.src[pos..(pos + 2).min(self.src.len())]
            .iter()
            .collect();
        let mut pos = pos + 2;
        if multiline && matches!(escape_id.as_str(), "\\ " | "\\\t" | "\\\n") {
            if escape_id != "\\\n" {
                pos = self.skip_chars(pos, is_ws);
                let Some(c) = self.at(pos) else {
                    return Ok((pos, String::new()));
                };
                if c != '\n' {
                    return Err(self.err(pos, "Unescaped '\\' in a string"));
                }
                pos += 1;
            }
            pos = self.skip_chars(pos, is_ws_or_newline);
            return Ok((pos, String::new()));
        }
        match escape_id.as_str() {
            "\\u" => self.parse_hex_char(pos, 4),
            "\\U" => self.parse_hex_char(pos, 8),
            "\\b" => Ok((pos, "\u{8}".into())),
            "\\t" => Ok((pos, "\t".into())),
            "\\n" => Ok((pos, "\n".into())),
            "\\f" => Ok((pos, "\u{c}".into())),
            "\\r" => Ok((pos, "\r".into())),
            "\\\"" => Ok((pos, "\"".into())),
            "\\\\" => Ok((pos, "\\".into())),
            _ => Err(self.err(pos, "Unescaped '\\' in a string")),
        }
    }

    fn parse_hex_char(&self, pos: usize, hex_len: usize) -> Parsed<String> {
        let end = (pos + hex_len).min(self.src.len());
        let hex: String = self.src[pos..end].iter().collect();
        if hex.chars().count() != hex_len || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(self.err(pos, "Invalid hex value"));
        }
        let pos = pos + hex_len;
        let code = u32::from_str_radix(&hex, 16).expect("hex digits");
        match char::from_u32(code) {
            Some(c) => Ok((pos, c.to_string())),
            None => Err(self.err(pos, "Escaped character is not a Unicode scalar value")),
        }
    }

    fn parse_literal_str(&self, pos: usize) -> Parsed<String> {
        let start = pos + 1;
        let end = self.skip_until(start, "'", illegal_basic, true)?;
        Ok((end + 1, self.src[start..end].iter().collect()))
    }

    fn parse_multiline_str(&self, pos: usize, literal: bool) -> Parsed<String> {
        let mut pos = pos + 3;
        if self.starts_with(pos, "\n") {
            pos += 1;
        }
        let (delim, mut result);
        if literal {
            delim = '\'';
            let end = self.skip_until(pos, "'''", illegal_multiline, true)?;
            result = self.src[pos..end].iter().collect::<String>();
            pos = end + 3;
        } else {
            delim = '"';
            let (new_pos, parsed) = self.parse_basic_str(pos, true)?;
            pos = new_pos;
            result = parsed;
        }
        if self.at(pos) != Some(delim) {
            return Ok((pos, result));
        }
        pos += 1;
        result.push(delim);
        if self.at(pos) != Some(delim) {
            return Ok((pos, result));
        }
        pos += 1;
        result.push(delim);
        Ok((pos, result))
    }

    fn parse_basic_str(&self, mut pos: usize, multiline: bool) -> Parsed<String> {
        let error_on = if multiline {
            illegal_multiline
        } else {
            illegal_basic
        };
        let mut result = String::new();
        let mut start = pos;
        loop {
            let Some(c) = self.at(pos) else {
                return Err(self.err(pos, "Unterminated string"));
            };
            if c == '"' {
                if !multiline {
                    result.extend(&self.src[start..pos]);
                    return Ok((pos + 1, result));
                }
                if self.starts_with(pos, "\"\"\"") {
                    result.extend(&self.src[start..pos]);
                    return Ok((pos + 3, result));
                }
                pos += 1;
                continue;
            }
            if c == '\\' {
                result.extend(&self.src[start..pos]);
                let (new_pos, escaped) = self.parse_basic_str_escape(pos, multiline)?;
                result.push_str(&escaped);
                pos = new_pos;
                start = pos;
                continue;
            }
            if error_on(c) {
                return Err(self.err(
                    pos,
                    &format!("Illegal character {}", str_repr(&c.to_string())),
                ));
            }
            pos += 1;
        }
    }

    fn parse_value(&self, pos: usize) -> Parsed<PyValue> {
        let c = self.at(pos);
        match c {
            Some('"') => {
                let (pos, text) = if self.starts_with(pos, "\"\"\"") {
                    self.parse_multiline_str(pos, false)?
                } else {
                    self.parse_basic_str(pos + 1, false)?
                };
                return Ok((pos, PyValue::Str(text)));
            }
            Some('\'') => {
                let (pos, text) = if self.starts_with(pos, "'''") {
                    self.parse_multiline_str(pos, true)?
                } else {
                    self.parse_literal_str(pos)?
                };
                return Ok((pos, PyValue::Str(text)));
            }
            Some('t') if self.starts_with(pos, "true") => {
                return Ok((pos + 4, PyValue::Bool(true)))
            }
            Some('f') if self.starts_with(pos, "false") => {
                return Ok((pos + 5, PyValue::Bool(false)))
            }
            Some('[') => return self.parse_array(pos),
            Some('{') => return self.parse_inline_table(pos),
            _ => {}
        }
        if let Some(found) = self.match_datetime(pos) {
            return match found.value() {
                Some(value) => Ok((found.end, value)),
                None => Err(self.err(pos, "Invalid date or datetime")),
            };
        }
        if let Some((end, time)) = self.match_time(pos) {
            return Ok((
                end,
                PyValue::Time {
                    hour: time.0,
                    minute: time.1,
                    second: time.2,
                    micros: time.3,
                },
            ));
        }
        if let Some((end, is_float)) = self.match_number(pos) {
            let text: String = self.src[pos..end].iter().collect();
            return Ok((
                end,
                if is_float {
                    PyValue::Float(parse_float(&text))
                } else {
                    PyValue::Int(parse_int(&text))
                },
            ));
        }
        let first_three: String = self.src[pos.min(self.src.len())..(pos + 3).min(self.src.len())]
            .iter()
            .collect();
        if first_three == "inf" || first_three == "nan" {
            return Ok((pos + 3, PyValue::Float(parse_float(&first_three))));
        }
        let first_four: String = self.src[pos.min(self.src.len())..(pos + 4).min(self.src.len())]
            .iter()
            .collect();
        if matches!(first_four.as_str(), "-inf" | "+inf" | "-nan" | "+nan") {
            return Ok((pos + 4, PyValue::Float(parse_float(&first_four))));
        }
        Err(self.err(pos, "Invalid value"))
    }

    fn digit_at(&self, pos: usize, ok: fn(char) -> bool) -> bool {
        self.at(pos).is_some_and(ok)
    }

    /// `[0-9]{n}` at pos, as a number.
    fn fixed_digits(&self, pos: usize, n: usize) -> Option<u32> {
        let mut value = 0;
        for i in 0..n {
            let d = self.at(pos + i)?.to_digit(10)?;
            value = value * 10 + d;
        }
        Some(value)
    }

    /// `_TIME_RE_STR`: (end, (hour, minute, second, micros)).
    fn match_time(&self, pos: usize) -> Option<(usize, (u32, u32, u32, u32))> {
        let first = self.at(pos)?;
        let hour = self.fixed_digits(pos, 2)?;
        let hour_ok = matches!(first, '0' | '1')
            || (first == '2' && self.at(pos + 1).is_some_and(|c| ('0'..='3').contains(&c)));
        if !hour_ok || self.at(pos + 2) != Some(':') {
            return None;
        }
        if !self.digit_at(pos + 3, |c| ('0'..='5').contains(&c)) {
            return None;
        }
        let minute = self.fixed_digits(pos + 3, 2)?;
        if self.at(pos + 5) != Some(':') || !self.digit_at(pos + 6, |c| ('0'..='5').contains(&c)) {
            return None;
        }
        let second = self.fixed_digits(pos + 6, 2)?;
        let mut end = pos + 8;
        let mut micros = 0;
        if self.at(end) == Some('.') && self.digit_at(end + 1, |c| c.is_ascii_digit()) {
            let mut k = end + 1;
            let mut text = String::new();
            while self.digit_at(k, |c| c.is_ascii_digit()) {
                if text.len() < 6 {
                    text.push(self.src[k]);
                }
                k += 1;
            }
            while text.len() < 6 {
                text.push('0');
            }
            micros = text.parse().expect("digits");
            end = k;
        }
        Some((end, (hour, minute, second, micros)))
    }

    fn match_datetime(&self, pos: usize) -> Option<DateMatch> {
        let year = self.fixed_digits(pos, 4)?;
        if self.at(pos + 4) != Some('-') {
            return None;
        }
        let month = self.fixed_digits(pos + 5, 2)?;
        let m0 = self.src[pos + 5];
        if !((m0 == '0' && month >= 1) || (m0 == '1' && month <= 12)) {
            return None;
        }
        if self.at(pos + 7) != Some('-') {
            return None;
        }
        let day = self.fixed_digits(pos + 8, 2)?;
        let d0 = self.src[pos + 8];
        if !((d0 == '0' && day >= 1) || d0 == '1' || d0 == '2' || (d0 == '3' && day <= 31)) {
            return None;
        }
        let mut found = DateMatch {
            end: pos + 10,
            year,
            month,
            day,
            time: None,
            tz: None,
        };
        if !matches!(self.at(pos + 10), Some('T' | 't' | ' ')) {
            return Some(found);
        }
        let Some((end, time)) = self.match_time(pos + 11) else {
            return Some(found);
        };
        found.end = end;
        found.time = Some(time);
        match self.at(end) {
            Some('Z' | 'z') => {
                found.end = end + 1;
                found.tz = Some(0);
            }
            Some(sign @ ('+' | '-')) => {
                let h0 = self.at(end + 1);
                let hours = self.fixed_digits(end + 1, 2);
                let hour_ok = matches!(h0, Some('0' | '1'))
                    || (h0 == Some('2') && hours.is_some_and(|h| h <= 23));
                let minutes_ok = self.at(end + 3) == Some(':')
                    && self.digit_at(end + 4, |c| ('0'..='5').contains(&c));
                let minutes = self.fixed_digits(end + 4, 2);
                if let (true, Some(hours), true, Some(minutes)) =
                    (hour_ok, hours, minutes_ok, minutes)
                {
                    let seconds = (hours * 3600 + minutes * 60) as i32;
                    found.tz = Some(if sign == '+' { seconds } else { -seconds });
                    found.end = end + 6;
                }
            }
            _ => {}
        }
        Some(found)
    }

    /// `RE_NUMBER`: (end, whether the float part matched something).
    fn match_number(&self, pos: usize) -> Option<(usize, bool)> {
        let run = |mut k: usize, ok: fn(char) -> bool| -> usize {
            // `d(?:_?d)*` after the first digit was checked.
            k += 1;
            loop {
                if self.digit_at(k, ok) {
                    k += 1;
                } else if self.at(k) == Some('_') && self.digit_at(k + 1, ok) {
                    k += 2;
                } else {
                    return k;
                }
            }
        };
        if self.at(pos) == Some('0') {
            let prefixed: Option<fn(char) -> bool> = match self.at(pos + 1) {
                Some('x') => Some(|c: char| c.is_ascii_hexdigit()),
                Some('b') => Some(|c: char| c == '0' || c == '1'),
                Some('o') => Some(|c: char| ('0'..='7').contains(&c)),
                _ => None,
            };
            if let Some(ok) = prefixed {
                if self.digit_at(pos + 2, ok) {
                    return Some((run(pos + 2, ok), false));
                }
            }
        }
        let mut k = pos;
        if matches!(self.at(k), Some('+' | '-')) {
            k += 1;
        }
        let decimal = |c: char| c.is_ascii_digit();
        match self.at(k) {
            Some('0') => k += 1,
            Some(c) if ('1'..='9').contains(&c) => k = run(k, decimal),
            _ => return None,
        }
        let integer_end = k;
        if self.at(k) == Some('.') && self.digit_at(k + 1, decimal) {
            k = run(k + 1, decimal);
        }
        if matches!(self.at(k), Some('e' | 'E')) {
            let mut e = k + 1;
            if matches!(self.at(e), Some('+' | '-')) {
                e += 1;
            }
            if self.digit_at(e, decimal) {
                k = run(e, decimal);
            }
        }
        Some((k, k > integer_end))
    }
}

struct DateMatch {
    end: usize,
    year: u32,
    month: u32,
    day: u32,
    time: Option<(u32, u32, u32, u32)>,
    tz: Option<i32>,
}

impl DateMatch {
    /// `match_to_datetime`; None where `date`/`datetime` raise ValueError.
    fn value(&self) -> Option<PyValue> {
        let leap = (self.year.is_multiple_of(4) && !self.year.is_multiple_of(100))
            || self.year.is_multiple_of(400);
        let days = match self.month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if self.year < 1 || self.day > days {
            return None;
        }
        let (year, month, day) = (self.year, self.month, self.day);
        Some(match self.time {
            None => PyValue::Date { year, month, day },
            Some((hour, minute, second, micros)) => PyValue::DateTime {
                year,
                month,
                day,
                hour,
                minute,
                second,
                micros,
                tz: self.tz.map(Offset),
            },
        })
    }
}

/// `float(text)`; Python accepts the underscores TOML allows.
fn parse_float(text: &str) -> f64 {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    match cleaned.as_str() {
        "inf" | "+inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        "nan" | "+nan" | "-nan" => f64::NAN,
        other => other.parse().expect("RE_NUMBER only matches valid floats"),
    }
}

/// `int(text, 0)`, as its decimal repr.
fn parse_int(text: &str) -> String {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    let (negative, body) = match cleaned.strip_prefix('-') {
        Some(rest) => (true, rest.to_string()),
        None => (
            false,
            cleaned.strip_prefix('+').unwrap_or(&cleaned).to_string(),
        ),
    };
    let (radix, digits) = if let Some(rest) = body.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = body.strip_prefix("0o") {
        (8, rest)
    } else if let Some(rest) = body.strip_prefix("0b") {
        (2, rest)
    } else {
        (10, body.as_str())
    };
    // Little-endian base 10**9 limbs.
    let mut limbs: Vec<u64> = vec![0];
    for c in digits.chars() {
        let mut carry = c.to_digit(radix).expect("digit") as u64;
        for limb in limbs.iter_mut() {
            let value = *limb * radix as u64 + carry;
            *limb = value % 1_000_000_000;
            carry = value / 1_000_000_000;
        }
        while carry > 0 {
            limbs.push(carry % 1_000_000_000);
            carry /= 1_000_000_000;
        }
    }
    let mut out = limbs.last().expect("non-empty").to_string();
    for limb in limbs.iter().rev().skip(1) {
        out.push_str(&format!("{limb:09}"));
    }
    if negative && out != "0" {
        out.insert(0, '-');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_simple_document() {
        let parsed = loads("a = 1\n[t]\nb = [\"x\", 'y']\n").unwrap();
        assert_eq!(parsed.repr(), "{'a': 1, 't': {'b': ['x', 'y']}}");
    }

    #[test]
    fn reports_errors_like_tomllib() {
        assert_eq!(
            loads("deny = [\n").unwrap_err(),
            "Invalid value (at end of document)"
        );
        assert_eq!(
            loads("a = 1\nb = x").unwrap_err(),
            "Invalid value (at line 2, column 5)"
        );
    }

    #[test]
    fn big_and_prefixed_ints() {
        assert_eq!(parse_int("0xdead_beef"), "3735928559");
        assert_eq!(parse_int("-0"), "0");
        assert_eq!(parse_int("+1_000"), "1000");
        assert_eq!(
            parse_int("99999999999999999999999"),
            "99999999999999999999999"
        );
    }
}
