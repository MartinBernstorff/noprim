//! The slice of `rich` (15.0.0) that Typer's help and error output goes through.
//!
//! Styled text with spans, word wrapping, padding, alignment, tables, columns and
//! panels, rendered to segments and then to a string. Each function mirrors the rich
//! method of the same name; the layout arithmetic is copied, not approximated, because
//! byte-for-byte output depends on it.
use core::cmp::Ordering;
use core::fmt::Write as _;
use core::{iter, mem};
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthChar as _;

// ------------------------------------------------------------------------ style

/// A colour rich can set: the terminal's default, or one of the standard sixteen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// `default`: whatever the terminal uses.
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

/// Each attribute word and the bit it sets, as rich's `STYLE_ATTRIBUTES` lists them.
const ATTRIBUTE_NAMES: [(&str, u16); 22] = [
    ("dim", 0x0002),
    ("d", 0x0002),
    ("bold", 0x0001),
    ("b", 0x0001),
    ("italic", 0x0004),
    ("i", 0x0004),
    ("underline", 0x0008),
    ("u", 0x0008),
    ("blink", 0x0010),
    ("blink2", 0x0020),
    ("reverse", 0x0040),
    ("r", 0x0040),
    ("conceal", 0x0080),
    ("c", 0x0080),
    ("strike", 0x0100),
    ("s", 0x0100),
    ("underline2", 0x0200),
    ("uu", 0x0200),
    ("frame", 0x0400),
    ("encircle", 0x0800),
    ("overline", 0x1000),
    ("o", 0x1000),
];

/// The SGR parameter of each attribute bit, in bit order.
const SGR: [(u16, &str); 13] = [
    (0x0001, "1"),
    (0x0002, "2"),
    (0x0004, "3"),
    (0x0008, "4"),
    (0x0010, "5"),
    (0x0020, "6"),
    (0x0040, "7"),
    (0x0080, "8"),
    (0x0100, "9"),
    (0x0200, "21"),
    (0x0400, "51"),
    (0x0800, "52"),
    (0x1000, "53"),
];

/// The standard colour names, in palette order.
const COLOR_NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// The palette index of a standard colour name.
fn color_index(name: &str) -> Option<u8> {
    COLOR_NAMES
        .iter()
        .zip(0_u8..)
        .find(|(candidate, _)| **candidate == name)
        .map(|(_, index)| index)
}

/// `Color.parse`, for the names, `bright_` names and `color(n)` below 16.
fn parse_color(word: &str) -> Option<Color> {
    if word == "default" {
        return Some(Color::Default);
    }
    if let Some(index) = color_index(word) {
        return Some(Color::Standard(index));
    }
    if let Some(index) = word.strip_prefix("bright_").and_then(color_index) {
        return Some(Color::Standard(index.strict_add(8)));
    }
    word.strip_prefix("color(")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|number| number.parse::<u8>().ok())
        .filter(|number| *number < 16)
        .map(Color::Standard)
}

/// The SGR parameter that selects `color`, given the code of black and of bright black.
fn color_code(color: Color, default: &str, normal: u8, bright: u8) -> String {
    match color {
        Color::Default => default.to_owned(),
        Color::Standard(index) if index < 8 => normal.strict_add(index).to_string(),
        Color::Standard(index) => bright.strict_add(index).to_string(),
    }
}

impl Style {
    /// `Style.parse`, for the words this CLI can meet. `Err` is a syntax error; `Ok(None)`
    /// is the null style.
    fn parse(definition: &str) -> Result<Option<Self>, ()> {
        let normalized = definition.trim().to_lowercase();
        if normalized == "none" || normalized.is_empty() {
            return Ok(None);
        }
        let mut style = Self::default();
        let mut words = normalized.split_whitespace();
        while let Some(word) = words.next() {
            if word == "on" {
                let color = words.next().ok_or(())?;
                style.bgcolor = Some(parse_color(color).ok_or(())?);
            } else if word == "not" {
                let attribute = words.next().ok_or(())?;
                let bit = attribute_bit(attribute).ok_or(())?;
                style.set_attributes |= bit;
                style.attributes &= !bit;
            } else if word == "link" {
                let _target: &str = words.next().ok_or(())?;
            } else if let Some(bit) = attribute_bit(word) {
                style.set_attributes |= bit;
                style.attributes |= bit;
            } else {
                style.color = Some(parse_color(word).ok_or(())?);
            }
        }
        Ok(Some(style))
    }

    /// The style `definition` names, or `None` for the null style or a syntax error.
    fn parsed(definition: &str) -> Option<Self> {
        Self::parse(definition).ok().flatten()
    }

    /// The `;`-joined SGR parameters that switch this style on.
    fn ansi_codes(self) -> String {
        let attributes = self.attributes & self.set_attributes;
        let mut sgr: Vec<String> = SGR
            .iter()
            .filter(|(bit, _)| attributes & bit != 0)
            .map(|(_, code)| (*code).to_owned())
            .collect();
        if let Some(color) = self.color {
            sgr.push(color_code(color, "39", 30, 82));
        }
        if let Some(color) = self.bgcolor {
            sgr.push(color_code(color, "49", 40, 92));
        }
        sgr.join(";")
    }

    /// The same style with both colours removed, as `NO_COLOR` renders it.
    const fn without_color(self) -> Self {
        Self {
            color: None,
            bgcolor: None,
            ..self
        }
    }
}

/// The bit an attribute word sets.
fn attribute_bit(word: &str) -> Option<u16> {
    ATTRIBUTE_NAMES
        .iter()
        .find(|(name, _)| *name == word)
        .map(|(_, bit)| *bit)
}

/// `Style.__add__`, lifted over the null style.
#[must_use]
pub fn add(base: Option<Style>, over: Option<Style>) -> Option<Style> {
    match (base, over) {
        (None, other) | (other, None) => other,
        (Some(below), Some(above)) => {
            let kept = below.attributes & !above.set_attributes;
            let overridden = above.attributes & above.set_attributes;
            Some(Style {
                color: above.color.or(below.color),
                bgcolor: above.bgcolor.or(below.bgcolor),
                attributes: kept | overridden,
                set_attributes: below.set_attributes | above.set_attributes,
            })
        }
    }
}

/// `console.get_style(name)`: Typer's theme first, then a style definition.
#[must_use]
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

/// `rich.cells.get_character_cell_size`: how many terminal cells `character` takes.
#[must_use]
pub fn char_width(character: char) -> usize {
    if character < ' ' || ('\u{7f}'..'\u{a0}').contains(&character) {
        return 0;
    }
    character.width().unwrap_or(0)
}

/// `rich.cells.cell_len` of a character slice.
#[must_use]
pub fn cell_len(text: &[char]) -> usize {
    text.iter().map(|character| char_width(*character)).sum()
}

/// `rich.cells.cell_len` of a string.
#[must_use]
pub fn str_cell_len(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// `rich.cells.set_cell_size`: crop or pad `text` to exactly `total` cells.
fn set_cell_size(text: &[char], total: usize) -> Vec<char> {
    let mut out = Vec::new();
    let mut size = 0_usize;
    for character in text {
        let width = char_width(*character);
        if size.strict_add(width) > total {
            break;
        }
        out.push(*character);
        size = size.strict_add(width);
    }
    out.extend(iter::repeat_n(' ', total.strict_sub(size)));
    out
}

/// `rich.cells.chop_cells`: `text` broken into lines of at most `width` cells.
fn chop_cells(text: &[char], width: usize) -> Vec<Vec<char>> {
    let mut lines = Vec::new();
    let mut line = Vec::new();
    let mut size = 0_usize;
    for character in text {
        let ch_width = char_width(*character);
        if size.strict_add(ch_width) > width && !line.is_empty() {
            lines.push(mem::take(&mut line));
            size = 0;
        }
        line.push(*character);
        size = size.strict_add(ch_width);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Python's `str.isspace`, which `\s` follows.
#[must_use]
pub fn py_isspace(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// Python's `\w`.
#[must_use]
pub fn py_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// Whether `str.splitlines` breaks at `character`.
const fn is_line_break(character: char) -> bool {
    matches!(
        character,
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

/// The end of the run of characters from `start` that satisfy `keep`.
fn run_end(text: &[char], start: usize, keep: fn(char) -> bool) -> usize {
    text.get(start..).map_or(start, |rest| {
        start.strict_add(
            rest.iter()
                .take_while(|character| keep(**character))
                .count(),
        )
    })
}

/// `rich._wrap.divide_line`'s state: where lines break, and how full the current one is.
struct LineDivider {
    width: usize,
    fold: bool,
    breaks: Vec<usize>,
    cell_offset: usize,
}

impl LineDivider {
    /// Places the word at `start`, whose non-space part is `word_length` cells wide.
    fn place(&mut self, word: &[char], start: usize, word_length: usize) {
        if self.cell_offset.strict_add(word_length) <= self.width {
            self.cell_offset = self.cell_offset.strict_add(cell_len(word));
            return;
        }
        if word_length > self.width {
            if self.fold {
                self.fold_word(word, start);
            } else {
                self.break_at(start);
                self.cell_offset = cell_len(word);
            }
            return;
        }
        if self.cell_offset != 0 && start != 0 {
            self.breaks.push(start);
            self.cell_offset = cell_len(word);
        }
    }

    /// Breaks a word wider than the line into line-sized pieces.
    fn fold_word(&mut self, word: &[char], start: usize) {
        let folded = chop_cells(word, self.width);
        let last = folded.len().saturating_sub(1);
        let mut line_start = start;
        for (index, line) in folded.iter().enumerate() {
            self.break_at(line_start);
            if index == last {
                self.cell_offset = cell_len(line);
            } else {
                line_start = line_start.strict_add(line.len());
            }
        }
    }

    /// A break before `offset`, unless that is the start of the text.
    fn break_at(&mut self, offset: usize) {
        if offset != 0 {
            self.breaks.push(offset);
        }
    }
}

/// `rich._wrap.divide_line`.
fn divide_line(text: &[char], width: usize, fold: bool) -> Vec<usize> {
    let mut divider = LineDivider {
        width,
        fold,
        breaks: Vec::new(),
        cell_offset: 0,
    };
    let mut position = 0;
    while position < text.len() {
        // re_word = \s*\S+\s*, anchored at position.
        let start = position;
        let word_start = run_end(text, start, py_isspace);
        if word_start == text.len() {
            break;
        }
        let word_end = run_end(text, word_start, |character| !py_isspace(character));
        position = run_end(text, word_end, py_isspace);
        let word = text.get(start..position).unwrap_or_default();
        let word_length = cell_len(text.get(start..word_end).unwrap_or_default());
        divider.place(word, start, word_length);
    }
    divider.breaks
}

// ------------------------------------------------------------------------ text

/// `justify`, for the two values this CLI uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// `"default"`: lines are left as wrapped.
    Default,
    /// `"left"`: lines are padded to the full width.
    Left,
}

/// `overflow`: what happens to a word wider than the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// `"fold"`: break it across lines.
    Fold,
    /// `"crop"`: cut it off.
    Crop,
    /// `"ellipsis"`: cut it off and end it with an ellipsis.
    Ellipsis,
}

/// A style applied to the characters `start..end` of a [`Text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The first character styled.
    pub start: usize,
    /// One past the last character styled.
    pub end: usize,
    /// The style applied; `None` is the null style.
    pub style: Option<Style>,
}

impl Span {
    /// The same span `offset` characters further on.
    const fn shifted(self, offset: usize) -> Self {
        Self {
            start: self.start.strict_add(offset),
            end: self.end.strict_add(offset),
            style: self.style,
        }
    }
}

/// rich's `Text`: characters, a base style and the spans styled over it.
#[derive(Clone, Debug)]
pub struct Text {
    /// The plain text.
    pub chars: Vec<char>,
    /// The style of the whole text.
    pub style: Option<Style>,
    /// How lines are justified, if not the console's default.
    pub justify: Option<Justify>,
    /// What happens to overlong words, if not the console's default.
    pub overflow: Option<Overflow>,
    /// Whether wrapping is off, if not the console's default.
    pub no_wrap: Option<bool>,
    /// What is printed after the text.
    pub end: String,
    /// The styled ranges, in the order they apply.
    pub spans: Vec<Span>,
}

/// `strip_control_codes`: the text without BEL, BS, VT, FF and CR.
fn strip_control_codes(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| !matches!(*character, '\u{7}' | '\u{8}' | '\u{b}' | '\u{c}' | '\r'))
        .collect()
}

/// `spans` cut back to the first `max_offset` characters.
fn crop_spans(spans: &[Span], max_offset: usize) -> Vec<Span> {
    spans
        .iter()
        .filter(|span| span.start < max_offset)
        .map(|span| Span {
            end: max_offset.min(span.end),
            ..*span
        })
        .collect()
}

/// The span of `span` that falls in the line `line_start..line_end`, relative to the line.
fn clip_span(span: &Span, line_start: usize, line_end: usize) -> Option<Span> {
    let new_start = span.start.saturating_sub(line_start);
    let new_end = span
        .end
        .saturating_sub(line_start)
        .min(line_end.strict_sub(line_start));
    (new_end > new_start).then_some(Span {
        start: new_start,
        end: new_end,
        style: span.style,
    })
}

/// Where the character at `offset` moved to, given each character's new index.
fn remap_offset(new_index: &[usize], offset: usize) -> usize {
    new_index
        .get(offset)
        .or_else(|| new_index.last())
        .copied()
        .unwrap_or_default()
}

/// Appends the spaces a tab at `column` expands to, returning the column after it.
fn push_tab(chars: &mut Vec<char>, column: usize, tab_size: usize) -> usize {
    chars.push(' ');
    let next_column = column.strict_add(1);
    let remainder = next_column.strict_rem(tab_size);
    if remainder == 0 {
        return next_column;
    }
    let spaces = tab_size.strict_sub(remainder);
    chars.extend(iter::repeat_n(' ', spaces));
    next_column.strict_add(spaces)
}

/// The style of a run: every open span's style, in the order the spans were added.
fn stacked_style(stack: &[usize], style_map: &[Option<Style>]) -> Option<Style> {
    let mut ids = stack.to_vec();
    ids.sort_unstable();
    ids.iter().fold(None, |acc, open| {
        add(acc, style_map.get(*open).copied().flatten())
    })
}

/// Removes the first occurrence of `span_id` from `stack`, if any.
fn remove_first(stack: &mut Vec<usize>, span_id: usize) {
    if let Some(position) = stack.iter().position(|open| *open == span_id) {
        let _closed: usize = stack.remove(position);
    }
}

impl Text {
    /// `Text(text, style=style)`, with control codes stripped.
    #[must_use]
    pub fn new(text: &str, style: Option<Style>) -> Self {
        Self {
            chars: strip_control_codes(text),
            style,
            justify: None,
            overflow: None,
            no_wrap: None,
            end: "\n".into(),
            spans: Vec::new(),
        }
    }

    /// The plain text as a string.
    #[must_use]
    pub fn plain(&self) -> String {
        self.chars.iter().collect()
    }

    /// Whether there are no characters.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// The number of characters.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.chars.len()
    }

    /// The number of terminal cells the text takes.
    #[must_use]
    pub fn cell_len(&self) -> usize {
        cell_len(&self.chars)
    }

    /// `blank_copy` with `chars` as its text.
    fn blank_like(&self, chars: Vec<char>) -> Self {
        Self {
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
        if chars == self.chars {
            return;
        }
        let old_length = self.chars.len();
        self.chars = chars;
        if old_length > self.chars.len() {
            self.spans = crop_spans(&self.spans, self.chars.len());
        }
    }

    /// `append(str, style)`.
    pub fn append_str(&mut self, text: &str, style: Option<Style>) {
        let sanitized = strip_control_codes(text);
        if sanitized.is_empty() {
            return;
        }
        let offset = self.len();
        if style.is_some() {
            self.spans.push(Span {
                start: offset,
                end: offset.strict_add(sanitized.len()),
                style,
            });
        }
        self.chars.extend(sanitized);
    }

    /// `append(Text)`.
    pub fn append_text(&mut self, text: &Self) {
        if !text.chars.is_empty() {
            self.extend_with(text);
        }
    }

    /// Appends `text`, its style and its spans, even when it is empty.
    fn extend_with(&mut self, text: &Self) {
        let offset = self.len();
        if text.style.is_some() {
            self.spans.push(Span {
                start: offset,
                end: offset.strict_add(text.len()),
                style: text.style,
            });
        }
        self.chars.extend(text.chars.iter().copied());
        self.spans
            .extend(text.spans.iter().map(|span| span.shifted(offset)));
    }

    /// `separator.join(lines)`.
    fn join(separator: &Self, lines: &[Self]) -> Self {
        let mut joined = Self {
            spans: Vec::new(),
            chars: Vec::new(),
            ..separator.clone()
        };
        for (index, line) in lines.iter().enumerate() {
            joined.extend_with(line);
            if !separator.chars.is_empty() && index.strict_add(1) < lines.len() {
                joined.extend_with(separator);
            }
        }
        joined
    }

    /// `stylize_before(style)`: a span over everything, beneath the existing ones.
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

    /// `right_crop(amount)`.
    fn right_crop(&mut self, amount: usize) {
        let max_offset = self.len().strict_sub(amount);
        self.spans = crop_spans(&self.spans, max_offset);
        self.chars.truncate(max_offset);
    }

    /// `pad(count)`: `count` spaces on both sides.
    pub fn pad(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        let mut chars = vec![' '; count];
        chars.extend(self.chars.iter().copied());
        chars.extend(iter::repeat_n(' ', count));
        self.set_plain(chars);
        for span in &mut self.spans {
            *span = span.shifted(count);
        }
    }

    /// `rstrip_end(size)`: trailing whitespace beyond `size` characters removed.
    fn rstrip_end(&mut self, size: usize) {
        let length = self.len();
        if length <= size {
            return;
        }
        let excess = length.strict_sub(size);
        let whitespace = self
            .chars
            .iter()
            .rev()
            .take_while(|character| py_isspace(**character))
            .count();
        if whitespace > 0 {
            self.right_crop(whitespace.min(excess));
        }
    }

    /// `truncate(max_width, overflow=overflow, pad=pad)`.
    pub fn truncate(&mut self, max_width: usize, overflow: Option<Overflow>, pad: bool) {
        let resolved = overflow.or(self.overflow).unwrap_or(Overflow::Fold);
        let length = self.cell_len();
        if length > max_width {
            let chars = if resolved == Overflow::Ellipsis {
                let mut chars = set_cell_size(&self.chars, max_width.saturating_sub(1));
                chars.push('\u{2026}');
                chars
            } else {
                set_cell_size(&self.chars, max_width)
            };
            self.set_plain(chars);
        }
        if pad && length < max_width {
            self.chars
                .extend(iter::repeat_n(' ', max_width.strict_sub(length)));
        }
    }

    /// `expand_tabs(tab_size)`.
    pub fn expand_tabs(&mut self, tab_size: usize) {
        if !self.chars.contains(&'\t') {
            return;
        }
        let mut chars = Vec::new();
        let mut new_index = Vec::with_capacity(self.chars.len().strict_add(1));
        let mut column = 0;
        for character in &self.chars {
            new_index.push(chars.len());
            match *character {
                '\n' => {
                    chars.push('\n');
                    column = 0;
                }
                '\t' => column = push_tab(&mut chars, column, tab_size),
                other => {
                    chars.push(other);
                    column = column.strict_add(char_width(other));
                }
            }
        }
        new_index.push(chars.len());
        for span in &mut self.spans {
            span.start = remap_offset(&new_index, span.start);
            span.end = remap_offset(&new_index, span.end);
        }
        self.chars = chars;
    }

    /// `divide(offsets)`: one line per range between consecutive offsets.
    fn divide(&self, offsets: &[usize]) -> Vec<Self> {
        if offsets.is_empty() {
            return vec![self.clone()];
        }
        let mut bounds = vec![0];
        bounds.extend_from_slice(offsets);
        bounds.push(self.len());
        let ranges: Vec<(usize, usize)> = bounds
            .iter()
            .copied()
            .zip(bounds.iter().copied().skip(1))
            .collect();
        let mut lines: Vec<Self> = ranges
            .iter()
            .map(|(start, end)| {
                self.blank_like(self.chars.get(*start..*end).unwrap_or_default().to_vec())
            })
            .collect();
        for span in &self.spans {
            for (line, (line_start, line_end)) in lines.iter_mut().zip(&ranges) {
                line.spans.extend(clip_span(span, *line_start, *line_end));
            }
        }
        lines
    }

    /// `split("\n", allow_blank=...)`.
    fn split_lines(&self, allow_blank: bool) -> Vec<Self> {
        if !self.chars.contains(&'\n') {
            return vec![self.clone()];
        }
        let offsets: Vec<usize> = self
            .chars
            .iter()
            .enumerate()
            .filter(|(_, character)| **character == '\n')
            .flat_map(|(index, _)| [index, index.strict_add(1)])
            .collect();
        let mut lines: Vec<Self> = self
            .divide(&offsets)
            .into_iter()
            .filter(|line| line.chars != ['\n'])
            .collect();
        if !allow_blank && self.chars.last() == Some(&'\n') {
            let _blank: Option<Self> = lines.pop();
        }
        lines
    }

    /// `wrap(console, width, justify=..., overflow=..., no_wrap=...)`.
    #[must_use]
    pub fn wrap(
        &self,
        width: usize,
        justify: Justify,
        overflow: Overflow,
        no_wrap: bool,
    ) -> Vec<Self> {
        self.split_lines(true)
            .into_iter()
            .flat_map(|line| line.wrap_line(width, justify, overflow, no_wrap))
            .collect()
    }

    /// One line of `wrap`: tabs expanded, divided at word breaks and truncated.
    fn wrap_line(
        mut self,
        width: usize,
        justify: Justify,
        overflow: Overflow,
        no_wrap: bool,
    ) -> Vec<Self> {
        if self.chars.contains(&'\t') {
            self.expand_tabs(8);
        }
        let mut new_lines = if no_wrap {
            vec![self]
        } else {
            self.divide_to_width(width, overflow)
        };
        let pad = justify == Justify::Left;
        for part in &mut new_lines {
            if pad {
                part.truncate(width, Some(overflow), true);
            }
            part.truncate(width, Some(overflow), false);
        }
        new_lines
    }

    /// The line divided where `divide_line` breaks it, each part right-stripped.
    fn divide_to_width(&self, width: usize, overflow: Overflow) -> Vec<Self> {
        let offsets = divide_line(&self.chars, width, overflow == Overflow::Fold);
        let mut divided = self.divide(&offsets);
        for part in &mut divided {
            part.rstrip_end(width);
        }
        divided
    }

    /// `render(console, end)`: the text cut into segments wherever the style changes.
    #[must_use]
    pub fn render(&self, end: &str) -> Vec<Segment> {
        let mut segments = if self.spans.is_empty() {
            vec![Segment::new(self.plain(), None)]
        } else {
            self.render_spans()
        };
        if !end.is_empty() {
            segments.push(Segment::new(end.to_owned(), None));
        }
        segments
    }

    /// The segments of a text with spans: each run between span boundaries, styled by
    /// every span open over it.
    fn render_spans(&self) -> Vec<Segment> {
        let text = &self.chars;
        let mut style_map = vec![self.style];
        style_map.extend(self.spans.iter().map(|span| span.style));
        let mut events: Vec<(usize, bool, usize)> = vec![(0, false, 0)];
        events.extend(
            self.spans
                .iter()
                .zip(1_usize..)
                .map(|(span, span_id)| (span.start, false, span_id)),
        );
        events.extend(
            self.spans
                .iter()
                .zip(1_usize..)
                .map(|(span, span_id)| (span.end, true, span_id)),
        );
        events.push((text.len(), true, 0));
        events.sort_by_key(|(offset, leaving, _)| (*offset, *leaving));
        let mut stack: Vec<usize> = Vec::new();
        let mut segments = Vec::new();
        for (&(offset, leaving, span_id), &(next_offset, _, _)) in
            events.iter().zip(events.iter().skip(1))
        {
            if leaving {
                remove_first(&mut stack, span_id);
            } else {
                stack.push(span_id);
            }
            if next_offset > offset {
                let style = stacked_style(&stack, &style_map);
                let run = text.get(offset..next_offset).unwrap_or_default();
                segments.push(Segment::new(run.iter().collect(), style));
            }
        }
        segments
    }

    /// `__rich_measure__`: the widest word and the widest line.
    fn measure(&self) -> (usize, usize) {
        let plain = self.plain();
        let max_text_width = if plain.is_empty() {
            0
        } else {
            plain
                .split(is_line_break)
                .map(str_cell_len)
                .max()
                .unwrap_or(0)
        };
        let min_text_width = plain
            .split(py_isspace)
            .filter(|word| !word.is_empty())
            .map(str_cell_len)
            .max()
            .unwrap_or(max_text_width);
        (min_text_width, max_text_width)
    }
}

/// `RE_TAGS` matched at `start`: `(\\*)\[([a-z#/@][^[]*?)]`. The indices of the `[` and
/// the `]`, if a tag starts there.
fn markup_tag(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let bracket = run_end(chars, start, |character| character == '\\');
    if chars.get(bracket) != Some(&'[') {
        return None;
    }
    let name_start = bracket.strict_add(1);
    if !matches!(chars.get(name_start), Some('a'..='z' | '#' | '/' | '@')) {
        return None;
    }
    let close = run_end(chars, name_start, |character| {
        character != ']' && character != '['
    });
    (chars.get(close) == Some(&']')).then_some((bracket, close))
}

/// `rich.markup.render`'s state: the text so far, the open tags and the closed spans.
struct Markup {
    text: Text,
    stack: Vec<(usize, String)>,
    spans: Vec<Span>,
}

impl Markup {
    /// Appends plain text between tags, unescaping `\[`.
    fn plain(&mut self, chars: &[char]) {
        let plain: String = chars.iter().collect();
        self.text.append_str(&plain.replace("\\[", "["), None);
    }

    /// Applies the tag `chars[bracket..=close]`, preceded by the backslashes from `start`.
    /// `false` when it closes a tag that is not open.
    fn tag_at(&mut self, chars: &[char], start: usize, bracket: usize, close: usize) -> bool {
        let escapes = bracket.strict_sub(start);
        let backslashes = escapes.strict_div(2);
        if backslashes > 0 {
            self.text.append_str(&"\\".repeat(backslashes), None);
        }
        if escapes.strict_rem(2) == 1 {
            let literal: String = chars
                .get(bracket..=close)
                .unwrap_or_default()
                .iter()
                .collect();
            self.text.append_str(&literal, None);
            return true;
        }
        let name_start = bracket.strict_add(1);
        let tag: String = chars
            .get(name_start..close)
            .unwrap_or_default()
            .iter()
            .collect();
        self.tag(&tag)
    }

    /// Opens or closes `tag`; `false` when it closes a tag that is not open.
    fn tag(&mut self, tag: &str) -> bool {
        let (name, parameters) = tag
            .split_once('=')
            .map_or((tag, None), |(name, parameters)| (name, Some(parameters)));
        if let Some(closing) = name.strip_prefix('/') {
            let Some((open_start, open)) = self.pop(closing.trim()) else {
                return false;
            };
            self.spans.push(Span {
                start: open_start,
                end: self.text.len(),
                style: get_style(&open),
            });
        } else {
            let full =
                parameters.map_or_else(|| name.to_owned(), |given| format!("{name} {given}"));
            self.stack.push((self.text.len(), full.trim().to_owned()));
        }
        true
    }

    /// Pops the tag `[/closing]` closes: the innermost one, or the last one named `closing`.
    fn pop(&mut self, closing: &str) -> Option<(usize, String)> {
        if closing.is_empty() {
            return self.stack.pop();
        }
        self.stack
            .iter()
            .rposition(|(_, open)| open == closing)
            .map(|index| self.stack.remove(index))
    }

    /// Closes every tag still open at the end and attaches the spans.
    fn finish(mut self) -> Text {
        let length = self.text.len();
        while let Some((start, open)) = self.stack.pop() {
            if !open.is_empty() {
                self.spans.push(Span {
                    start,
                    end: length,
                    style: get_style(&open),
                });
            }
        }
        self.spans.reverse();
        self.spans.sort_by_key(|span| span.start);
        self.text.spans.extend(self.spans);
        self.text
    }
}

/// `Text.from_markup` / `rich.markup.render`, without emoji codes.
#[must_use]
pub fn from_markup(markup: &str, style: Option<Style>) -> Text {
    let chars: Vec<char> = markup.chars().collect();
    if !chars.contains(&'[') {
        return Text::new(markup, style);
    }
    let mut parser = Markup {
        text: Text::new("", style),
        stack: Vec::new(),
        spans: Vec::new(),
    };
    let mut position = 0;
    let mut search = 0;
    while search < chars.len() {
        let start = search;
        let Some((bracket, close)) = markup_tag(&chars, start) else {
            search = search.strict_add(1);
            continue;
        };
        if start > position {
            parser.plain(chars.get(position..start).unwrap_or_default());
        }
        if !parser.tag_at(&chars, start, bracket, close) {
            return Text::new(markup, style);
        }
        position = close.strict_add(1);
        search = position;
    }
    if position < chars.len() {
        parser.plain(chars.get(position..).unwrap_or_default());
    }
    parser.finish()
}

/// `rich.markup.escape`.
#[must_use]
pub fn escape(markup: &str) -> String {
    let chars: Vec<char> = markup.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while let Some(character) = chars.get(index) {
        if let Some((bracket, _)) = markup_tag(&chars, index) {
            let backslashes: String = chars
                .get(index..bracket)
                .unwrap_or_default()
                .iter()
                .collect();
            out.push_str(&backslashes);
            out.push_str(&backslashes);
            out.push_str("\\[");
            index = bracket.strict_add(1);
        } else {
            out.push(*character);
            index = index.strict_add(1);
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

/// The end of `-\w+` (or `--[\w\-]+` when `double`) at `at`.
fn dash_word(text: &[char], from: usize, double: bool) -> Option<usize> {
    let prefix: &[char] = if double { &['-', '-'] } else { &['-'] };
    let start = from.strict_add(prefix.len());
    if text.get(from..start) != Some(prefix) {
        return None;
    }
    let keep: fn(char) -> bool = if double {
        |character| py_word(character) || character == '-'
    } else {
        py_word
    };
    let end = run_end(text, start, keep);
    (end > start).then_some(end)
}

/// `(^|\W)(?P<name>\-\w+)(?![a-zA-Z0-9])` and its `--[\w\-]+` sibling.
fn dashed(text: &[char], position: usize, double: bool) -> Option<(usize, usize, usize)> {
    if position == 0
        && let Some(end) = dash_word(text, 0, double)
    {
        return Some((end, 0, end));
    }
    let word_start = position.strict_add(1);
    if text
        .get(position)
        .is_some_and(|character| !py_word(*character))
        && let Some(end) = dash_word(text, word_start, double)
    {
        return Some((end, word_start, end));
    }
    None
}

/// The `switch` regex: a single-dash flag.
fn switch(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    dashed(text, position, false)
}

/// The `option` regex: a double-dash flag.
fn option(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    dashed(text, position, true)
}

/// Matches `(?P<types>\<[^\>]+\>)`.
fn types(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    if text.get(position) != Some(&'<') {
        return None;
    }
    let inner = position.strict_add(1);
    let close = text
        .get(inner..)?
        .iter()
        .position(|character| *character == '>')?
        .strict_add(inner);
    let end = close.strict_add(1);
    (close > inner).then_some((end, position, end))
}

/// Matches `(?P<usage>Usage: )`.
fn usage(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    const NEEDLE: [char; 7] = ['U', 's', 'a', 'g', 'e', ':', ' '];
    let end = position.strict_add(NEEDLE.len());
    (text.get(position..end) == Some(&NEEDLE[..])).then_some((end, position, end))
}

/// Matches `^(?P<types_sep>(\[|<))`.
fn types_open(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    (position == 0 && matches!(text.first(), Some('[' | '<'))).then_some((1, 0, 1))
}

/// Matches `(?P<types_sep>\|)`.
fn types_bar(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    let end = position.strict_add(1);
    (text.get(position) == Some(&'|')).then_some((end, position, end))
}

/// Matches `(?P<types_sep>(\]|>))(\.\.\.)?$`.
fn types_close(text: &[char], position: usize) -> Option<(usize, usize, usize)> {
    if !matches!(text.get(position), Some(']' | '>')) {
        return None;
    }
    let at_end = |offset: usize| matches!(text.get(offset..), Some([] | ['\n']));
    let after = position.strict_add(1);
    let ellipsis_end = after.strict_add(3);
    if text.get(after..ellipsis_end) == Some(&['.', '.', '.'][..]) && at_end(ellipsis_end) {
        return Some((ellipsis_end, position, after));
    }
    at_end(after).then_some((after, position, after))
}

/// `RegexHighlighter.highlight` for one regex: a span named `name` over every match.
fn highlight_regex(text: &mut Text, matcher: Matcher, name: &str) {
    let chars = text.chars.clone();
    let mut position = 0;
    while position <= chars.len() {
        let next = position.strict_add(1);
        let found = matcher(&chars, position);
        if let Some((_, group_start, group_end)) = found
            && group_end > group_start
        {
            text.spans.push(Span {
                start: group_start,
                end: group_end,
                style: get_style(name),
            });
        }
        position = found.map_or(next, |(end, _, _)| end.max(next));
    }
}

/// Typer's `OptionHighlighter`: flags, `<types>` and `Usage: `.
#[must_use]
pub fn option_highlighter(text: &Text) -> Text {
    let mut highlighted = text.clone();
    highlight_regex(&mut highlighted, switch, "switch");
    highlight_regex(&mut highlighted, option, "option");
    highlight_regex(&mut highlighted, types, "types");
    highlight_regex(&mut highlighted, usage, "usage");
    highlighted
}

/// Typer's `NegativeOptionHighlighter`: the off switches of boolean flags.
#[must_use]
pub fn negative_highlighter(text: &Text) -> Text {
    let mut highlighted = text.clone();
    highlight_regex(&mut highlighted, switch, "negative_switch");
    highlight_regex(&mut highlighted, option, "negative_option");
    highlighted
}

/// Typer's `MetavarHighlighter`: the brackets and bars of a metavar.
#[must_use]
pub fn types_highlighter(text: &Text) -> Text {
    let mut highlighted = text.clone();
    highlight_regex(&mut highlighted, types_open, "types_sep");
    highlight_regex(&mut highlighted, types_bar, "types_sep");
    highlight_regex(&mut highlighted, types_close, "types_sep");
    highlighted
}

// ------------------------------------------------------------------------ segments

/// A run of text in one style, the unit rich renders to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// The text.
    pub text: String,
    /// Its style; `None` is the null style.
    pub style: Option<Style>,
}

impl Segment {
    /// A segment of `text` in `style`.
    #[must_use]
    pub const fn new(text: String, style: Option<Style>) -> Self {
        Self { text, style }
    }

    /// `Segment.line()`: a newline.
    fn line() -> Self {
        Self::new("\n".into(), None)
    }

    /// The number of terminal cells the text takes.
    fn cell_length(&self) -> usize {
        str_cell_len(&self.text)
    }
}

/// `Segment.apply_style`: `style` beneath each segment's own.
fn apply_style(segments: Vec<Segment>, style: Option<Style>) -> Vec<Segment> {
    if style.is_none() {
        return segments;
    }
    segments
        .into_iter()
        .map(|segment| Segment {
            style: add(style, segment.style),
            text: segment.text,
        })
        .collect()
}

/// A line longer than `length` cells, cropped to it.
fn crop_line(line: &[Segment], length: usize) -> Vec<Segment> {
    let mut new_line = Vec::new();
    let mut so_far = 0_usize;
    for segment in line {
        let segment_length = segment.cell_length();
        if so_far.strict_add(segment_length) >= length {
            let chars: Vec<char> = segment.text.chars().collect();
            new_line.push(Segment::new(
                set_cell_size(&chars, length.strict_sub(so_far))
                    .into_iter()
                    .collect(),
                segment.style,
            ));
            break;
        }
        new_line.push(segment.clone());
        so_far = so_far.strict_add(segment_length);
    }
    new_line
}

/// `Segment.adjust_line_length`.
fn adjust_line_length(
    line: &[Segment],
    length: usize,
    style: Option<Style>,
    pad: bool,
) -> Vec<Segment> {
    let line_length = line_length(line);
    match line_length.cmp(&length) {
        Ordering::Less => {
            let mut new_line = line.to_vec();
            if pad {
                new_line.push(Segment::new(
                    " ".repeat(length.strict_sub(line_length)),
                    style,
                ));
            }
            new_line
        }
        Ordering::Greater => crop_line(line, length),
        Ordering::Equal => line.to_vec(),
    }
}

/// Splits one segment at its newlines, finishing a line at each.
fn split_segment(segment: Segment, line: &mut Vec<Segment>, lines: &mut Vec<(Vec<Segment>, bool)>) {
    if !segment.text.contains('\n') {
        line.push(segment);
        return;
    }
    let mut rest = segment.text.as_str();
    while !rest.is_empty() {
        let (part, newline, remainder) = match rest.split_once('\n') {
            Some((part, remainder)) => (part, true, remainder),
            None => (rest, false, ""),
        };
        if !part.is_empty() {
            line.push(Segment::new(part.to_owned(), segment.style));
        }
        if newline {
            lines.push((mem::take(line), true));
        }
        rest = remainder;
    }
}

/// `Segment.split_lines_terminator`: lines, each with whether a newline ended it.
fn split_lines_terminator(segments: Vec<Segment>) -> Vec<(Vec<Segment>, bool)> {
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for segment in segments {
        split_segment(segment, &mut line, &mut lines);
    }
    if !line.is_empty() {
        lines.push((line, false));
    }
    lines
}

/// `Segment.split_and_crop_lines`.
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

/// `Segment.set_shape`: every line padded to `width`, and blank lines up to `height`.
fn set_shape(lines: &[Vec<Segment>], width: usize, height: usize) -> Vec<Vec<Segment>> {
    let mut shaped: Vec<Vec<Segment>> = lines
        .iter()
        .map(|line| adjust_line_length(line, width, None, true))
        .collect();
    while shaped.len() < height {
        shaped.push(vec![Segment::new(" ".repeat(width), None)]);
    }
    shaped
}

/// `Segment.get_line_length`.
fn line_length(line: &[Segment]) -> usize {
    line.iter().map(Segment::cell_length).sum()
}

// ------------------------------------------------------------------------ renderables

/// The `ConsoleOptions` a renderable is laid out with.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// The width available.
    pub max_width: usize,
    /// The justification texts default to.
    pub justify: Option<Justify>,
    /// The overflow texts default to.
    pub overflow: Option<Overflow>,
    /// Whether texts default to not wrapping.
    pub no_wrap: bool,
}

impl Options {
    /// `update_width(width)`.
    const fn width(self, width: usize) -> Self {
        Self {
            max_width: width,
            ..self
        }
    }
}

/// A table column and its cells.
#[derive(Clone, Debug)]
pub struct Column {
    /// A fixed width, if any.
    pub width: Option<usize>,
    /// The share of spare width this column takes when the table expands.
    pub ratio: Option<usize>,
    /// Whether the column's cells never wrap.
    pub no_wrap: bool,
    /// The style of every cell.
    pub style: Option<Style>,
    /// The cells, one per row.
    pub cells: Vec<Renderable>,
}

impl Column {
    /// `Column()` with rich's defaults.
    #[must_use]
    pub const fn new() -> Self {
        Self {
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
        Self::new()
    }
}

/// A rich `Table` without borders or headers, which is how Typer uses it; edges are
/// never padded.
#[derive(Clone, Debug)]
pub struct Table {
    /// The columns, each holding its own cells.
    pub columns: Vec<Column>,
    /// The number of rows.
    pub rows: usize,
    /// The cell padding: (top, right, bottom, left).
    pub padding: (usize, usize, usize, usize),
    /// Whether adjacent cells share their padding.
    pub collapse_padding: bool,
    /// Whether the table fills the width available.
    pub expand: bool,
}

/// A cell rendered for one row: its width, its column's style and its lines.
type RenderedCell = (usize, Option<Style>, Vec<Vec<Segment>>);

/// An empty cell.
fn blank_cell() -> Renderable {
    Renderable::Text(Text::new("", None))
}

impl Table {
    /// `Table(box=None, show_header=False, expand=expand, ...)` as Typer builds it.
    #[must_use]
    pub const fn new(expand: bool) -> Self {
        Self {
            columns: Vec::new(),
            rows: 0,
            padding: (0, 1, 0, 1),
            collapse_padding: false,
            expand,
        }
    }

    /// `Table.grid()`.
    #[must_use]
    pub const fn grid() -> Self {
        Self {
            columns: Vec::new(),
            rows: 0,
            padding: (0, 1, 0, 1),
            collapse_padding: true,
            expand: false,
        }
    }

    /// `add_row(*cells)`: `None` is an empty cell, and missing columns are added.
    pub fn add_row(&mut self, cells: Vec<Option<Renderable>>) {
        for (index, cell) in cells.into_iter().enumerate() {
            if index == self.columns.len() {
                let mut column = Column::new();
                column.cells = iter::repeat_with(blank_cell).take(self.rows).collect();
                self.columns.push(column);
            }
            if let Some(column) = self.columns.get_mut(index) {
                column.cells.push(cell.unwrap_or_else(blank_cell));
            }
        }
        let rows = self.rows.strict_add(1);
        for column in &mut self.columns {
            while column.cells.len() < rows {
                column.cells.push(blank_cell());
            }
        }
        self.rows = rows;
    }

    /// `_get_padding_width(index)`.
    const fn padding_width(&self, index: usize) -> usize {
        let (_, mut right, _, mut left) = self.padding;
        if self.collapse_padding {
            left = 0;
            right = right.abs_diff(left);
        }
        if index == 0 {
            left = 0;
        }
        if index.strict_add(1) == self.columns.len() {
            right = 0;
        }
        left.strict_add(right)
    }

    /// The padding of the cell at `row`, given whether it is on the first or last column
    /// and on the first or last row.
    const fn cell_padding(
        &self,
        (first_column, last_column): (bool, bool),
        (first_row, last_row): (bool, bool),
    ) -> (usize, usize, usize, usize) {
        let (mut top, mut right, mut bottom, mut left) = self.padding;
        if self.collapse_padding {
            if !first_column {
                left = left.saturating_sub(right);
            }
            if !last_row {
                bottom = top.saturating_sub(bottom);
            }
        }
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
        (top, right, bottom, left)
    }

    /// `_get_cells(column_index, column)`: each cell wrapped in its padding.
    fn cells(&self, index: usize) -> Vec<Renderable> {
        let Some(column) = self.columns.get(index) else {
            return Vec::new();
        };
        let column_edges = (index == 0, index.strict_add(1) == self.columns.len());
        let count = column.cells.len();
        column
            .cells
            .iter()
            .enumerate()
            .map(|(row, cell)| {
                let row_edges = (row == 0, row.strict_add(1) == count);
                if self.padding == (0, 0, 0, 0) {
                    cell.clone()
                } else {
                    let padding = self.cell_padding(column_edges, row_edges);
                    Renderable::Padding(Box::new(cell.clone()), padding)
                }
            })
            .collect()
    }

    /// `_measure_column`.
    fn measure_column(&self, options: Options, index: usize) -> (usize, usize) {
        let max_width = options.max_width;
        if max_width < 1 {
            return (0, 0);
        }
        let padding_width = self.padding_width(index);
        if let Some(width) = self.columns.get(index).and_then(|column| column.width) {
            let padded = width.strict_add(padding_width).min(max_width);
            return (padded, padded);
        }
        let measurements: Vec<(usize, usize)> = self
            .cells(index)
            .iter()
            .map(|cell| measure(options, cell))
            .collect();
        let minimum = measurements.iter().map(|range| range.0).max().unwrap_or(1);
        let maximum = measurements
            .iter()
            .map(|range| range.1)
            .max()
            .unwrap_or(max_width);
        (minimum.min(max_width), maximum.min(max_width))
    }

    /// The ratio columns' widths, when the table expands and some column has a ratio.
    fn ratio_widths(&self, max_width: usize, ranges: &[(usize, usize)], widths: &mut [usize]) {
        let ratios: Vec<usize> = self
            .columns
            .iter()
            .filter_map(|column| column.ratio)
            .collect();
        if !ratios.iter().any(|ratio| *ratio != 0) {
            return;
        }
        let fixed: usize = self
            .columns
            .iter()
            .zip(ranges)
            .map(|(column, range)| if column.ratio.is_some() { 0 } else { range.1 })
            .sum();
        let flex_minimum: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.ratio.is_some())
            .map(|(index, column)| {
                column
                    .width
                    .unwrap_or(1)
                    .strict_add(self.padding_width(index))
            })
            .collect();
        let flexible_width = signed(max_width).strict_sub(signed(fixed));
        let mut flex_widths =
            ratio_distribute(flexible_width, &ratios, Some(&flex_minimum)).into_iter();
        for (width, column) in widths.iter_mut().zip(&self.columns) {
            // A ratio column's fixed width is 0, so its width is its share alone.
            if column.ratio.is_some()
                && let Some(flex_width) = flex_widths.next()
            {
                *width = unsigned(flex_width);
            }
        }
    }

    /// Widths that overflow `max_width`, collapsed and then reduced to fit it.
    fn fit_widths(&self, options: Options, widths: Vec<usize>) -> (Vec<usize>, usize) {
        let max_width = options.max_width;
        let wrapable: Vec<bool> = self
            .columns
            .iter()
            .map(|column| column.width.is_none() && !column.no_wrap)
            .collect();
        let mut fitted = collapse_widths(widths, &wrapable, max_width);
        let mut table_width: usize = fitted.iter().sum();
        if table_width > max_width {
            let excess = table_width.strict_sub(max_width);
            fitted = ratio_reduce(excess, &vec![1; fitted.len()], &fitted, &fitted);
            table_width = fitted.iter().sum();
        }
        let measured = fitted
            .iter()
            .enumerate()
            .map(|(index, width)| self.measure_column(options.width(*width), index).1)
            .collect();
        (measured, table_width)
    }

    /// `_calculate_column_widths`.
    fn calculate_column_widths(&self, options: Options) -> Vec<usize> {
        let max_width = options.max_width;
        let ranges: Vec<(usize, usize)> = (0..self.columns.len())
            .map(|index| self.measure_column(options, index))
            .collect();
        let mut widths: Vec<usize> = ranges
            .iter()
            .map(|range| if range.1 == 0 { 1 } else { range.1 })
            .collect();
        if self.expand {
            self.ratio_widths(max_width, &ranges, &mut widths);
        }
        let mut table_width: usize = widths.iter().sum();
        if table_width > max_width {
            (widths, table_width) = self.fit_widths(options, widths);
        }
        if table_width < max_width && self.expand {
            let spare = signed(max_width.strict_sub(table_width));
            let pad_widths = ratio_distribute(spare, &widths, None);
            widths = widths
                .iter()
                .zip(pad_widths)
                .map(|(width, pad)| unsigned(signed(*width).strict_add(pad)))
                .collect();
        }
        widths
    }

    /// The lines of one row, each cell rendered at its column's width.
    fn render_row(
        &self,
        row: usize,
        widths: &[usize],
        columns_cells: &[Vec<Renderable>],
    ) -> Vec<Segment> {
        let cells: Vec<RenderedCell> = widths
            .iter()
            .zip(&self.columns)
            .zip(columns_cells)
            .filter_map(|((width, column), column_cells)| {
                let cell_options = Options {
                    max_width: *width,
                    justify: Some(Justify::Left),
                    overflow: Some(Overflow::Ellipsis),
                    no_wrap: column.no_wrap,
                };
                let cell = column_cells.get(row)?;
                Some((
                    *width,
                    column.style,
                    render_lines(cell, cell_options, column.style, true),
                ))
            })
            .collect();
        let row_height = cells
            .iter()
            .map(|(_, _, lines)| lines.len())
            .max()
            .unwrap_or(0);
        let height = row_height.max(1);
        let shaped: Vec<Vec<Vec<Segment>>> = cells
            .into_iter()
            .map(|(width, style, mut lines)| {
                while lines.len() < row_height {
                    lines.push(vec![Segment::new(" ".repeat(width), style)]);
                }
                set_shape(&lines, width, height)
            })
            .collect();
        let mut segments = Vec::new();
        for line_no in 0..height {
            segments.extend(
                shaped
                    .iter()
                    .filter_map(|cell| cell.get(line_no))
                    .flatten()
                    .cloned(),
            );
            segments.push(Segment::line());
        }
        segments
    }

    /// `__rich_console__`.
    fn render(&self, options: Options) -> Vec<Segment> {
        if self.columns.is_empty() {
            return vec![Segment::line()];
        }
        let widths = self.calculate_column_widths(options);
        let columns_cells: Vec<Vec<Renderable>> = (0..self.columns.len())
            .map(|index| self.cells(index))
            .collect();
        (0..self.rows)
            .flat_map(|row| self.render_row(row, &widths, &columns_cells))
            .collect()
    }
}

/// A width as a signed quantity. Widths are bounded by the terminal, so this never
/// saturates.
fn signed(value: usize) -> isize {
    isize::try_from(value).unwrap_or(isize::MAX)
}

/// A signed width back as a width; never negative for the tables Typer lays out.
fn unsigned(value: isize) -> usize {
    usize::try_from(value).unwrap_or(0)
}

/// `numerator / denominator` rounded half to even, as Python's `round` of a true division
/// is for operands this small.
fn div_round_half_even(numerator: usize, denominator: usize) -> usize {
    let quotient = numerator.strict_div(denominator);
    let twice_remainder = numerator.strict_rem(denominator).strict_mul(2);
    let round_up = match twice_remainder.cmp(&denominator) {
        Ordering::Greater => true,
        Ordering::Equal => quotient.strict_rem(2) == 1,
        Ordering::Less => false,
    };
    if round_up {
        quotient.strict_add(1)
    } else {
        quotient
    }
}

/// `ceil(numerator / denominator)` for a positive denominator, as Python's `math.ceil` of
/// a true division is for operands this small.
const fn div_ceil_signed(numerator: isize, denominator: isize) -> isize {
    let floor = numerator.div_euclid(denominator);
    if numerator.rem_euclid(denominator) == 0 {
        floor
    } else {
        floor.strict_add(1)
    }
}

/// `_collapse_widths`: the widest wrapable columns narrowed until the table fits.
fn collapse_widths(mut widths: Vec<usize>, wrapable: &[bool], max_width: usize) -> Vec<usize> {
    if !wrapable.iter().any(|wraps| *wraps) {
        return widths;
    }
    let mut total_width: usize = widths.iter().sum();
    while total_width != 0 && total_width > max_width {
        let excess_width = total_width.strict_sub(max_width);
        let Some(max_column) = widths
            .iter()
            .zip(wrapable)
            .filter(|(_, wraps)| **wraps)
            .map(|(width, _)| *width)
            .max()
        else {
            break;
        };
        let second_max_column = widths
            .iter()
            .zip(wrapable)
            .map(|(width, wraps)| {
                if *wraps && *width != max_column {
                    *width
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0);
        let column_difference = max_column.strict_sub(second_max_column);
        let ratios: Vec<usize> = widths
            .iter()
            .zip(wrapable)
            .map(|(width, wraps)| usize::from(*width == max_column && *wraps))
            .collect();
        if !ratios.iter().any(|ratio| *ratio != 0) || column_difference == 0 {
            break;
        }
        let max_reduce = vec![excess_width.min(column_difference); widths.len()];
        widths = ratio_reduce(excess_width, &ratios, &max_reduce, &widths);
        total_width = widths.iter().sum();
    }
    widths
}

/// `rich._ratio.ratio_reduce`.
fn ratio_reduce(
    total: usize,
    ratios: &[usize],
    maximums: &[usize],
    values: &[usize],
) -> Vec<usize> {
    let live_ratios: Vec<usize> = ratios
        .iter()
        .zip(maximums)
        .map(|(ratio, maximum)| if *maximum == 0 { 0 } else { *ratio })
        .collect();
    let mut total_ratio: usize = live_ratios.iter().sum();
    if total_ratio == 0 {
        return values.to_vec();
    }
    let mut total_remaining = total;
    let mut result = Vec::new();
    for ((ratio, maximum), value) in live_ratios.iter().zip(maximums).zip(values) {
        if *ratio != 0 && total_ratio > 0 {
            let share = div_round_half_even(ratio.strict_mul(total_remaining), total_ratio);
            let distributed = (*maximum).min(share);
            result.push(value.strict_sub(distributed));
            total_remaining = total_remaining.strict_sub(distributed);
            total_ratio = total_ratio.strict_sub(*ratio);
        } else {
            result.push(*value);
        }
    }
    result
}

/// `rich._ratio.ratio_distribute`.
fn ratio_distribute(total: isize, ratios: &[usize], minimums: Option<&[usize]>) -> Vec<isize> {
    let zeros = vec![0; ratios.len()];
    let given_minimums = minimums.unwrap_or(&zeros);
    let live_ratios: Vec<usize> = if minimums.is_some() {
        ratios
            .iter()
            .zip(given_minimums)
            .map(|(ratio, minimum)| if *minimum == 0 { 0 } else { *ratio })
            .collect()
    } else {
        ratios.to_vec()
    };
    let mut total_ratio: usize = live_ratios.iter().sum();
    let mut total_remaining = total;
    let mut distributed_total = Vec::new();
    for (ratio, minimum) in live_ratios.iter().zip(given_minimums) {
        let distributed = if total_ratio > 0 {
            let share = div_ceil_signed(
                signed(*ratio).strict_mul(total_remaining),
                signed(total_ratio),
            );
            signed(*minimum).max(share)
        } else {
            total_remaining
        };
        distributed_total.push(distributed);
        total_ratio = total_ratio.strict_sub(*ratio);
        total_remaining = total_remaining.strict_sub(distributed);
    }
    distributed_total
}

/// Everything Typer prints through rich.
#[derive(Clone, Debug)]
pub enum Renderable {
    /// A `Text`.
    Text(Text),
    /// (top, right, bottom, left); always `expand=True`.
    Padding(Box<Self>, (usize, usize, usize, usize)),
    /// `Columns(renderables)`: laid out across, as many to a row as fit.
    Columns(Vec<Self>),
    /// `@group()`: renders each in turn, measured as a whole.
    Group(Vec<Self>),
    /// `Align(renderable, "left", pad=False)`.
    AlignLeft(Box<Self>),
    /// `Constrain(renderable, width)`.
    Constrain(Box<Self>, usize),
    /// A `Table`.
    Table(Table),
    /// A `Panel`.
    Panel(Panel),
}

/// A rich `Panel` with a rounded box and a left-aligned title.
#[derive(Clone, Debug)]
pub struct Panel {
    /// What the panel frames.
    pub renderable: Box<Renderable>,
    /// The title, as markup.
    pub title: String,
    /// The style of the border and title.
    pub border_style: Option<Style>,
}

/// The measurement of a padded renderable.
fn measure_padding(options: Options, inner: &Renderable, extra: usize) -> (usize, usize) {
    let max_width = options.max_width;
    if max_width <= extra {
        return (max_width, max_width);
    }
    let (low, high) = measurement_get(options, inner);
    (
        low.strict_add(extra).min(max_width),
        high.strict_add(extra).min(max_width),
    )
}

/// `Measurement.get`: the (minimum, maximum) width `renderable` needs.
fn measurement_get(options: Options, renderable: &Renderable) -> (usize, usize) {
    let max_width = options.max_width;
    if max_width < 1 {
        return (0, 0);
    }
    let raw = match renderable {
        Renderable::Columns(_) | Renderable::Table(_) | Renderable::Panel(_) => {
            return (0, max_width);
        }
        Renderable::Text(text) => text.measure(),
        Renderable::Padding(inner, (_, right, _, left)) => {
            measure_padding(options, inner, left.strict_add(*right))
        }
        Renderable::Group(items) => items
            .iter()
            .map(|item| measurement_get(options, item))
            .fold((0, 0), |(low, high), (item_lo, item_hi)| {
                (low.max(item_lo), high.max(item_hi))
            }),
        Renderable::AlignLeft(inner) => measurement_get(options, inner),
        Renderable::Constrain(inner, width) => measurement_get(options.width(*width), inner),
    };
    // normalize, with_maximum, guard, normalize
    let normalize = |(low, high): (usize, usize)| (low.min(high), high.max(low.min(high)));
    let (low, high) = normalize(raw);
    let (clamped_lo, clamped_hi) = (low.min(max_width), high.min(max_width));
    if clamped_hi < 1 {
        return (0, 0);
    }
    normalize((clamped_lo, clamped_hi))
}

/// `Measurement.get`.
fn measure(options: Options, renderable: &Renderable) -> (usize, usize) {
    measurement_get(options, renderable)
}

/// A `Text` laid out: wrapped, joined and rendered.
fn render_text(text: &Text, options: Options) -> Vec<Segment> {
    let justify = text.justify.or(options.justify).unwrap_or(Justify::Default);
    let overflow = text.overflow.or(options.overflow).unwrap_or(Overflow::Fold);
    let no_wrap = text.no_wrap.unwrap_or(options.no_wrap);
    let lines = text.wrap(options.max_width, justify, overflow, no_wrap);
    let joined = Text::join(&Text::new("\n", None), &lines);
    joined.render(&text.end)
}

/// `Padding.__rich_console__`.
fn render_padding(
    inner: &Renderable,
    (top, right, bottom, left): (usize, usize, usize, usize),
    options: Options,
) -> Vec<Segment> {
    let width = options.max_width;
    let inner_options = options.width(width.saturating_sub(left.strict_add(right)));
    let lines = render_lines(inner, inner_options, None, true);
    let blank = Segment::new(format!("{}\n", " ".repeat(width)), None);
    let mut segments = vec![blank.clone(); top];
    for line in lines {
        if left > 0 {
            segments.push(Segment::new(" ".repeat(left), None));
        }
        segments.extend(line);
        if right > 0 {
            segments.push(Segment::new(" ".repeat(right), None));
        }
        segments.push(Segment::line());
    }
    segments.extend(iter::repeat_n(blank, bottom));
    segments
}

/// `Align.__rich_console__` for `"left"` without padding.
fn render_align_left(inner: &Renderable, options: Options) -> Vec<Segment> {
    let width = measure(options, inner).1;
    let rendered = render(
        &Renderable::Constrain(Box::new(inner.clone()), width),
        options,
    );
    let lines: Vec<Vec<Segment>> = split_lines_terminator(rendered)
        .into_iter()
        .map(|(line, _)| line)
        .collect();
    let shape_width = lines
        .iter()
        .map(|line| line_length(line))
        .max()
        .unwrap_or(0);
    let mut segments = Vec::new();
    for line in set_shape(&lines, shape_width, lines.len()) {
        segments.extend(line);
        segments.push(Segment::line());
    }
    segments
}

/// `console.render(renderable, options)`.
#[must_use]
pub fn render(renderable: &Renderable, options: Options) -> Vec<Segment> {
    if options.max_width < 1 {
        return Vec::new();
    }
    match renderable {
        Renderable::Text(text) => render_text(text, options),
        Renderable::Padding(inner, padding) => render_padding(inner, *padding, options),
        Renderable::Group(items) => items
            .iter()
            .flat_map(|item| render(item, options))
            .collect(),
        Renderable::Constrain(inner, width) => {
            render(inner, options.width((*width).min(options.max_width)))
        }
        Renderable::AlignLeft(inner) => render_align_left(inner, options),
        Renderable::Columns(items) => render_columns(items, options),
        Renderable::Table(table) => table.render(options),
        Renderable::Panel(panel) => render_panel(panel, options),
    }
}

/// `console.render_lines(renderable, options, style=style, pad=pad)`.
#[must_use]
pub fn render_lines(
    renderable: &Renderable,
    options: Options,
    style: Option<Style>,
    pad: bool,
) -> Vec<Vec<Segment>> {
    let segments = apply_style(render(renderable, options), style);
    split_and_crop_lines(segments, options.max_width, style, pad)
}

/// The gap `Columns` leaves between columns.
const WIDTH_PADDING: usize = 1;

/// The number of blank cells that complete the last row of `count` items in `columns`.
const fn row_padding(count: usize, columns: usize) -> usize {
    if count.is_multiple_of(columns) {
        0
    } else {
        columns.strict_sub(count.strict_rem(columns))
    }
}

/// Lays items of `widths_of` out `column_count` across. `None` if that fits in
/// `max_width`, else the smaller count rich retries with.
fn overflowing_count(widths_of: &[usize], column_count: usize, max_width: usize) -> Option<usize> {
    let mut widths: BTreeMap<usize, usize> = BTreeMap::new();
    let mut column_no = 0_usize;
    let padding = iter::repeat_n(0, row_padding(widths_of.len(), column_count));
    for renderable_width in widths_of.iter().copied().chain(padding) {
        let entry = widths.entry(column_no).or_insert(0);
        *entry = (*entry).max(renderable_width);
        let gaps = WIDTH_PADDING.strict_mul(widths.len().strict_sub(1));
        let total_width = widths.values().sum::<usize>().strict_add(gaps);
        if total_width > max_width {
            return Some(widths.len().strict_sub(1));
        }
        column_no = column_no.strict_add(1).strict_rem(column_count);
    }
    None
}

/// `Columns.__rich_console__`, for the defaults Typer uses.
fn render_columns(items: &[Renderable], options: Options) -> Vec<Segment> {
    if items.is_empty() {
        return Vec::new();
    }
    let widths_of: Vec<usize> = items.iter().map(|item| measure(options, item).1).collect();
    let mut column_count = items.len();
    while column_count > 1 {
        match overflowing_count(&widths_of, column_count, options.max_width) {
            Some(fewer) => column_count = fewer,
            None => break,
        }
    }
    let per_row = column_count.max(1);
    let mut cells: Vec<Option<Renderable>> = items.iter().cloned().map(Some).collect();
    cells.extend(iter::repeat_n(None, row_padding(items.len(), per_row)));
    let mut table = Table::grid();
    for chunk in cells.chunks(per_row) {
        table.add_row(chunk.to_vec());
    }
    table.render(options)
}

/// The title row of a panel `width` cells wide.
fn panel_top(
    title: &Text,
    width: usize,
    border_style: Option<Style>,
    options: Options,
) -> Vec<Segment> {
    if width <= 4 {
        let rule = "\u{2500}".repeat(width.strict_sub(2));
        return vec![Segment::new(
            format!("\u{256d}{rule}\u{256e}"),
            border_style,
        )];
    }
    let title_width = width.strict_sub(4);
    let mut text = title.clone();
    text.truncate(title_width, None, false);
    let excess = title_width.saturating_sub(text.cell_len());
    let mut aligned = text;
    if excess > 0 {
        let mut assembled = Text::new("", None);
        assembled.no_wrap = Some(true);
        assembled.end = String::new();
        assembled.append_text(&aligned);
        assembled.append_str(&"\u{2500}".repeat(excess), border_style);
        aligned = assembled;
    }
    let mut segments = vec![Segment::new("\u{256d}\u{2500}".into(), border_style)];
    segments.extend(render(
        &Renderable::Text(aligned),
        options.width(title_width),
    ));
    segments.push(Segment::new("\u{2500}\u{256e}".into(), border_style));
    segments
}

/// `Panel.__rich_console__`, for a rounded box with a left-aligned title.
fn render_panel(panel: &Panel, options: Options) -> Vec<Segment> {
    let border_style = panel.border_style;
    let renderable = Renderable::Padding(panel.renderable.clone(), (0, 1, 0, 1));
    let mut title = from_markup(&panel.title, None);
    title.end = String::new();
    title.chars = title
        .chars
        .iter()
        .map(|character| if *character == '\n' { ' ' } else { *character })
        .collect();
    title.no_wrap = Some(true);
    title.expand_tabs(8);
    title.pad(1);
    title.stylize_before(border_style);
    let available = options.max_width.saturating_sub(2);
    let child_width = available.min(available.max(title.cell_len().strict_add(2)));
    let width = child_width.strict_add(2);
    let child_options = Options {
        max_width: child_width,
        ..options
    };
    let lines = render_lines(&renderable, child_options, None, true);
    let mut segments = panel_top(&title, width, border_style, child_options);
    segments.push(Segment::line());
    for line in lines {
        segments.push(Segment::new("\u{2502}".into(), border_style));
        segments.extend(line);
        segments.push(Segment::new("\u{2502}".into(), border_style));
        segments.push(Segment::line());
    }
    let rule = "\u{2500}".repeat(child_width);
    segments.push(Segment::new(
        format!("\u{2570}{rule}\u{256f}"),
        border_style,
    ));
    segments.push(Segment::line());
    segments
}

// ------------------------------------------------------------------------ console

/// Each line of `segments` with `style` applied beneath, newlines kept.
fn style_lines(segments: Vec<Segment>, style: Option<Style>) -> Vec<Segment> {
    let mut styled = Vec::new();
    for (line, newline) in split_lines_terminator(segments) {
        styled.extend(apply_style(line, style));
        if newline {
            styled.push(Segment::line());
        }
    }
    styled
}

/// Each line of `segments` cropped to `width`, newlines kept.
fn crop_lines(segments: Vec<Segment>, width: usize) -> Vec<Segment> {
    let mut cropped = Vec::new();
    for (line, newline) in split_lines_terminator(segments) {
        cropped.extend(adjust_line_length(&line, width, None, false));
        if newline {
            cropped.push(Segment::line());
        }
    }
    cropped
}

/// What rich decides about a stream: its width and whether, and how, to colour it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Console {
    /// The width lines are laid out to.
    pub width: usize,
    /// Whether styles are written as ANSI escapes.
    pub color: bool,
    /// Whether `NO_COLOR` strips the colours from those styles.
    pub no_color: bool,
}

impl Console {
    /// The options a top-level renderable is laid out with.
    const fn options(self) -> Options {
        Options {
            max_width: self.width,
            justify: None,
            overflow: None,
            no_wrap: false,
        }
    }

    /// `console.print(renderable, style=style)`, returned rather than written.
    #[must_use]
    pub fn print(self, renderable: &Renderable, style: Option<Style>) -> String {
        let rendered = render(renderable, self.options());
        let segments = if style.is_none() {
            rendered
        } else {
            style_lines(rendered, style)
        };
        // crop=True: split_and_crop_lines(..., pad=False), keeping newlines.
        self.render_buffer(&crop_lines(segments, self.width))
    }

    /// The SGR parameters `segment` is written with; empty when it is written plain.
    fn segment_codes(self, segment: &Segment) -> String {
        match segment.style {
            Some(style) if self.color && !segment.text.is_empty() => {
                if self.no_color {
                    style.without_color().ansi_codes()
                } else {
                    style.ansi_codes()
                }
            }
            _ => String::new(),
        }
    }

    /// `_render_buffer`: the segments as a string, styled with ANSI escapes if colour is on.
    fn render_buffer(self, segments: &[Segment]) -> String {
        let mut out = String::new();
        for segment in segments {
            let codes = self.segment_codes(segment);
            if codes.is_empty() {
                out.push_str(&segment.text);
            } else {
                write!(out, "\x1b[{codes}m{}\x1b[0m", segment.text).unwrap_or_default();
            }
        }
        out
    }

    /// `console.print(str, style=style)`: markup, then the console's highlighter.
    #[must_use]
    pub fn print_markup(self, markup: &str, style: Option<Style>) -> String {
        let marked = from_markup(markup, None);
        let mut highlighted = option_highlighter(&Text::new(&marked.plain(), None));
        highlighted.spans.extend(marked.spans.iter().copied());
        self.print(&Renderable::Text(highlighted), style)
    }
}
