//! A line-for-line port of `CPython` 3.13's `tomllib._parser`.
//!
//! A malformed config fails with the same `TOMLDecodeError` text ("Invalid value (at
//! line 2, column 9)") and a well-formed one yields the same Python values, in the same
//! order.
use super::pyrepr::{Offset, PyValue, str_repr};
use core::fmt::Write as _;
use core::mem::take;
use std::collections::{BTreeMap, BTreeSet};

type Key = Vec<String>;
type Parsed<T> = Result<(usize, T), String>;
/// A dict's items, in insertion order.
type Table = Vec<(String, PyValue)>;
/// Which characters a scan accepts.
type CharClass = fn(char) -> bool;

/// `tomllib.loads(text)`.
///
/// # Errors
///
/// `str(TOMLDecodeError)` for a malformed document.
pub fn loads(text: &str) -> Result<PyValue, String> {
    let src: Vec<char> = text.replace("\r\n", "\n").chars().collect();
    Parser { src }.document()
}

const FROZEN: u8 = 1;
const EXPLICIT_NEST: u8 = 2;

#[derive(Default)]
struct FlagNode {
    flags: u8,
    recursive: u8,
    nested: BTreeMap<String, Self>,
}

#[derive(Default)]
struct Flags {
    root: BTreeMap<String, FlagNode>,
    pending: BTreeSet<(Key, u8)>,
}

impl Flags {
    fn add_pending(&mut self, key: Key, flag: u8) {
        let _added: bool = self.pending.insert((key, flag));
    }

    fn finalize_pending(&mut self) {
        for (key, flag) in take(&mut self.pending) {
            self.set(&key, flag, false);
        }
    }

    fn unset_all(&mut self, key: &[String]) {
        let Some((last, parents)) = key.split_last() else {
            return;
        };
        let mut cont = &mut self.root;
        for part in parents {
            match cont.get_mut(part) {
                Some(node) => cont = &mut node.nested,
                None => return,
            }
        }
        let _removed: Option<FlagNode> = cont.remove(last);
    }

    fn set(&mut self, key: &[String], flag: u8, recursive: bool) {
        let Some((last, parents)) = key.split_last() else {
            return;
        };
        let mut cont = &mut self.root;
        for part in parents {
            cont = &mut cont.entry(part.clone()).or_default().nested;
        }
        let node = cont.entry(last.clone()).or_default();
        if recursive {
            node.recursive |= flag;
        } else {
            node.flags |= flag;
        }
    }

    fn is(&self, key: &[String], flag: u8) -> bool {
        let Some((last, parents)) = key.split_last() else {
            return false;
        };
        let mut cont = &self.root;
        for part in parents {
            let Some(inner) = cont.get(part) else {
                return false;
            };
            if inner.recursive & flag != 0 {
                return true;
            }
            cont = &inner.nested;
        }
        cont.get(last)
            .is_some_and(|node| (node.flags | node.recursive) & flag != 0)
    }
}

const fn entries(value: &mut PyValue) -> Option<&mut Table> {
    if let PyValue::Dict(entries) = value {
        Some(entries)
    } else {
        None
    }
}

fn lookup<'table>(
    entries: &'table mut [(String, PyValue)],
    key: &str,
) -> Option<&'table mut PyValue> {
    entries
        .iter_mut()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value)
}

fn contains(entries: &[(String, PyValue)], key: &str) -> bool {
    entries.iter().any(|(name, _)| name == key)
}

/// `NestedDict.get_or_create_nest`; Err is the `KeyError`.
fn get_or_create_nest<'doc>(
    root: &'doc mut PyValue,
    key: &[String],
    access_lists: bool,
) -> Result<&'doc mut Table, ()> {
    let mut cont: &mut PyValue = root;
    for part in key {
        let dict = entries(cont).ok_or(())?;
        if !contains(dict, part) {
            dict.push((part.clone(), PyValue::Dict(Vec::new())));
        }
        cont = lookup(dict, part).ok_or(())?;
        if access_lists && let PyValue::List(items) = cont {
            // An empty list here is an IndexError in Python; tomllib's flags keep
            // it from arising.
            cont = items.last_mut().ok_or(())?;
        }
        if !matches!(cont, PyValue::Dict(_)) {
            return Err(());
        }
    }
    entries(cont).ok_or(())
}

fn append_nest_to_list(root: &mut PyValue, key: &[String]) -> Result<(), ()> {
    let (last, parents) = key.split_last().ok_or(())?;
    let cont = get_or_create_nest(root, parents, true)?;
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
    let items: Vec<String> = key.iter().map(|part| str_repr(part)).collect();
    if let [only] = items.as_slice() {
        format!("({only},)")
    } else {
        format!("({})", items.join(", "))
    }
}

const fn illegal_basic(character: char) -> bool {
    character.is_ascii_control() && character != '\t'
}

const fn illegal_multiline(character: char) -> bool {
    character.is_ascii_control() && character != '\t' && character != '\n'
}

const fn is_ws(character: char) -> bool {
    character == ' ' || character == '\t'
}

const fn is_ws_or_newline(character: char) -> bool {
    character == ' ' || character == '\t' || character == '\n'
}

const fn is_bare_key(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '-' || character == '_'
}

const fn is_digit(character: char) -> bool {
    character.is_ascii_digit()
}

const fn is_sexagesimal_tens(character: char) -> bool {
    matches!(character, '0'..='5')
}

/// A time of day as `_TIME_RE_STR` matches it.
#[derive(Clone, Copy)]
struct Clock {
    hour: u32,
    minute: u32,
    second: u32,
    micros: u32,
}

struct Parser {
    src: Vec<char>,
}

impl Parser {
    fn peek(&self, pos: usize) -> Option<char> {
        self.src.get(pos).copied()
    }

    /// The characters in `start..end`, cut short at the end of the document.
    fn text(&self, start: usize, end: usize) -> String {
        let stop = end.min(self.src.len());
        self.src
            .get(start..stop)
            .unwrap_or_default()
            .iter()
            .collect()
    }

    fn starts_with(&self, pos: usize, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(offset, character)| self.peek(pos.strict_add(offset)) == Some(character))
    }

    fn find(&self, pos: usize, text: &str) -> Option<usize> {
        let needle: Vec<char> = text.chars().collect();
        if pos > self.src.len() {
            return None;
        }
        (pos..=self.src.len().saturating_sub(needle.len())).find(|&index| {
            self.src
                .get(index..)
                .is_some_and(|rest| rest.starts_with(&needle))
        })
    }

    fn err(&self, pos: usize, msg: &str) -> String {
        let coord = match self.src.get(..pos) {
            Some(before) if pos < self.src.len() => {
                let line = before
                    .iter()
                    .filter(|character| **character == '\n')
                    .count()
                    .strict_add(1);
                let column = before
                    .iter()
                    .rposition(|character| *character == '\n')
                    .map_or_else(|| pos.strict_add(1), |last| pos.strict_sub(last));
                format!("line {line}, column {column}")
            }
            _ => "end of document".to_owned(),
        };
        format!("{msg} (at {coord})")
    }

    fn skip_chars(&self, pos: usize, chars: CharClass) -> usize {
        let mut end = pos;
        while self.peek(end).is_some_and(chars) {
            end = end.strict_add(1);
        }
        end
    }

    fn skip_until(
        &self,
        pos: usize,
        expect: &str,
        error_on: CharClass,
        error_on_eof: bool,
    ) -> Result<usize, String> {
        let new_pos = match self.find(pos, expect) {
            Some(found) => found,
            None if error_on_eof => {
                return Err(self.err(self.src.len(), &format!("Expected {}", str_repr(expect))));
            }
            None => self.src.len(),
        };
        let skipped = self.src.get(pos..new_pos).unwrap_or_default();
        if let Some((offset, found)) = skipped
            .iter()
            .enumerate()
            .find(|(_, character)| error_on(**character))
        {
            return Err(self.err(
                pos.strict_add(offset),
                &format!("Found invalid character {}", str_repr(&found.to_string())),
            ));
        }
        Ok(new_pos)
    }

    fn skip_comment(&self, pos: usize) -> Result<usize, String> {
        if self.peek(pos) == Some('#') {
            return self.skip_until(pos.strict_add(1), "\n", illegal_basic, false);
        }
        Ok(pos)
    }

    fn skip_comments_and_array_ws(&self, start: usize) -> Result<usize, String> {
        let mut pos = start;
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
        let mut pos = 0_usize;
        loop {
            pos = self.skip_chars(pos, is_ws);
            let Some(first) = self.peek(pos) else { break };
            match first {
                '\n' => {
                    pos = pos.strict_add(1);
                    continue;
                }
                '[' => {
                    let (end, new_header) = self.table_header(pos, &mut data, &mut flags)?;
                    pos = self.skip_chars(end, is_ws);
                    header = new_header;
                }
                '#' => {}
                _ if is_bare_key(first) || first == '"' || first == '\'' => {
                    pos = self.key_value_rule(pos, &mut data, &mut flags, &header)?;
                    pos = self.skip_chars(pos, is_ws);
                }
                _ => return Err(self.err(pos, "Invalid statement")),
            }
            pos = self.skip_comment(pos)?;
            match self.peek(pos) {
                None => break,
                Some('\n') => pos = pos.strict_add(1),
                Some(_) => {
                    return Err(
                        self.err(pos, "Expected newline or end of document after a statement")
                    );
                }
            }
        }
        Ok(data)
    }

    /// A `[table]` or `[[array of tables]]` header at `pos`.
    fn table_header(&self, pos: usize, data: &mut PyValue, flags: &mut Flags) -> Parsed<Key> {
        flags.finalize_pending();
        if self.peek(pos.strict_add(1)) == Some('[') {
            self.create_list_rule(pos, data, flags)
        } else {
            self.create_dict_rule(pos, data, flags)
        }
    }

    fn create_dict_rule(&self, start: usize, data: &mut PyValue, flags: &mut Flags) -> Parsed<Key> {
        let key_start = self.skip_chars(start.strict_add(1), is_ws);
        let (pos, key) = self.parse_key(key_start)?;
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
        Ok((pos.strict_add(1), key))
    }

    fn create_list_rule(&self, start: usize, data: &mut PyValue, flags: &mut Flags) -> Parsed<Key> {
        let key_start = self.skip_chars(start.strict_add(2), is_ws);
        let (pos, key) = self.parse_key(key_start)?;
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
        Ok((pos.strict_add(2), key))
    }

    fn key_value_rule(
        &self,
        start: usize,
        data: &mut PyValue,
        flags: &mut Flags,
        header: &Key,
    ) -> Result<usize, String> {
        let (pos, key, value) = self.parse_key_value_pair(start)?;
        // `parse_key` always yields at least one part.
        let Some((key_stem, key_parent)) = key.split_last() else {
            return Err(self.err(pos, "Invalid statement"));
        };
        let abs_key_parent: Key = header.iter().chain(key_parent).cloned().collect();
        for depth in 1..key.len() {
            let cont_key: Key = header
                .iter()
                .chain(key.iter().take(depth))
                .cloned()
                .collect();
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

    fn parse_key_value_pair(&self, start: usize) -> Result<(usize, Key, PyValue), String> {
        let (key_end, key) = self.parse_key(start)?;
        if self.peek(key_end) != Some('=') {
            return Err(self.err(key_end, "Expected '=' after a key in a key/value pair"));
        }
        let value_start = self.skip_chars(key_end.strict_add(1), is_ws);
        let (pos, value) = self.parse_value(value_start)?;
        Ok((pos, key, value))
    }

    fn parse_key(&self, start: usize) -> Parsed<Key> {
        let (first_end, first) = self.parse_key_part(start)?;
        let mut key = vec![first];
        let mut pos = self.skip_chars(first_end, is_ws);
        while self.peek(pos) == Some('.') {
            pos = self.skip_chars(pos.strict_add(1), is_ws);
            let (part_end, part) = self.parse_key_part(pos)?;
            key.push(part);
            pos = self.skip_chars(part_end, is_ws);
        }
        Ok((pos, key))
    }

    fn parse_key_part(&self, pos: usize) -> Parsed<String> {
        match self.peek(pos) {
            Some(character) if is_bare_key(character) => {
                let end = self.skip_chars(pos, is_bare_key);
                Ok((end, self.text(pos, end)))
            }
            Some('\'') => self.parse_literal_str(pos),
            Some('"') => self.parse_basic_str(pos.strict_add(1), false),
            _ => Err(self.err(pos, "Invalid initial character for a key part")),
        }
    }

    fn parse_array(&self, start: usize) -> Parsed<PyValue> {
        let mut array = Vec::new();
        let mut pos = self.skip_comments_and_array_ws(start.strict_add(1))?;
        if self.starts_with(pos, "]") {
            return Ok((pos.strict_add(1), PyValue::List(array)));
        }
        loop {
            let (new_pos, value) = self.parse_value(pos)?;
            array.push(value);
            pos = self.skip_comments_and_array_ws(new_pos)?;
            match self.peek(pos) {
                Some(']') => return Ok((pos.strict_add(1), PyValue::List(array))),
                Some(',') => {}
                _ => return Err(self.err(pos, "Unclosed array")),
            }
            pos = self.skip_comments_and_array_ws(pos.strict_add(1))?;
            if self.starts_with(pos, "]") {
                return Ok((pos.strict_add(1), PyValue::List(array)));
            }
        }
    }

    fn parse_inline_table(&self, start: usize) -> Parsed<PyValue> {
        let mut nested = PyValue::Dict(Vec::new());
        let mut flags = Flags::default();
        let mut pos = self.skip_chars(start.strict_add(1), is_ws);
        if self.starts_with(pos, "}") {
            return Ok((pos.strict_add(1), nested));
        }
        loop {
            let (new_pos, key, value) = self.parse_key_value_pair(pos)?;
            pos = new_pos;
            // `parse_key` always yields at least one part.
            let Some((key_stem, key_parent)) = key.split_last() else {
                return Err(self.err(pos, "Invalid initial character for a key part"));
            };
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
            match self.peek(pos) {
                Some('}') => return Ok((pos.strict_add(1), nested)),
                Some(',') => {}
                _ => return Err(self.err(pos, "Unclosed inline table")),
            }
            if is_container {
                flags.set(&key, FROZEN, true);
            }
            pos = self.skip_chars(pos.strict_add(1), is_ws);
        }
    }

    fn parse_basic_str_escape(&self, start: usize, multiline: bool) -> Parsed<String> {
        let escape_id = self.text(start, start.strict_add(2));
        let pos = start.strict_add(2);
        if multiline && matches!(escape_id.as_str(), "\\ " | "\\\t" | "\\\n") {
            return self.skip_escaped_newline(pos, escape_id == "\\\n");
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

    /// A line-ending backslash in a multiline string: the whitespace up to the newline
    /// (unless the backslash was right before it), then all whitespace after it.
    fn skip_escaped_newline(&self, start: usize, at_newline: bool) -> Parsed<String> {
        let mut pos = start;
        if !at_newline {
            pos = self.skip_chars(pos, is_ws);
            match self.peek(pos) {
                None => return Ok((pos, String::new())),
                Some('\n') => pos = pos.strict_add(1),
                Some(_) => return Err(self.err(pos, "Unescaped '\\' in a string")),
            }
        }
        Ok((self.skip_chars(pos, is_ws_or_newline), String::new()))
    }

    fn parse_hex_char(&self, start: usize, hex_len: usize) -> Parsed<String> {
        let hex = self.text(start, start.strict_add(hex_len));
        if hex.chars().count() != hex_len
            || !hex.chars().all(|character| character.is_ascii_hexdigit())
        {
            return Err(self.err(start, "Invalid hex value"));
        }
        let pos = start.strict_add(hex_len);
        let Ok(code) = u32::from_str_radix(&hex, 16) else {
            return Err(self.err(start, "Invalid hex value"));
        };
        let Some(character) = char::from_u32(code) else {
            return Err(self.err(pos, "Escaped character is not a Unicode scalar value"));
        };
        Ok((pos, character.to_string()))
    }

    fn parse_literal_str(&self, pos: usize) -> Parsed<String> {
        let start = pos.strict_add(1);
        let end = self.skip_until(start, "'", illegal_basic, true)?;
        Ok((end.strict_add(1), self.text(start, end)))
    }

    fn parse_multiline_str(&self, start: usize, literal: bool) -> Parsed<String> {
        let mut pos = start.strict_add(3);
        if self.starts_with(pos, "\n") {
            pos = pos.strict_add(1);
        }
        let (delim, mut result);
        if literal {
            delim = '\'';
            let end = self.skip_until(pos, "'''", illegal_multiline, true)?;
            result = self.text(pos, end);
            pos = end.strict_add(3);
        } else {
            delim = '"';
            let (new_pos, parsed) = self.parse_basic_str(pos, true)?;
            pos = new_pos;
            result = parsed;
        }
        if self.peek(pos) != Some(delim) {
            return Ok((pos, result));
        }
        pos = pos.strict_add(1);
        result.push(delim);
        if self.peek(pos) != Some(delim) {
            return Ok((pos, result));
        }
        pos = pos.strict_add(1);
        result.push(delim);
        Ok((pos, result))
    }

    fn parse_basic_str(&self, begin: usize, multiline: bool) -> Parsed<String> {
        let error_on = if multiline {
            illegal_multiline
        } else {
            illegal_basic
        };
        let mut result = String::new();
        let mut start = begin;
        let mut pos = begin;
        loop {
            let Some(character) = self.peek(pos) else {
                return Err(self.err(pos, "Unterminated string"));
            };
            match character {
                '"' if !multiline => {
                    result.push_str(&self.text(start, pos));
                    return Ok((pos.strict_add(1), result));
                }
                '"' if self.starts_with(pos, "\"\"\"") => {
                    result.push_str(&self.text(start, pos));
                    return Ok((pos.strict_add(3), result));
                }
                '\\' => {
                    result.push_str(&self.text(start, pos));
                    let (new_pos, escaped) = self.parse_basic_str_escape(pos, multiline)?;
                    result.push_str(&escaped);
                    pos = new_pos;
                    start = pos;
                    continue;
                }
                _ if error_on(character) => {
                    return Err(self.err(
                        pos,
                        &format!("Illegal character {}", str_repr(&character.to_string())),
                    ));
                }
                _ => {}
            }
            pos = pos.strict_add(1);
        }
    }

    /// A string value: basic, literal, or either multiline flavour.
    fn parse_string_value(&self, pos: usize, quote: char) -> Parsed<PyValue> {
        let (end, text) = if quote == '"' {
            if self.starts_with(pos, "\"\"\"") {
                self.parse_multiline_str(pos, false)?
            } else {
                self.parse_basic_str(pos.strict_add(1), false)?
            }
        } else if self.starts_with(pos, "'''") {
            self.parse_multiline_str(pos, true)?
        } else {
            self.parse_literal_str(pos)?
        };
        Ok((end, PyValue::Str(text)))
    }

    fn parse_value(&self, pos: usize) -> Parsed<PyValue> {
        match self.peek(pos) {
            Some(quote @ ('"' | '\'')) => return self.parse_string_value(pos, quote),
            Some('t') if self.starts_with(pos, "true") => {
                return Ok((pos.strict_add(4), PyValue::Bool(true)));
            }
            Some('f') if self.starts_with(pos, "false") => {
                return Ok((pos.strict_add(5), PyValue::Bool(false)));
            }
            Some('[') => return self.parse_array(pos),
            Some('{') => return self.parse_inline_table(pos),
            _ => {}
        }
        if let Some(found) = self.match_datetime(pos) {
            return found.value().map_or_else(
                || Err(self.err(pos, "Invalid date or datetime")),
                |value| Ok((found.end, value)),
            );
        }
        if let Some((end, clock)) = self.match_time(pos) {
            return Ok((
                end,
                PyValue::Time {
                    hour: clock.hour,
                    minute: clock.minute,
                    second: clock.second,
                    micros: clock.micros,
                },
            ));
        }
        if let Some((end, is_float)) = self.match_number(pos) {
            let text = self.text(pos, end);
            let value = if is_float {
                parse_float(&text).map(PyValue::Float)
            } else {
                parse_int(&text).map(PyValue::Int)
            };
            return value.map_or_else(
                || Err(self.err(pos, "Invalid value")),
                |number| Ok((end, number)),
            );
        }
        self.parse_special_float(pos)
    }

    /// `inf` and `nan`, optionally signed.
    fn parse_special_float(&self, pos: usize) -> Parsed<PyValue> {
        for len in [3, 4] {
            let text = self.text(pos.min(self.src.len()), pos.strict_add(len));
            let special = match len {
                3 => text == "inf" || text == "nan",
                _ => matches!(text.as_str(), "-inf" | "+inf" | "-nan" | "+nan"),
            };
            if let Some(value) = parse_float(&text).filter(|_| special) {
                return Ok((pos.strict_add(len), PyValue::Float(value)));
            }
        }
        Err(self.err(pos, "Invalid value"))
    }

    fn digit_at(&self, pos: usize, accepts: CharClass) -> bool {
        self.peek(pos).is_some_and(accepts)
    }

    /// `[0-9]{n}` at pos, as a number.
    fn fixed_digits(&self, pos: usize, n: usize) -> Option<u32> {
        let mut value = 0_u32;
        for character in self.src.get(pos..pos.strict_add(n))? {
            value = value.strict_mul(10).strict_add(character.to_digit(10)?);
        }
        Some(value)
    }

    /// `_TIME_RE_STR`: where the match ends, and the time it spells.
    fn match_time(&self, pos: usize) -> Option<(usize, Clock)> {
        let first = self.peek(pos)?;
        let hour = self.fixed_digits(pos, 2)?;
        let hour_ok = matches!(first, '0' | '1')
            || (first == '2'
                && self.digit_at(pos.strict_add(1), |character| {
                    matches!(character, '0'..='3')
                }));
        if !hour_ok || self.peek(pos.strict_add(2)) != Some(':') {
            return None;
        }
        if !self.digit_at(pos.strict_add(3), is_sexagesimal_tens) {
            return None;
        }
        let minute = self.fixed_digits(pos.strict_add(3), 2)?;
        if self.peek(pos.strict_add(5)) != Some(':')
            || !self.digit_at(pos.strict_add(6), is_sexagesimal_tens)
        {
            return None;
        }
        let second = self.fixed_digits(pos.strict_add(6), 2)?;
        let mut end = pos.strict_add(8);
        let mut micros = 0;
        if self.peek(end) == Some('.') && self.digit_at(end.strict_add(1), is_digit) {
            (end, micros) = self.fraction(end.strict_add(1))?;
        }
        Some((
            end,
            Clock {
                hour,
                minute,
                second,
                micros,
            },
        ))
    }

    /// The digits of a fractional second from `start`: where they end, and the first
    /// six as microseconds (padded with zeros).
    fn fraction(&self, start: usize) -> Option<(usize, u32)> {
        let end = self.skip_chars(start, is_digit);
        let mut digits = self.text(start, end);
        digits.truncate(6);
        Some((end, format!("{digits:0<6}").parse().ok()?))
    }

    fn match_datetime(&self, pos: usize) -> Option<DateMatch> {
        let year = self.fixed_digits(pos, 4)?;
        if self.peek(pos.strict_add(4)) != Some('-') {
            return None;
        }
        let month = self.fixed_digits(pos.strict_add(5), 2)?;
        let month_tens = self.peek(pos.strict_add(5))?;
        if !((month_tens == '0' && month >= 1) || (month_tens == '1' && month <= 12)) {
            return None;
        }
        if self.peek(pos.strict_add(7)) != Some('-') {
            return None;
        }
        let day = self.fixed_digits(pos.strict_add(8), 2)?;
        let day_tens = self.peek(pos.strict_add(8))?;
        if !((day_tens == '0' && day >= 1)
            || day_tens == '1'
            || day_tens == '2'
            || (day_tens == '3' && day <= 31))
        {
            return None;
        }
        let mut found = DateMatch {
            end: pos.strict_add(10),
            year,
            month,
            day,
            time: None,
            offset: None,
        };
        if !matches!(self.peek(pos.strict_add(10)), Some('T' | 't' | ' ')) {
            return Some(found);
        }
        let Some((end, clock)) = self.match_time(pos.strict_add(11)) else {
            return Some(found);
        };
        found.end = end;
        found.time = Some(clock);
        match self.peek(end) {
            Some('Z' | 'z') => {
                found.end = end.strict_add(1);
                found.offset = Some(0_i32);
            }
            Some(sign @ ('+' | '-')) => {
                if let Some(seconds) = self.utc_offset(end, sign) {
                    found.offset = Some(seconds);
                    found.end = end.strict_add(6);
                }
            }
            _ => {}
        }
        Some(found)
    }

    /// The `HH:MM` after the `sign` at `pos`, as signed seconds; `None` if it does not
    /// match.
    fn utc_offset(&self, pos: usize, sign: char) -> Option<i32> {
        let hour_tens = self.peek(pos.strict_add(1));
        let hours = self.fixed_digits(pos.strict_add(1), 2);
        let hour_ok = matches!(hour_tens, Some('0' | '1'))
            || (hour_tens == Some('2') && hours.is_some_and(|value| value <= 23));
        let minutes_ok = self.peek(pos.strict_add(3)) == Some(':')
            && self.digit_at(pos.strict_add(4), is_sexagesimal_tens);
        let minutes = self.fixed_digits(pos.strict_add(4), 2);
        if !hour_ok || !minutes_ok {
            return None;
        }
        let seconds =
            i32::try_from(hours?.strict_mul(3600).strict_add(minutes?.strict_mul(60))).ok()?;
        Some(if sign == '+' {
            seconds
        } else {
            seconds.strict_neg()
        })
    }

    /// `d(?:_?d)*` from `start`, whose first digit was already checked: where it ends.
    fn digit_run(&self, start: usize, accepts: CharClass) -> usize {
        let mut end = start.strict_add(1);
        loop {
            if self.digit_at(end, accepts) {
                end = end.strict_add(1);
            } else if self.peek(end) == Some('_') && self.digit_at(end.strict_add(1), accepts) {
                end = end.strict_add(2);
            } else {
                return end;
            }
        }
    }

    /// `0x`, `0o` or `0b` and its digits at `pos`: where the match ends.
    fn match_prefixed_int(&self, pos: usize) -> Option<usize> {
        if self.peek(pos) != Some('0') {
            return None;
        }
        let accepts: CharClass = match self.peek(pos.strict_add(1))? {
            'x' => |character: char| character.is_ascii_hexdigit(),
            'b' => |character: char| character == '0' || character == '1',
            'o' => |character: char| matches!(character, '0'..='7'),
            _ => return None,
        };
        let digits = pos.strict_add(2);
        self.digit_at(digits, accepts)
            .then(|| self.digit_run(digits, accepts))
    }

    /// `RE_NUMBER`: (end, whether the float part matched something).
    fn match_number(&self, pos: usize) -> Option<(usize, bool)> {
        if let Some(end) = self.match_prefixed_int(pos) {
            return Some((end, false));
        }
        let mut end = pos;
        if matches!(self.peek(end), Some('+' | '-')) {
            end = end.strict_add(1);
        }
        match self.peek(end) {
            Some('0') => end = end.strict_add(1),
            Some('1'..='9') => end = self.digit_run(end, is_digit),
            _ => return None,
        }
        let integer_end = end;
        if self.peek(end) == Some('.') && self.digit_at(end.strict_add(1), is_digit) {
            end = self.digit_run(end.strict_add(1), is_digit);
        }
        if matches!(self.peek(end), Some('e' | 'E')) {
            let mut exponent = end.strict_add(1);
            if matches!(self.peek(exponent), Some('+' | '-')) {
                exponent = exponent.strict_add(1);
            }
            if self.digit_at(exponent, is_digit) {
                end = self.digit_run(exponent, is_digit);
            }
        }
        Some((end, end > integer_end))
    }
}

struct DateMatch {
    end: usize,
    year: u32,
    month: u32,
    day: u32,
    time: Option<Clock>,
    offset: Option<i32>,
}

impl DateMatch {
    /// `match_to_datetime`; None where `date`/`datetime` raise `ValueError`.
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
        Some(
            self.time
                .map_or(PyValue::Date { year, month, day }, |clock| {
                    PyValue::DateTime {
                        year,
                        month,
                        day,
                        hour: clock.hour,
                        minute: clock.minute,
                        second: clock.second,
                        micros: clock.micros,
                        tzinfo: self.offset.map(Offset),
                    }
                }),
        )
    }
}

/// `float(text)`; Python accepts the underscores TOML allows. `None` for text `float`
/// rejects, which `RE_NUMBER` never matches.
fn parse_float(text: &str) -> Option<f64> {
    let cleaned: String = text.chars().filter(|character| *character != '_').collect();
    match cleaned.as_str() {
        "inf" | "+inf" => Some(f64::INFINITY),
        "-inf" => Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => Some(f64::NAN),
        other => other.parse().ok(),
    }
}

/// Little-endian limbs of `parse_int`'s arbitrary-precision arithmetic.
const LIMB: u64 = 1_000_000_000;

/// `int(text, 0)`, as its decimal repr. `None` for text `int` rejects, which
/// `RE_NUMBER` never matches.
fn parse_int(text: &str) -> Option<String> {
    let cleaned: String = text.chars().filter(|character| *character != '_').collect();
    let (negative, body) = cleaned.strip_prefix('-').map_or_else(
        || (false, cleaned.strip_prefix('+').unwrap_or(&cleaned)),
        |rest| (true, rest),
    );
    let (radix, digits) = [("0x", 16_u32), ("0o", 8_u32), ("0b", 2_u32)]
        .into_iter()
        .find_map(|(prefix, radix)| Some((radix, body.strip_prefix(prefix)?)))
        .unwrap_or((10_u32, body));
    let mut limbs: Vec<u64> = vec![0];
    for character in digits.chars() {
        let mut carry = u64::from(character.to_digit(radix)?);
        for limb in &mut limbs {
            let value = limb.strict_mul(u64::from(radix)).strict_add(carry);
            *limb = value.strict_rem(LIMB);
            carry = value.strict_div(LIMB);
        }
        while carry > 0 {
            limbs.push(carry.strict_rem(LIMB));
            carry = carry.strict_div(LIMB);
        }
    }
    let (most, rest) = limbs.split_last()?;
    let mut out = most.to_string();
    for limb in rest.iter().rev() {
        write!(out, "{limb:09}").unwrap_or_default();
    }
    if negative && out != "0" {
        out.insert(0, '-');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{loads, parse_int};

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
        assert_eq!(parse_int("0xdead_beef").as_deref(), Some("3735928559"));
        assert_eq!(parse_int("-0").as_deref(), Some("0"));
        assert_eq!(parse_int("+1_000").as_deref(), Some("1000"));
        assert_eq!(
            parse_int("99999999999999999999999").as_deref(),
            Some("99999999999999999999999")
        );
    }
}
