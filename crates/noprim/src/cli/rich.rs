//! The slice of `rich` (15.0.0) that Typer's help and error output goes through:
//! styled text with spans, word wrapping, padding, alignment, tables, columns and
//! panels, rendered to segments and then to a string. Each function mirrors the rich
//! method of the same name; the layout arithmetic is copied, not approximated, because
//! byte-for-byte output depends on it.
use unicode_width::UnicodeWidthChar;

// ------------------------------------------------------------------------ style

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Default,
    /// 0-15, the standard palette.
    Standard(u8),
}

/// A non-null rich `Style`. The null style is `None` wherever an `Option<Style>` is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Style {
    attributes: u16,
    set_attributes: u16,
    color: Option<Color>,
    bgcolor: Option<Color>,
}

const ATTRIBUTE_NAMES: [(&str, u16); 22] = [
    ("dim", 1),
    ("d", 1),
    ("bold", 0),
    ("b", 0),
    ("italic", 2),
    ("i", 2),
    ("underline", 3),
    ("u", 3),
    ("blink", 4),
    ("blink2", 5),
    ("reverse", 6),
    ("r", 6),
    ("conceal", 7),
    ("c", 7),
    ("strike", 8),
    ("s", 8),
    ("underline2", 9),
    ("uu", 9),
    ("frame", 10),
    ("encircle", 11),
    ("overline", 12),
    ("o", 12),
];

const SGR: [&str; 13] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "21", "51", "52", "53",
];

fn parse_color(word: &str) -> Option<Color> {
    const NAMES: [&str; 8] = [
        "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    ];
    if word == "default" {
        return Some(Color::Default);
    }
    if let Some(index) = NAMES.iter().position(|n| *n == word) {
        return Some(Color::Standard(index as u8));
    }
    if let Some(rest) = word.strip_prefix("bright_") {
        if let Some(index) = NAMES.iter().position(|n| *n == rest) {
            return Some(Color::Standard(index as u8 + 8));
        }
    }
    if let Some(rest) = word
        .strip_prefix("color(")
        .and_then(|r| r.strip_suffix(')'))
    {
        if let Ok(n) = rest.parse::<u8>() {
            if n < 16 {
                return Some(Color::Standard(n));
            }
        }
    }
    None
}

impl Style {
    /// `Style.parse`, for the words this CLI can meet. `Err` is a syntax error; `Ok(None)`
    /// is the null style.
    #[allow(clippy::result_unit_err)]
    pub fn parse(definition: &str) -> Result<Option<Style>, ()> {
        let normalized = definition.trim().to_lowercase();
        if normalized == "none" || normalized.is_empty() {
            return Ok(None);
        }
        let mut style = Style::default();
        let mut words = normalized.split_whitespace();
        while let Some(word) = words.next() {
            if word == "on" {
                let color = words.next().ok_or(())?;
                style.bgcolor = Some(parse_color(color).ok_or(())?);
            } else if word == "not" {
                let attribute = words.next().ok_or(())?;
                let bit = ATTRIBUTE_NAMES
                    .iter()
                    .find(|(n, _)| *n == attribute)
                    .ok_or(())?
                    .1;
                style.set_attributes |= 1 << bit;
                style.attributes &= !(1 << bit);
            } else if word == "link" {
                words.next().ok_or(())?;
            } else if let Some((_, bit)) = ATTRIBUTE_NAMES.iter().find(|(n, _)| *n == word) {
                style.set_attributes |= 1 << bit;
                style.attributes |= 1 << bit;
            } else {
                style.color = Some(parse_color(word).ok_or(())?);
            }
        }
        Ok(Some(style))
    }

    fn parsed(definition: &str) -> Option<Style> {
        Style::parse(definition).ok().flatten()
    }

    fn ansi_codes(&self) -> String {
        let mut sgr: Vec<String> = Vec::new();
        let attributes = self.attributes & self.set_attributes;
        for (bit, code) in SGR.iter().enumerate() {
            if attributes & (1 << bit) != 0 {
                sgr.push((*code).to_string());
            }
        }
        if let Some(color) = self.color {
            sgr.push(match color {
                Color::Default => "39".to_string(),
                Color::Standard(n) if n < 8 => (30 + n).to_string(),
                Color::Standard(n) => (82 + n).to_string(),
            });
        }
        if let Some(color) = self.bgcolor {
            sgr.push(match color {
                Color::Default => "49".to_string(),
                Color::Standard(n) if n < 8 => (40 + n).to_string(),
                Color::Standard(n) => (92 + n).to_string(),
            });
        }
        sgr.join(";")
    }

    fn without_color(&self) -> Style {
        Style {
            color: None,
            bgcolor: None,
            ..*self
        }
    }
}

/// `Style.__add__`, lifted over the null style.
pub fn add(base: Option<Style>, over: Option<Style>) -> Option<Style> {
    match (base, over) {
        (None, other) | (other, None) => other,
        (Some(a), Some(b)) => Some(Style {
            color: b.color.or(a.color),
            bgcolor: b.bgcolor.or(a.bgcolor),
            attributes: (a.attributes & !b.set_attributes) | (b.attributes & b.set_attributes),
            set_attributes: a.set_attributes | b.set_attributes,
        }),
    }
}

/// `console.get_style(name)`: Typer's theme first, then a style definition.
pub fn get_style(name: &str) -> Option<Style> {
    let definition = match name {
        "option" => "bold cyan",
        "switch" => "bold green",
        "negative_option" => "bold magenta",
        "negative_switch" => "bold red",
        "types" => "bold yellow",
        "types_sep" => "dim",
        "usage" => "yellow",
        other => other,
    };
    Style::parsed(definition)
}

// ------------------------------------------------------------------------ cells

pub fn char_width(c: char) -> usize {
    let code = c as u32;
    if code < 32 || (0x7f..0xa0).contains(&code) {
        return 0;
    }
    c.width().unwrap_or(0)
}

pub fn cell_len(text: &[char]) -> usize {
    text.iter().map(|c| char_width(*c)).sum()
}

pub fn str_cell_len(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn set_cell_size(text: &[char], total: usize) -> Vec<char> {
    let mut out = Vec::new();
    let mut size = 0;
    for c in text {
        let width = char_width(*c);
        if size + width > total {
            break;
        }
        out.push(*c);
        size += width;
    }
    out.extend(std::iter::repeat_n(' ', total - size));
    out
}

fn chop_cells(text: &[char], width: usize) -> Vec<Vec<char>> {
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut size = 0;
    for c in text {
        let w = char_width(*c);
        if size + w > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            size = 0;
        }
        line.push(*c);
        size += w;
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Python's `str.isspace`, which `\s` follows.
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\w`.
pub fn py_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// `rich._wrap.divide_line`.
fn divide_line(text: &[char], width: usize, fold: bool) -> Vec<usize> {
    let mut breaks = Vec::new();
    let mut cell_offset = 0usize;
    let mut position = 0;
    while position < text.len() {
        // re_word = \s*\S+\s*, anchored at position.
        let start = position;
        let mut end = position;
        while end < text.len() && py_isspace(text[end]) {
            end += 1;
        }
        if end == text.len() {
            break;
        }
        while end < text.len() && !py_isspace(text[end]) {
            end += 1;
        }
        let word_end = end;
        while end < text.len() && py_isspace(text[end]) {
            end += 1;
        }
        position = end;
        let word = &text[start..end];
        let word_length = cell_len(&text[start..word_end]);
        let remaining_space = width as isize - cell_offset as isize;
        if remaining_space >= word_length as isize {
            cell_offset += cell_len(word);
        } else if word_length > width {
            if fold {
                let folded = chop_cells(word, width);
                let mut start = start;
                let count = folded.len();
                for (index, line) in folded.iter().enumerate() {
                    if start != 0 {
                        breaks.push(start);
                    }
                    if index == count - 1 {
                        cell_offset = cell_len(line);
                    } else {
                        start += line.len();
                    }
                }
            } else {
                if start != 0 {
                    breaks.push(start);
                }
                cell_offset = cell_len(word);
            }
        } else if cell_offset != 0 && start != 0 {
            breaks.push(start);
            cell_offset = cell_len(word);
        }
    }
    breaks
}

// ------------------------------------------------------------------------ text

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Default,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    Fold,
    Crop,
    Ellipsis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: Option<Style>,
}

#[derive(Clone, Debug)]
pub struct Text {
    pub chars: Vec<char>,
    pub style: Option<Style>,
    pub justify: Option<Justify>,
    pub overflow: Option<Overflow>,
    pub no_wrap: Option<bool>,
    pub end: String,
    pub spans: Vec<Span>,
}

fn strip_control_codes(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| !matches!(*c as u32, 7 | 8 | 11 | 12 | 13))
        .collect()
}

impl Text {
    pub fn new(text: &str, style: Option<Style>) -> Text {
        Text {
            chars: strip_control_codes(text),
            style,
            justify: None,
            overflow: None,
            no_wrap: None,
            end: "\n".into(),
            spans: Vec::new(),
        }
    }

    pub fn plain(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    pub fn cell_len(&self) -> usize {
        cell_len(&self.chars)
    }

    fn blank_like(&self, chars: Vec<char>) -> Text {
        Text {
            chars,
            style: self.style,
            justify: self.justify,
            overflow: self.overflow,
            no_wrap: None,
            end: "\n".into(),
            spans: Vec::new(),
        }
    }

    /// The `plain` setter.
    fn set_plain(&mut self, chars: Vec<char>) {
        if chars != self.chars {
            let old_length = self.chars.len();
            self.chars = chars;
            if old_length > self.chars.len() {
                let max_offset = self.chars.len();
                self.spans = self
                    .spans
                    .iter()
                    .filter(|s| s.start < max_offset)
                    .map(|s| {
                        if s.end < max_offset {
                            s.clone()
                        } else {
                            Span {
                                end: max_offset.min(s.end),
                                ..s.clone()
                            }
                        }
                    })
                    .collect();
            }
        }
    }

    pub fn append_str(&mut self, text: &str, style: Option<Style>) {
        let sanitized = strip_control_codes(text);
        if sanitized.is_empty() {
            return;
        }
        let offset = self.len();
        if style.is_some() {
            self.spans.push(Span {
                start: offset,
                end: offset + sanitized.len(),
                style,
            });
        }
        self.chars.extend(sanitized);
    }

    pub fn append_text(&mut self, text: &Text) {
        if text.chars.is_empty() {
            return;
        }
        let offset = self.len();
        if text.style.is_some() {
            self.spans.push(Span {
                start: offset,
                end: offset + text.len(),
                style: text.style,
            });
        }
        self.chars.extend(text.chars.iter().copied());
        self.spans.extend(text.spans.iter().map(|s| Span {
            start: s.start + offset,
            end: s.end + offset,
            style: s.style,
        }));
    }

    /// `separator.join(lines)`.
    fn join(separator: &Text, lines: &[Text]) -> Text {
        let mut new_text = Text {
            spans: Vec::new(),
            chars: Vec::new(),
            ..separator.clone()
        };
        let mut offset = 0;
        let mut push = |new_text: &mut Text, text: &Text| {
            new_text.chars.extend(text.chars.iter().copied());
            if text.style.is_some() {
                new_text.spans.push(Span {
                    start: offset,
                    end: offset + text.len(),
                    style: text.style,
                });
            }
            new_text.spans.extend(text.spans.iter().map(|s| Span {
                start: s.start + offset,
                end: s.end + offset,
                style: s.style,
            }));
            offset += text.len();
        };
        for (index, line) in lines.iter().enumerate() {
            push(&mut new_text, line);
            if !separator.chars.is_empty() && index + 1 < lines.len() {
                push(&mut new_text, separator);
            }
        }
        new_text
    }

    pub fn stylize_before(&mut self, style: Option<Style>) {
        if style.is_some() && !self.chars.is_empty() {
            self.spans.insert(
                0,
                Span {
                    start: 0,
                    end: self.len(),
                    style,
                },
            );
        }
    }

    fn right_crop(&mut self, amount: usize) {
        let max_offset = self.len() - amount;
        self.spans = self
            .spans
            .iter()
            .filter(|s| s.start < max_offset)
            .map(|s| {
                if s.end < max_offset {
                    s.clone()
                } else {
                    Span {
                        end: max_offset.min(s.end),
                        ..s.clone()
                    }
                }
            })
            .collect();
        self.chars.truncate(max_offset);
    }

    pub fn pad(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let mut chars = vec![' '; count];
        chars.extend(self.chars.iter().copied());
        chars.extend(std::iter::repeat_n(' ', count));
        self.set_plain(chars);
        for span in &mut self.spans {
            span.start += count;
            span.end += count;
        }
    }

    fn rstrip_end(&mut self, size: usize) {
        let length = self.len();
        if length > size {
            let excess = length - size;
            let whitespace = self
                .chars
                .iter()
                .rev()
                .take_while(|c| py_isspace(**c))
                .count();
            if whitespace > 0 {
                self.right_crop(whitespace.min(excess));
            }
        }
    }

    pub fn truncate(&mut self, max_width: usize, overflow: Option<Overflow>, pad: bool) {
        let overflow = overflow.or(self.overflow).unwrap_or(Overflow::Fold);
        let length = self.cell_len();
        if length > max_width {
            let chars = if overflow == Overflow::Ellipsis {
                let mut chars = set_cell_size(&self.chars, max_width.saturating_sub(1));
                chars.push('…');
                chars
            } else {
                set_cell_size(&self.chars, max_width)
            };
            self.set_plain(chars);
        }
        if pad && length < max_width {
            self.chars
                .extend(std::iter::repeat_n(' ', max_width - length));
        }
    }

    pub fn expand_tabs(&mut self, tab_size: usize) {
        if !self.chars.contains(&'\t') {
            return;
        }
        let mut chars = Vec::new();
        let mut new_index = Vec::with_capacity(self.chars.len() + 1);
        let mut column = 0;
        for c in &self.chars {
            new_index.push(chars.len());
            if *c == '\n' {
                chars.push('\n');
                column = 0;
            } else if *c == '\t' {
                chars.push(' ');
                column += 1;
                let remainder = column % tab_size;
                if remainder != 0 {
                    let spaces = tab_size - remainder;
                    chars.extend(std::iter::repeat_n(' ', spaces));
                    column += spaces;
                }
            } else {
                chars.push(*c);
                column += char_width(*c);
            }
        }
        new_index.push(chars.len());
        for span in &mut self.spans {
            span.start = new_index[span.start.min(new_index.len() - 1)];
            span.end = new_index[span.end.min(new_index.len() - 1)];
        }
        self.chars = chars;
    }

    fn divide(&self, offsets: &[usize]) -> Vec<Text> {
        if offsets.is_empty() {
            return vec![self.clone()];
        }
        let mut bounds = vec![0];
        bounds.extend_from_slice(offsets);
        bounds.push(self.len());
        let ranges: Vec<(usize, usize)> = bounds.windows(2).map(|w| (w[0], w[1])).collect();
        let mut lines: Vec<Text> = ranges
            .iter()
            .map(|(s, e)| self.blank_like(self.chars[*s..*e].to_vec()))
            .collect();
        for span in &self.spans {
            for (line, (line_start, line_end)) in lines.iter_mut().zip(&ranges) {
                let new_start = (span.start as isize - *line_start as isize).max(0);
                let new_end = (span.end as isize - *line_start as isize)
                    .min((line_end - line_start) as isize);
                if new_end > new_start {
                    line.spans.push(Span {
                        start: new_start as usize,
                        end: new_end as usize,
                        style: span.style,
                    });
                }
            }
        }
        lines
    }

    /// `split("\n", allow_blank=...)`.
    fn split_lines(&self, allow_blank: bool) -> Vec<Text> {
        if !self.chars.contains(&'\n') {
            return vec![self.clone()];
        }
        let mut offsets = Vec::new();
        for (index, c) in self.chars.iter().enumerate() {
            if *c == '\n' {
                offsets.push(index);
                offsets.push(index + 1);
            }
        }
        let mut lines: Vec<Text> = self
            .divide(&offsets)
            .into_iter()
            .filter(|l| l.chars != ['\n'])
            .collect();
        if !allow_blank && self.chars.last() == Some(&'\n') {
            lines.pop();
        }
        lines
    }

    pub fn wrap(
        &self,
        width: usize,
        justify: Justify,
        overflow: Overflow,
        no_wrap: bool,
    ) -> Vec<Text> {
        let mut lines = Vec::new();
        for mut line in self.split_lines(true) {
            if line.chars.contains(&'\t') {
                line.expand_tabs(8);
            }
            let mut new_lines = if no_wrap {
                vec![line]
            } else {
                let offsets = divide_line(&line.chars, width, overflow == Overflow::Fold);
                let mut new_lines = line.divide(&offsets);
                for l in &mut new_lines {
                    l.rstrip_end(width);
                }
                new_lines
            };
            if justify == Justify::Left {
                for l in &mut new_lines {
                    l.truncate(width, Some(overflow), true);
                }
            }
            for l in &mut new_lines {
                l.truncate(width, Some(overflow), false);
            }
            lines.extend(new_lines);
        }
        lines
    }

    pub fn render(&self, end: &str) -> Vec<Segment> {
        let mut segments = Vec::new();
        let text = &self.chars;
        if self.spans.is_empty() {
            segments.push(Segment::new(text.iter().collect(), None));
        } else {
            let mut style_map = vec![self.style];
            style_map.extend(self.spans.iter().map(|s| s.style));
            let mut events: Vec<(usize, bool, usize)> = vec![(0, false, 0)];
            events.extend(
                self.spans
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (s.start, false, i + 1)),
            );
            events.extend(
                self.spans
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (s.end, true, i + 1)),
            );
            events.push((text.len(), true, 0));
            events.sort_by_key(|(offset, leaving, _)| (*offset, *leaving));
            let mut stack: Vec<usize> = Vec::new();
            for pair in events.windows(2) {
                let (offset, leaving, id) = pair[0];
                let next_offset = pair[1].0;
                if leaving {
                    if let Some(position) = stack.iter().position(|s| *s == id) {
                        stack.remove(position);
                    }
                } else {
                    stack.push(id);
                }
                if next_offset > offset {
                    let mut ids = stack.clone();
                    ids.sort();
                    let style = ids.iter().fold(None, |acc, id| add(acc, style_map[*id]));
                    segments.push(Segment::new(
                        text[offset..next_offset].iter().collect(),
                        style,
                    ));
                }
            }
        }
        if !end.is_empty() {
            segments.push(Segment::new(end.to_string(), None));
        }
        segments
    }

    fn measure(&self) -> (usize, usize) {
        let plain = self.plain();
        let max_text_width = plain
            .split(is_line_break)
            .map(str_cell_len)
            .max()
            .unwrap_or(0);
        let lines_empty = plain.is_empty();
        let max_text_width = if lines_empty { 0 } else { max_text_width };
        let min_text_width = plain
            .split(py_isspace)
            .filter(|w| !w.is_empty())
            .map(str_cell_len)
            .max()
            .unwrap_or(max_text_width);
        (min_text_width, max_text_width)
    }
}

/// `Text.from_markup` / `rich.markup.render`, without emoji codes.
pub fn from_markup(markup: &str, style: Option<Style>) -> Text {
    let chars: Vec<char> = markup.chars().collect();
    if !chars.contains(&'[') {
        return Text::new(markup, style);
    }
    let mut text = Text::new("", style);
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut position = 0;
    let mut search = 0;
    let fallback = || Text::new(markup, style);
    while search < chars.len() {
        // RE_TAGS: ((\\*)\[([a-z#/@][^[]*?)])
        let start = search;
        let mut cursor = start;
        while cursor < chars.len() && chars[cursor] == '\\' {
            cursor += 1;
        }
        let escapes = cursor - start;
        let matched = cursor + 1 < chars.len()
            && chars[cursor] == '['
            && matches!(chars[cursor + 1], 'a'..='z' | '#' | '/' | '@')
            && {
                let mut close = cursor + 1;
                while close < chars.len() && chars[close] != ']' && chars[close] != '[' {
                    close += 1;
                }
                close < chars.len() && chars[close] == ']'
            };
        if !matched {
            search += 1;
            continue;
        }
        let mut close = cursor + 1;
        while chars[close] != ']' {
            close += 1;
        }
        let end = close + 1;
        if start > position {
            let plain: String = chars[position..start].iter().collect();
            text.append_str(&plain.replace("\\[", "["), None);
        }
        let backslashes = escapes / 2;
        let escaped = escapes % 2 == 1;
        if backslashes > 0 {
            text.append_str(&"\\".repeat(backslashes), None);
        }
        if escaped {
            let literal: String = chars[cursor..end].iter().collect();
            text.append_str(&literal, None);
            position = end;
            search = end;
            continue;
        }
        let tag: String = chars[cursor + 1..close].iter().collect();
        let (name, parameters) = match tag.split_once('=') {
            Some((name, parameters)) => (name.to_string(), Some(parameters.to_string())),
            None => (tag.clone(), None),
        };
        let full = match &parameters {
            None => name.clone(),
            Some(p) => format!("{name} {p}"),
        };
        if let Some(closing) = name.strip_prefix('/') {
            let closing = closing.trim();
            let popped = if closing.is_empty() {
                stack.pop()
            } else {
                stack
                    .iter()
                    .rposition(|(_, n)| n == closing)
                    .map(|i| stack.remove(i))
            };
            let Some((open_start, open)) = popped else {
                return fallback();
            };
            spans.push(Span {
                start: open_start,
                end: text.len(),
                style: get_style(&open),
            });
        } else {
            stack.push((text.len(), full.trim().to_string()));
        }
        position = end;
        search = end;
    }
    if position < chars.len() {
        let plain: String = chars[position..].iter().collect();
        text.append_str(&plain.replace("\\[", "["), None);
    }
    let length = text.len();
    while let Some((start, open)) = stack.pop() {
        if !open.is_empty() {
            spans.push(Span {
                start,
                end: length,
                style: get_style(&open),
            });
        }
    }
    spans.reverse();
    spans.sort_by_key(|s| s.start);
    text.spans.extend(spans);
    text
}

/// `rich.markup.escape`.
pub fn escape(markup: &str) -> String {
    let chars: Vec<char> = markup.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        let start = index;
        let mut cursor = index;
        while cursor < chars.len() && chars[cursor] == '\\' {
            cursor += 1;
        }
        let is_tag = cursor + 1 < chars.len()
            && chars[cursor] == '['
            && matches!(chars[cursor + 1], 'a'..='z' | '#' | '/' | '@')
            && {
                let mut close = cursor + 1;
                while close < chars.len() && chars[close] != ']' && chars[close] != '[' {
                    close += 1;
                }
                close < chars.len() && chars[close] == ']'
            };
        if is_tag {
            let backslashes: String = chars[start..cursor].iter().collect();
            out.push_str(&backslashes);
            out.push_str(&backslashes);
            out.push('\\');
            out.push('[');
            index = cursor + 1;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    if out.ends_with('\\') && !out.ends_with("\\\\") {
        out.push('\\');
    }
    out
}

// ------------------------------------------------------------------------ highlighters

/// One regex of a `RegexHighlighter`, as a hand-written matcher: from a start position,
/// the (match end, group start, group end) of the match beginning there, if any.
type Matcher = fn(&[char], usize) -> Option<(usize, usize, usize)>;

fn dash_word(text: &[char], at: usize, double: bool) -> Option<usize> {
    let mut cursor = at;
    let dashes = if double { 2 } else { 1 };
    for _ in 0..dashes {
        if text.get(cursor) != Some(&'-') {
            return None;
        }
        cursor += 1;
    }
    let start = cursor;
    while cursor < text.len() && (py_word(text[cursor]) || (double && text[cursor] == '-')) {
        cursor += 1;
    }
    (cursor > start).then_some(cursor)
}

/// `(^|\W)(?P<name>\-\w+)(?![a-zA-Z0-9])` and its `--[\w\-]+` sibling.
fn dashed(text: &[char], position: usize, double: bool) -> Option<(usize, usize, usize)> {
    if position == 0 {
        if let Some(end) = dash_word(text, 0, double) {
            return Some((end, 0, end));
        }
    }
    if position < text.len() && !py_word(text[position]) {
        if let Some(end) = dash_word(text, position + 1, double) {
            return Some((end, position + 1, end));
        }
    }
    None
}

fn switch(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    dashed(text, position, false)
}

fn option(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    dashed(text, position, true)
}

/// `(?P<types>\<[^\>]+\>)`
fn types(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    if text.get(position) != Some(&'<') {
        return None;
    }
    let close = text[position + 1..].iter().position(|c| *c == '>')? + position + 1;
    (close > position + 1).then_some((close + 1, position, close + 1))
}

/// `(?P<usage>Usage: )`
fn usage(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    let needle: Vec<char> = "Usage: ".chars().collect();
    (text.len() >= position + needle.len() && text[position..position + needle.len()] == needle[..])
        .then_some((position + needle.len(), position, position + needle.len()))
}

/// `^(?P<types_sep>(\[|<))`
fn types_open(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    (position == 0 && matches!(text.first(), Some('[') | Some('<'))).then_some((1, 0, 1))
}

/// `(?P<types_sep>\|)`
fn types_bar(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    (text.get(position) == Some(&'|')).then_some((position + 1, position, position + 1))
}

/// `(?P<types_sep>(\]|>))(\.\.\.)?$`
fn types_close(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    if !matches!(text.get(position), Some(']') | Some('>')) {
        return None;
    }
    let at_end = |at: usize| at == text.len() || (at + 1 == text.len() && text[at] == '\n');
    let after = position + 1;
    if text.len() >= after + 3 && text[after..after + 3] == ['.', '.', '.'] && at_end(after + 3) {
        return Some((after + 3, position, after));
    }
    at_end(after).then_some((after, position, after))
}

fn highlight_regex(text: &mut Text, matcher: Matcher, name: &str) {
    let chars = text.chars.clone();
    let mut position = 0;
    while position <= chars.len() {
        match matcher(&chars, position) {
            Some((end, group_start, group_end)) => {
                if group_end > group_start {
                    text.spans.push(Span {
                        start: group_start,
                        end: group_end,
                        style: get_style(name),
                    });
                }
                position = if end > position { end } else { position + 1 };
            }
            None => position += 1,
        }
    }
}

pub fn option_highlighter(text: &Text) -> Text {
    let mut text = text.clone();
    highlight_regex(&mut text, switch, "switch");
    highlight_regex(&mut text, option, "option");
    highlight_regex(&mut text, types, "types");
    highlight_regex(&mut text, usage, "usage");
    text
}

pub fn negative_highlighter(text: &Text) -> Text {
    let mut text = text.clone();
    highlight_regex(&mut text, switch, "negative_switch");
    highlight_regex(&mut text, option, "negative_option");
    text
}

pub fn types_highlighter(text: &Text) -> Text {
    let mut text = text.clone();
    highlight_regex(&mut text, types_open, "types_sep");
    highlight_regex(&mut text, types_bar, "types_sep");
    highlight_regex(&mut text, types_close, "types_sep");
    text
}

// ------------------------------------------------------------------------ segments

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub style: Option<Style>,
}

impl Segment {
    pub fn new(text: String, style: Option<Style>) -> Segment {
        Segment { text, style }
    }

    fn line() -> Segment {
        Segment::new("\n".into(), None)
    }

    fn cell_length(&self) -> usize {
        str_cell_len(&self.text)
    }
}

fn apply_style(segments: Vec<Segment>, style: Option<Style>) -> Vec<Segment> {
    if style.is_none() {
        return segments;
    }
    segments
        .into_iter()
        .map(|s| Segment {
            style: add(style, s.style),
            text: s.text,
        })
        .collect()
}

fn adjust_line_length(
    line: &[Segment],
    length: usize,
    style: Option<Style>,
    pad: bool,
) -> Vec<Segment> {
    let line_length: usize = line.iter().map(Segment::cell_length).sum();
    if line_length < length {
        let mut new_line = line.to_vec();
        if pad {
            new_line.push(Segment::new(" ".repeat(length - line_length), style));
        }
        new_line
    } else if line_length > length {
        let mut new_line = Vec::new();
        let mut so_far = 0;
        for segment in line {
            let segment_length = segment.cell_length();
            if so_far + segment_length < length {
                new_line.push(segment.clone());
                so_far += segment_length;
            } else {
                let chars: Vec<char> = segment.text.chars().collect();
                new_line.push(Segment::new(
                    set_cell_size(&chars, length - so_far).into_iter().collect(),
                    segment.style,
                ));
                break;
            }
        }
        new_line
    } else {
        line.to_vec()
    }
}

/// `Segment.split_lines_terminator`: lines, each with whether a newline ended it.
fn split_lines_terminator(segments: Vec<Segment>) -> Vec<(Vec<Segment>, bool)> {
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for segment in segments {
        if segment.text.contains('\n') {
            let mut rest = segment.text.as_str();
            while !rest.is_empty() {
                let (part, newline, remainder) = match rest.find('\n') {
                    Some(i) => (&rest[..i], true, &rest[i + 1..]),
                    None => (rest, false, ""),
                };
                if !part.is_empty() {
                    line.push(Segment::new(part.to_string(), segment.style));
                }
                if newline {
                    lines.push((std::mem::take(&mut line), true));
                }
                rest = remainder;
            }
        } else {
            line.push(segment);
        }
    }
    if !line.is_empty() {
        lines.push((line, false));
    }
    lines
}

fn split_and_crop_lines(
    segments: Vec<Segment>,
    length: usize,
    style: Option<Style>,
    pad: bool,
) -> Vec<Vec<Segment>> {
    split_lines_terminator(segments)
        .into_iter()
        .map(|(line, _)| adjust_line_length(&line, length, style, pad))
        .collect()
}

fn set_shape(lines: &[Vec<Segment>], width: usize, height: usize) -> Vec<Vec<Segment>> {
    let mut shaped: Vec<Vec<Segment>> = lines
        .iter()
        .map(|l| adjust_line_length(l, width, None, true))
        .collect();
    while shaped.len() < height {
        shaped.push(vec![Segment::new(" ".repeat(width), None)]);
    }
    shaped
}

fn line_length(line: &[Segment]) -> usize {
    line.iter().map(Segment::cell_length).sum()
}

// ------------------------------------------------------------------------ renderables

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub max_width: usize,
    pub justify: Option<Justify>,
    pub overflow: Option<Overflow>,
    pub no_wrap: bool,
}

impl Options {
    fn width(self, width: usize) -> Options {
        Options {
            max_width: width,
            ..self
        }
    }
}

#[derive(Clone, Debug)]
pub struct Column {
    pub width: Option<usize>,
    pub ratio: Option<usize>,
    pub no_wrap: bool,
    pub style: Option<Style>,
    pub cells: Vec<Renderable>,
}

impl Column {
    pub fn new() -> Column {
        Column {
            width: None,
            ratio: None,
            no_wrap: false,
            style: None,
            cells: Vec::new(),
        }
    }
}

impl Default for Column {
    fn default() -> Self {
        Column::new()
    }
}

#[derive(Clone, Debug)]
pub struct Table {
    pub columns: Vec<Column>,
    pub rows: usize,
    /// (top, right, bottom, left)
    pub padding: (usize, usize, usize, usize),
    pub collapse_padding: bool,
    pub pad_edge: bool,
    pub expand: bool,
}

impl Table {
    pub fn new(expand: bool) -> Table {
        Table {
            columns: Vec::new(),
            rows: 0,
            padding: (0, 1, 0, 1),
            collapse_padding: false,
            pad_edge: false,
            expand,
        }
    }

    pub fn grid() -> Table {
        Table {
            columns: Vec::new(),
            rows: 0,
            padding: (0, 1, 0, 1),
            collapse_padding: true,
            pad_edge: false,
            expand: false,
        }
    }

    pub fn add_row(&mut self, cells: Vec<Option<Renderable>>) {
        for (index, cell) in cells.into_iter().enumerate() {
            if index == self.columns.len() {
                let mut column = Column::new();
                column.cells = (0..self.rows)
                    .map(|_| Renderable::Text(Text::new("", None)))
                    .collect();
                self.columns.push(column);
            }
            self.columns[index]
                .cells
                .push(cell.unwrap_or_else(|| Renderable::Text(Text::new("", None))));
        }
        let rows = self.rows + 1;
        for column in &mut self.columns {
            while column.cells.len() < rows {
                column.cells.push(Renderable::Text(Text::new("", None)));
            }
        }
        self.rows = rows;
    }

    fn padding_width(&self, index: usize) -> usize {
        let (_, mut right, _, mut left) = self.padding;
        if self.collapse_padding {
            left = 0;
            right = right.abs_diff(left);
        }
        if !self.pad_edge {
            if index == 0 {
                left = 0;
            }
            if index == self.columns.len() - 1 {
                right = 0;
            }
        }
        left + right
    }

    fn cells(&self, index: usize) -> Vec<Renderable> {
        let column = &self.columns[index];
        let first_column = index == 0;
        let last_column = index == self.columns.len() - 1;
        let count = column.cells.len();
        column
            .cells
            .iter()
            .enumerate()
            .map(|(row, cell)| {
                let (mut top, mut right, mut bottom, mut left) = self.padding;
                let (first_row, last_row) = (row == 0, row == count - 1);
                if self.collapse_padding {
                    if !first_column {
                        left = left.saturating_sub(right);
                    }
                    if !last_row {
                        bottom = top.saturating_sub(bottom);
                    }
                }
                if !self.pad_edge {
                    if first_column {
                        left = 0;
                    }
                    if last_column {
                        right = 0;
                    }
                    if first_row {
                        top = 0;
                    }
                    if last_row {
                        bottom = 0;
                    }
                }
                if self.padding == (0, 0, 0, 0) {
                    cell.clone()
                } else {
                    Renderable::Padding(Box::new(cell.clone()), (top, right, bottom, left))
                }
            })
            .collect()
    }

    fn measure_column(&self, options: Options, index: usize) -> (usize, usize) {
        let max_width = options.max_width;
        if max_width < 1 {
            return (0, 0);
        }
        let padding_width = self.padding_width(index);
        if let Some(width) = self.columns[index].width {
            let w = width + padding_width;
            return (w.min(max_width), w.min(max_width));
        }
        let measurements: Vec<(usize, usize)> = self
            .cells(index)
            .iter()
            .map(|c| measure(options, c))
            .collect();
        let minimum = measurements.iter().map(|m| m.0).max().unwrap_or(1);
        let maximum = measurements.iter().map(|m| m.1).max().unwrap_or(max_width);
        (minimum.min(max_width), maximum.min(max_width))
    }

    fn calculate_column_widths(&self, options: Options) -> Vec<usize> {
        let max_width = options.max_width;
        let ranges: Vec<(usize, usize)> = (0..self.columns.len())
            .map(|i| self.measure_column(options, i))
            .collect();
        let mut widths: Vec<usize> = ranges
            .iter()
            .map(|r| if r.1 == 0 { 1 } else { r.1 })
            .collect();
        if self.expand {
            let ratios: Vec<usize> = self.columns.iter().filter_map(|c| c.ratio).collect();
            if ratios.iter().any(|r| *r != 0) {
                let fixed: Vec<usize> = self
                    .columns
                    .iter()
                    .zip(&ranges)
                    .map(|(c, r)| if c.ratio.is_some() { 0 } else { r.1 })
                    .collect();
                let flex_minimum: Vec<usize> = self
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.ratio.is_some())
                    .map(|(i, c)| c.width.unwrap_or(1) + self.padding_width(i))
                    .collect();
                let flexible_width = max_width as isize - fixed.iter().sum::<usize>() as isize;
                let flex_widths = ratio_distribute(flexible_width, &ratios, Some(&flex_minimum));
                let mut iter = flex_widths.into_iter();
                for (index, column) in self.columns.iter().enumerate() {
                    if column.ratio.is_some() {
                        widths[index] = (fixed[index] as isize + iter.next().unwrap()) as usize;
                    }
                }
            }
        }
        let mut table_width: usize = widths.iter().sum();
        if table_width > max_width {
            let wrapable: Vec<bool> = self
                .columns
                .iter()
                .map(|c| c.width.is_none() && !c.no_wrap)
                .collect();
            widths = collapse_widths(widths, &wrapable, max_width);
            table_width = widths.iter().sum();
            if table_width > max_width {
                let excess = table_width - max_width;
                widths = ratio_reduce(excess, &vec![1; widths.len()], &widths.clone(), &widths);
                table_width = widths.iter().sum();
            }
            widths = widths
                .iter()
                .enumerate()
                .map(|(i, w)| self.measure_column(options.width(*w), i).1)
                .collect();
        }
        if table_width < max_width && self.expand {
            let pad_widths = ratio_distribute((max_width - table_width) as isize, &widths, None);
            widths = widths
                .iter()
                .zip(pad_widths)
                .map(|(w, p)| (*w as isize + p) as usize)
                .collect();
        }
        widths
    }

    fn render(&self, options: Options) -> Vec<Segment> {
        if self.columns.is_empty() {
            return vec![Segment::line()];
        }
        let widths = self.calculate_column_widths(options);
        let columns_cells: Vec<Vec<Renderable>> =
            (0..self.columns.len()).map(|i| self.cells(i)).collect();
        let mut segments = Vec::new();
        #[allow(clippy::needless_range_loop)]
        for row in 0..self.rows {
            let mut cells: Vec<Vec<Vec<Segment>>> = Vec::new();
            for (index, width) in widths.iter().enumerate() {
                let column = &self.columns[index];
                let cell_options = Options {
                    max_width: *width,
                    justify: Some(Justify::Left),
                    overflow: Some(Overflow::Ellipsis),
                    no_wrap: column.no_wrap,
                };
                cells.push(render_lines(
                    &columns_cells[index][row],
                    cell_options,
                    column.style,
                    true,
                ));
            }
            let row_height = cells.iter().map(|c| c.len()).max().unwrap_or(0);
            let height = row_height.max(1);
            let shaped: Vec<Vec<Vec<Segment>>> = cells
                .iter()
                .enumerate()
                .map(|(index, lines)| {
                    let mut lines = lines.clone();
                    while lines.len() < row_height {
                        lines.push(vec![Segment::new(
                            " ".repeat(widths[index]),
                            self.columns[index].style,
                        )]);
                    }
                    set_shape(&lines, widths[index], height)
                })
                .collect();
            for line_no in 0..height {
                for cell in &shaped {
                    segments.extend(cell[line_no].iter().cloned());
                }
                segments.push(Segment::line());
            }
        }
        segments
    }
}

fn collapse_widths(mut widths: Vec<usize>, wrapable: &[bool], max_width: usize) -> Vec<usize> {
    let mut total_width: usize = widths.iter().sum();
    let mut excess_width = total_width as isize - max_width as isize;
    if wrapable.iter().any(|w| *w) {
        while total_width != 0 && excess_width > 0 {
            let max_column = widths
                .iter()
                .zip(wrapable)
                .filter(|(_, w)| **w)
                .map(|(w, _)| *w)
                .max()
                .unwrap();
            let second_max_column = widths
                .iter()
                .zip(wrapable)
                .map(|(w, a)| if *a && *w != max_column { *w } else { 0 })
                .max()
                .unwrap_or(0);
            let column_difference = max_column - second_max_column;
            let ratios: Vec<usize> = widths
                .iter()
                .zip(wrapable)
                .map(|(w, a)| usize::from(*w == max_column && *a))
                .collect();
            if !ratios.iter().any(|r| *r != 0) || column_difference == 0 {
                break;
            }
            let max_reduce = vec![(excess_width as usize).min(column_difference); widths.len()];
            widths = ratio_reduce(excess_width as usize, &ratios, &max_reduce, &widths);
            total_width = widths.iter().sum();
            excess_width = total_width as isize - max_width as isize;
        }
    }
    widths
}

fn ratio_reduce(
    total: usize,
    ratios: &[usize],
    maximums: &[usize],
    values: &[usize],
) -> Vec<usize> {
    let ratios: Vec<usize> = ratios
        .iter()
        .zip(maximums)
        .map(|(r, m)| if *m != 0 { *r } else { 0 })
        .collect();
    let mut total_ratio: usize = ratios.iter().sum();
    if total_ratio == 0 {
        return values.to_vec();
    }
    let mut total_remaining = total as isize;
    let mut result = Vec::new();
    for ((ratio, maximum), value) in ratios.iter().zip(maximums).zip(values) {
        if *ratio != 0 && total_ratio > 0 {
            let share = ((*ratio as isize * total_remaining) as f64 / total_ratio as f64)
                .round_ties_even() as isize;
            let distributed = (*maximum as isize).min(share);
            result.push((*value as isize - distributed) as usize);
            total_remaining -= distributed;
            total_ratio -= ratio;
        } else {
            result.push(*value);
        }
    }
    result
}

fn ratio_distribute(total: isize, ratios: &[usize], minimums: Option<&[usize]>) -> Vec<isize> {
    let ratios: Vec<usize> = match minimums {
        Some(minimums) => ratios
            .iter()
            .zip(minimums)
            .map(|(r, m)| if *m != 0 { *r } else { 0 })
            .collect(),
        None => ratios.to_vec(),
    };
    let mut total_ratio: usize = ratios.iter().sum();
    let mut total_remaining = total;
    let mut distributed_total = Vec::new();
    let zeros = vec![0; ratios.len()];
    let minimums = minimums.unwrap_or(&zeros);
    for (ratio, minimum) in ratios.iter().zip(minimums) {
        let distributed = if total_ratio > 0 {
            (*minimum as isize).max(
                ((*ratio as isize * total_remaining) as f64 / total_ratio as f64).ceil() as isize,
            )
        } else {
            total_remaining
        };
        distributed_total.push(distributed);
        total_ratio -= ratio;
        total_remaining -= distributed;
    }
    distributed_total
}

#[derive(Clone, Debug)]
pub enum Renderable {
    Text(Text),
    /// (top, right, bottom, left); always `expand=True`.
    Padding(Box<Renderable>, (usize, usize, usize, usize)),
    Columns(Vec<Renderable>),
    /// `@group()`: renders each in turn, measured as a whole.
    Group(Vec<Renderable>),
    /// `Align(renderable, "left", pad=False)`.
    AlignLeft(Box<Renderable>),
    Constrain(Box<Renderable>, usize),
    Table(Table),
    Panel(Panel),
}

#[derive(Clone, Debug)]
pub struct Panel {
    pub renderable: Box<Renderable>,
    pub title: String,
    pub border_style: Option<Style>,
}

fn measurement_get(options: Options, renderable: &Renderable) -> (usize, usize) {
    let max_width = options.max_width;
    if max_width < 1 {
        return (0, 0);
    }
    let raw = match renderable {
        Renderable::Columns(_) | Renderable::Table(_) | Renderable::Panel(_) => {
            return (0, max_width)
        }
        Renderable::Text(text) => text.measure(),
        Renderable::Padding(inner, (_, right, _, left)) => {
            let extra = left + right;
            if max_width < extra + 1 {
                (max_width, max_width)
            } else {
                let (lo, hi) = measurement_get(options, inner);
                ((lo + extra).min(max_width), (hi + extra).min(max_width))
            }
        }
        Renderable::Group(items) => {
            if items.is_empty() {
                (0, 0)
            } else {
                let ms: Vec<(usize, usize)> =
                    items.iter().map(|i| measurement_get(options, i)).collect();
                (
                    ms.iter().map(|m| m.0).max().unwrap(),
                    ms.iter().map(|m| m.1).max().unwrap(),
                )
            }
        }
        Renderable::AlignLeft(inner) => measurement_get(options, inner),
        Renderable::Constrain(inner, width) => measurement_get(options.width(*width), inner),
    };
    // normalize, with_maximum, guard, normalize
    let normalize = |(lo, hi): (usize, usize)| (lo.min(hi), hi.max(lo.min(hi)));
    let (lo, hi) = normalize(raw);
    let (lo, hi) = (lo.min(max_width), hi.min(max_width));
    if hi < 1 {
        return (0, 0);
    }
    normalize((lo, hi))
}

fn measure(options: Options, renderable: &Renderable) -> (usize, usize) {
    measurement_get(options, renderable)
}

pub fn render(renderable: &Renderable, options: Options) -> Vec<Segment> {
    if options.max_width < 1 {
        return Vec::new();
    }
    match renderable {
        Renderable::Text(text) => {
            let justify = text.justify.or(options.justify).unwrap_or(Justify::Default);
            let overflow = text.overflow.or(options.overflow).unwrap_or(Overflow::Fold);
            let no_wrap = text.no_wrap.unwrap_or(options.no_wrap);
            let lines = text.wrap(options.max_width, justify, overflow, no_wrap);
            let joined = Text::join(&Text::new("\n", None), &lines);
            joined.render(&text.end)
        }
        Renderable::Padding(inner, (top, right, bottom, left)) => {
            let width = options.max_width;
            let inner_options = options.width(width.saturating_sub(left + right));
            let lines = render_lines(inner, inner_options, None, true);
            let mut segments = Vec::new();
            let blank = Segment::new(format!("{}\n", " ".repeat(width)), None);
            for _ in 0..*top {
                segments.push(blank.clone());
            }
            for line in lines {
                if *left > 0 {
                    segments.push(Segment::new(" ".repeat(*left), None));
                }
                segments.extend(line);
                if *right > 0 {
                    segments.push(Segment::new(" ".repeat(*right), None));
                }
                segments.push(Segment::line());
            }
            for _ in 0..*bottom {
                segments.push(blank.clone());
            }
            segments
        }
        Renderable::Group(items) => items.iter().flat_map(|i| render(i, options)).collect(),
        Renderable::Constrain(inner, width) => {
            render(inner, options.width((*width).min(options.max_width)))
        }
        Renderable::AlignLeft(inner) => {
            let width = measure(options, inner).1;
            let rendered = render(&Renderable::Constrain(inner.clone(), width), options);
            let lines: Vec<Vec<Segment>> = split_lines_terminator(rendered)
                .into_iter()
                .map(|(l, _)| l)
                .collect();
            let shape_width = lines.iter().map(|l| line_length(l)).max().unwrap_or(0);
            let lines = set_shape(&lines, shape_width, lines.len());
            let mut segments = Vec::new();
            for line in lines {
                segments.extend(line);
                segments.push(Segment::line());
            }
            segments
        }
        Renderable::Columns(items) => render_columns(items, options),
        Renderable::Table(table) => table.render(options),
        Renderable::Panel(panel) => render_panel(panel, options),
    }
}

pub fn render_lines(
    renderable: &Renderable,
    options: Options,
    style: Option<Style>,
    pad: bool,
) -> Vec<Vec<Segment>> {
    let segments = apply_style(render(renderable, options), style);
    split_and_crop_lines(segments, options.max_width, style, pad)
}

fn render_columns(items: &[Renderable], options: Options) -> Vec<Segment> {
    if items.is_empty() {
        return Vec::new();
    }
    let width_padding = 1;
    let max_width = options.max_width;
    let widths_of: Vec<usize> = items.iter().map(|r| measure(options, r).1).collect();
    let mut column_count = items.len();
    let cells_for = |column_count: usize| -> Vec<(usize, Option<&Renderable>)> {
        let mut cells: Vec<(usize, Option<&Renderable>)> = widths_of
            .iter()
            .copied()
            .zip(items.iter().map(Some))
            .collect();
        if !items.len().is_multiple_of(column_count) {
            for _ in 0..column_count - items.len() % column_count {
                cells.push((0, None));
            }
        }
        cells
    };
    while column_count > 1 {
        let mut widths: std::collections::BTreeMap<usize, usize> =
            std::collections::BTreeMap::new();
        let mut column_no = 0;
        let mut broke = false;
        for (renderable_width, _) in cells_for(column_count) {
            let entry = widths.entry(column_no).or_insert(0);
            *entry = (*entry).max(renderable_width);
            let total_width = widths.values().sum::<usize>() + width_padding * (widths.len() - 1);
            if total_width > max_width {
                column_count = widths.len() - 1;
                broke = true;
                break;
            }
            column_no = (column_no + 1) % column_count;
        }
        if !broke {
            break;
        }
    }
    let column_count = column_count.max(1);
    let mut table = Table::grid();
    let cells = cells_for(column_count);
    for chunk in cells.chunks(column_count) {
        table.add_row(chunk.iter().map(|(_, r)| r.cloned()).collect());
    }
    table.render(options)
}

fn render_panel(panel: &Panel, options: Options) -> Vec<Segment> {
    let border_style = panel.border_style;
    let renderable = Renderable::Padding(panel.renderable.clone(), (0, 1, 0, 1));
    let width = options.max_width;
    let mut title = from_markup(&panel.title, None);
    title.end = String::new();
    title.chars = title
        .chars
        .iter()
        .map(|c| if *c == '\n' { ' ' } else { *c })
        .collect();
    title.no_wrap = Some(true);
    title.expand_tabs(8);
    title.pad(1);
    title.stylize_before(border_style);
    let mut child_width = width.saturating_sub(2);
    child_width = (options.max_width.saturating_sub(2)).min(child_width.max(title.cell_len() + 2));
    let width = child_width + 2;
    let child_options = Options {
        max_width: child_width,
        ..options
    };
    let lines = render_lines(&renderable, child_options, None, true);
    let mut segments = Vec::new();
    if width <= 4 {
        segments.push(Segment::new(
            format!("╭{}╮", "─".repeat(width - 2)),
            border_style,
        ));
    } else {
        let mut text = title.clone();
        text.truncate(width - 4, None, false);
        let excess = (width - 4).saturating_sub(text.cell_len());
        let mut aligned = text;
        if excess > 0 {
            let mut assembled = Text::new("", None);
            assembled.no_wrap = Some(true);
            assembled.end = String::new();
            assembled.append_text(&aligned);
            assembled.append_str(&"─".repeat(excess), border_style);
            aligned = assembled;
        }
        segments.push(Segment::new("╭─".into(), border_style));
        segments.extend(render(
            &Renderable::Text(aligned),
            child_options.width(width - 4),
        ));
        segments.push(Segment::new("─╮".into(), border_style));
    }
    segments.push(Segment::line());
    for line in lines {
        segments.push(Segment::new("│".into(), border_style));
        segments.extend(line);
        segments.push(Segment::new("│".into(), border_style));
        segments.push(Segment::line());
    }
    segments.push(Segment::new(
        format!("╰{}╯", "─".repeat(width - 2)),
        border_style,
    ));
    segments.push(Segment::line());
    segments
}

// ------------------------------------------------------------------------ console

/// What rich decides about a stream: its width and whether, and how, to colour it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Console {
    pub width: usize,
    pub color: bool,
    pub no_color: bool,
}

impl Console {
    fn options(&self) -> Options {
        Options {
            max_width: self.width,
            justify: None,
            overflow: None,
            no_wrap: false,
        }
    }

    /// `console.print(renderable, style=style)`, returned rather than written.
    pub fn print(&self, renderable: &Renderable, style: Option<Style>) -> String {
        let rendered = render(renderable, self.options());
        let mut segments = Vec::new();
        if style.is_none() {
            segments = rendered;
        } else {
            for (line, newline) in split_lines_terminator(rendered) {
                segments.extend(apply_style(line, style));
                if newline {
                    segments.push(Segment::line());
                }
            }
        }
        // crop=True: split_and_crop_lines(..., pad=False), keeping newlines.
        let mut cropped = Vec::new();
        for (line, newline) in split_lines_terminator(segments) {
            cropped.extend(adjust_line_length(&line, self.width, None, false));
            if newline {
                cropped.push(Segment::line());
            }
        }
        self.render_buffer(&cropped)
    }

    fn render_buffer(&self, segments: &[Segment]) -> String {
        let mut out = String::new();
        for segment in segments {
            match segment.style {
                Some(style) if self.color && !segment.text.is_empty() => {
                    let style = if self.no_color {
                        style.without_color()
                    } else {
                        style
                    };
                    let codes = style.ansi_codes();
                    if codes.is_empty() {
                        out.push_str(&segment.text);
                    } else {
                        out.push_str(&format!("\x1b[{codes}m{}\x1b[0m", segment.text));
                    }
                }
                _ => out.push_str(&segment.text),
            }
        }
        out
    }

    /// `console.print(str, style=style)`: markup, then the console's highlighter.
    pub fn print_markup(&self, markup: &str, style: Option<Style>) -> String {
        let marked = from_markup(markup, None);
        let mut highlighted = option_highlighter(&Text::new(&marked.plain(), None));
        highlighted.spans.extend(marked.spans.iter().cloned());
        self.print(&Renderable::Text(highlighted), style)
    }
}
