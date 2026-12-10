use core::cmp::Ordering;
use core::fmt::Write as _;
use std::collections::BTreeMap;

fn printable(character: char) -> bool {
    if character == ' ' {
        return true;
    }
    if character.is_control() {
        return false;
    }
    let format_or_separator = matches!(u32::from(character),
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xA0 | 0x1680
        | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 | 0xE000..=0xF8FF);
    !format_or_separator
}

#[must_use]
pub fn repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for character in value.chars() {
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
            _ if printable(character) => out.push(character),
            _ if code < 0x100 => write!(out, "\\x{code:02x}").unwrap_or_default(),
            _ if code < 0x1_0000 => write!(out, "\\u{code:04x}").unwrap_or_default(),
            _ => write!(out, "\\U{code:08x}").unwrap_or_default(),
        }
    }
    out.push(quote);
    out
}

#[derive(Clone, Copy, Debug)]
struct Ratio {
    numerator: u128,
    denominator: u128,
}

impl Ratio {
    fn new(matches: usize, length: usize) -> Self {
        if length == 0 {
            return Self {
                numerator: 1,
                denominator: 1,
            };
        }
        Self {
            numerator: widen(matches).strict_mul(2),
            denominator: widen(length),
        }
    }

    const fn meets_cutoff(self) -> bool {
        self.numerator.strict_mul(5) >= self.denominator.strict_mul(3)
    }

    fn cmp_value(self, other: Self) -> Ordering {
        self.numerator
            .strict_mul(other.denominator)
            .cmp(&other.numerator.strict_mul(self.denominator))
    }
}

fn widen(count: usize) -> u128 {
    u128::try_from(count).unwrap_or(u128::MAX)
}

fn same_at(left: &[char], left_index: usize, right: &[char], right_index: usize) -> bool {
    matches!((left.get(left_index), right.get(right_index)), (Some(lhs), Some(rhs)) if lhs == rhs)
}

#[derive(Clone, Copy, Debug)]
struct Window {
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
}

struct SequenceMatcher<'seq> {
    seq_a: &'seq [char],
    seq_b: &'seq [char],
    b2j: BTreeMap<char, Vec<usize>>,
}

impl<'seq> SequenceMatcher<'seq> {
    fn new(seq_a: &'seq [char], seq_b: &'seq [char]) -> Self {
        let mut b2j: BTreeMap<char, Vec<usize>> = BTreeMap::new();
        for (index, character) in seq_b.iter().enumerate() {
            b2j.entry(*character).or_default().push(index);
        }
        let length = seq_b.len();
        if length >= 200 {
            let ntest = length.strict_div(100).strict_add(1);
            b2j.retain(|_, indices| indices.len() <= ntest);
        }
        SequenceMatcher { seq_a, seq_b, b2j }
    }

    fn extend_runs(
        &self,
        (i, character): (usize, &char),
        window: Window,
        j2len: &BTreeMap<usize, usize>,
        best: &mut (usize, usize, usize),
    ) -> BTreeMap<usize, usize> {
        let mut newj2len = BTreeMap::new();
        let indices = self.b2j.get(character).map_or(&[][..], Vec::as_slice);
        for &j in indices
            .iter()
            .skip_while(|&&j| j < window.blo)
            .take_while(|&&j| j < window.bhi)
        {
            let k = j
                .checked_sub(1)
                .and_then(|previous| j2len.get(&previous))
                .copied()
                .unwrap_or(0)
                .strict_add(1);
            let _replaced: Option<usize> = newj2len.insert(j, k);
            if k > best.2 {
                *best = (
                    i.strict_add(1).strict_sub(k),
                    j.strict_add(1).strict_sub(k),
                    k,
                );
            }
        }
        newj2len
    }

    fn find_longest_match(&self, window: Window) -> (usize, usize, usize) {
        let (seq_a, seq_b) = (self.seq_a, self.seq_b);
        let mut best = (window.alo, window.blo, 0);
        let mut j2len: BTreeMap<usize, usize> = BTreeMap::new();
        for entry in seq_a.iter().enumerate().take(window.ahi).skip(window.alo) {
            j2len = self.extend_runs(entry, window, &j2len, &mut best);
        }
        let (mut start_a, mut start_b, mut size) = best;
        while start_a > window.alo
            && start_b > window.blo
            && same_at(seq_a, start_a.strict_sub(1), seq_b, start_b.strict_sub(1))
        {
            start_a = start_a.strict_sub(1);
            start_b = start_b.strict_sub(1);
            size = size.strict_add(1);
        }
        while start_a.strict_add(size) < window.ahi
            && start_b.strict_add(size) < window.bhi
            && same_at(
                seq_a,
                start_a.strict_add(size),
                seq_b,
                start_b.strict_add(size),
            )
        {
            size = size.strict_add(1);
        }
        (start_a, start_b, size)
    }

    fn matches(&self) -> usize {
        let mut queue = vec![Window {
            alo: 0,
            ahi: self.seq_a.len(),
            blo: 0,
            bhi: self.seq_b.len(),
        }];
        let mut total: usize = 0;
        while let Some(window) = queue.pop() {
            let (i, j, k) = self.find_longest_match(window);
            if k == 0 {
                continue;
            }
            total = total.strict_add(k);
            if window.alo < i && window.blo < j {
                queue.push(Window {
                    alo: window.alo,
                    ahi: i,
                    blo: window.blo,
                    bhi: j,
                });
            }
            if i.strict_add(k) < window.ahi && j.strict_add(k) < window.bhi {
                queue.push(Window {
                    alo: i.strict_add(k),
                    ahi: window.ahi,
                    blo: j.strict_add(k),
                    bhi: window.bhi,
                });
            }
        }
        total
    }

    const fn length(&self) -> usize {
        self.seq_a.len().strict_add(self.seq_b.len())
    }

    fn ratio(&self) -> Ratio {
        Ratio::new(self.matches(), self.length())
    }

    fn quick_ratio(&self) -> Ratio {
        let mut available: BTreeMap<char, isize> = BTreeMap::new();
        for character in self.seq_b {
            let count = available.entry(*character).or_default();
            *count = count.strict_add(1);
        }
        let mut matches: usize = 0;
        for character in self.seq_a {
            let count = available.entry(*character).or_default();
            if *count > 0 {
                matches = matches.strict_add(1);
            }
            *count = count.strict_sub(1);
        }
        Ratio::new(matches, self.length())
    }

    fn real_quick_ratio(&self) -> Ratio {
        Ratio::new(self.seq_a.len().min(self.seq_b.len()), self.length())
    }
}

#[must_use]
pub fn get_close_matches(word: &str, possibilities: &[String]) -> Vec<String> {
    let seq_b: Vec<char> = word.chars().collect();
    let mut result: Vec<(Ratio, String)> = Vec::new();
    for possibility in possibilities {
        let seq_a: Vec<char> = possibility.chars().collect();
        let matcher = SequenceMatcher::new(&seq_a, &seq_b);
        if !matcher.real_quick_ratio().meets_cutoff() || !matcher.quick_ratio().meets_cutoff() {
            continue;
        }
        let ratio = matcher.ratio();
        if ratio.meets_cutoff() {
            result.push((ratio, possibility.clone()));
        }
    }
    result.sort_by(|lhs, rhs| rhs.0.cmp_value(lhs.0).then_with(|| rhs.1.cmp(&lhs.1)));
    result
        .into_iter()
        .take(3)
        .map(|(_, possibility)| possibility)
        .collect()
}

#[must_use]
pub fn cleandoc(doc: &str) -> String {
    let expanded = expandtabs(doc);
    let mut lines: Vec<String> = expanded.split('\n').map(String::from).collect();
    let margin = lines
        .iter()
        .skip(1)
        .filter_map(|line| {
            let content = line.trim_start_matches(' ');
            (!content.is_empty()).then(|| line.len().strict_sub(content.len()))
        })
        .min();
    if let Some(first) = lines.first_mut() {
        *first = first.trim_start().to_owned();
    }
    if let Some(indent) = margin {
        for line in lines.iter_mut().skip(1) {
            *line = line.chars().skip(indent).collect();
        }
    }
    let Some(start) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let end = lines
        .iter()
        .rposition(|line| !line.is_empty())
        .map_or(start, |last| last.strict_add(1));
    lines.get(start..end).unwrap_or_default().join("\n")
}

fn expandtabs(text: &str) -> String {
    let mut out = String::new();
    let mut column: usize = 0;
    for character in text.chars() {
        match character {
            '\t' => {
                let spaces = 8_usize.strict_sub(column.strict_rem(8));
                out.push_str(&" ".repeat(spaces));
                column = column.strict_add(spaces);
            }
            '\n' | '\r' => {
                out.push(character);
                column = 0;
            }
            _ => {
                out.push(character);
                column = column.strict_add(1);
            }
        }
    }
    out
}

const fn tw_space(character: char) -> bool {
    matches!(character, '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ')
}

fn word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

fn letter(character: Option<&char>) -> bool {
    character.is_some_and(|&found| word(found) && !found.is_numeric())
}

fn word_punct(character: char) -> bool {
    word(character) || "!\"'&.,?".contains(character)
}

fn run_len(text: &[char], predicate: impl Fn(char) -> bool) -> usize {
    text.iter()
        .take_while(|&&character| predicate(character))
        .count()
}

fn dashes_then_word(text: &[char], from: usize) -> bool {
    let run = run_len(text.get(from..).unwrap_or_default(), |character| {
        character == '-'
    });
    run >= 2
        && text
            .get(from.strict_add(run))
            .is_some_and(|&found| word(found))
}

fn hyphen_splits(text: &[char], after: usize) -> bool {
    let back = |offset: usize| text.get(after.checked_sub(offset)?);
    let ahead = |offset: usize| text.get(after.checked_add(offset)?);
    let behind = (letter(back(3)) && letter(back(2)))
        || (letter(back(4)) && back(3) == Some(&'-') && letter(back(2)));
    behind && letter(ahead(0)) && (letter(ahead(1)) || (ahead(1) == Some(&'-') && letter(ahead(2))))
}

fn wordsep_at(text: &[char], start: usize) -> Option<usize> {
    let rest = text.get(start..)?;
    let &first = rest.first()?;
    if tw_space(first) {
        return Some(start.strict_add(run_len(rest, tw_space)));
    }
    let after_word_punct = start
        .checked_sub(1)
        .and_then(|previous| text.get(previous))
        .is_some_and(|&found| word_punct(found));
    if after_word_punct && dashes_then_word(text, start) {
        return Some(start.strict_add(run_len(rest, |character| character == '-')));
    }
    let mut end = start;
    while text.get(end).is_some_and(|&found| !tw_space(found)) {
        end = end.strict_add(1);
        if text.get(end) == Some(&'-') && hyphen_splits(text, end.strict_add(1)) {
            return Some(end.strict_add(1));
        }
        if text.get(end).is_none_or(|&found| tw_space(found)) {
            return Some(end);
        }
        let after_punct = text
            .get(end.strict_sub(1))
            .is_some_and(|&found| word_punct(found));
        if after_punct && dashes_then_word(text, end) {
            return Some(end);
        }
    }
    None
}

fn collect_range(text: &[char], start: usize, end: usize) -> String {
    text.get(start..end).unwrap_or_default().iter().collect()
}

fn chunks(text: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut position = 0;
    while position < text.len() {
        let found = wordsep_at(text, position);
        if let Some(end) = found {
            if position > last {
                out.push(collect_range(text, last, position));
            }
            out.push(collect_range(text, position, end));
            last = end;
        }
        position = found.unwrap_or_else(|| position.strict_add(1));
    }
    if last < text.len() {
        out.push(collect_range(text, last, text.len()));
    }
    out
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

fn wrap_line(chunks: &mut Vec<String>, width: Option<usize>) -> Vec<String> {
    let fits = |used: usize, chunk: &String| {
        width.is_some_and(|room| used.strict_add(char_len(chunk)) <= room)
    };
    let mut current: Vec<String> = Vec::new();
    let mut current_len: usize = 0;
    while let Some(chunk) = chunks.pop_if(|chunk| fits(current_len, chunk)) {
        current_len = current_len.strict_add(char_len(&chunk));
        current.push(chunk);
    }
    if let Some(chunk) = chunks.last_mut()
        && width.is_none_or(|room| char_len(chunk) > room)
    {
        let space_left = width.map_or(1, |room| room.saturating_sub(current_len).max(1));
        let cut: String = chunk.chars().take(space_left).collect();
        *chunk = chunk.chars().skip(space_left).collect();
        current.push(cut);
    }
    let _blank: Option<String> = current.pop_if(|chunk| chunk.trim().is_empty());
    current
}

#[must_use]
pub fn fill(text: &str, width: usize, initial_indent: &str, subsequent_indent: &str) -> String {
    let chars: Vec<char> = expandtabs(text).chars().collect();
    let mut pending = chunks(&chars);
    pending.reverse();
    let mut lines: Vec<String> = Vec::new();
    while !pending.is_empty() {
        let indent = if lines.is_empty() {
            initial_indent
        } else {
            subsequent_indent
        };
        if !lines.is_empty() {
            let _blank: Option<String> = pending.pop_if(|chunk| chunk.trim().is_empty());
        }
        let current = wrap_line(&mut pending, width.checked_sub(char_len(indent)));
        if !current.is_empty() {
            lines.push(format!("{indent}{}", current.concat()));
        }
    }
    lines.join("\n")
}

#[must_use]
pub fn wrap_text(
    text: &str,
    width: usize,
    initial_indent: &str,
    subsequent_indent: &str,
) -> String {
    fill(text, width, initial_indent, subsequent_indent)
}

struct Paragraph {
    indent: usize,
    raw: bool,
    text: String,
}

fn flush_paragraph(
    paragraphs: &mut Vec<Paragraph>,
    buf: &mut Vec<String>,
    measured: Option<usize>,
) {
    let indent = measured.unwrap_or(0);
    match buf.split_first() {
        None => return,
        Some((first, rest)) if first.trim() == "\u{8}" => paragraphs.push(Paragraph {
            indent,
            raw: true,
            text: rest.join("\n"),
        }),
        Some(_) => paragraphs.push(Paragraph {
            indent,
            raw: false,
            text: buf.join(" "),
        }),
    }
    buf.clear();
}

#[must_use]
pub fn wrap_paragraphs(
    text: &str,
    width: usize,
    initial_indent: &str,
    subsequent_indent: &str,
) -> String {
    let expanded = expandtabs(text);
    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut indent: Option<usize> = None;
    for line in expanded.lines() {
        if line.is_empty() {
            flush_paragraph(&mut paragraphs, &mut buf, indent);
            indent = None;
        } else if indent.is_none() {
            let stripped = line.trim_start();
            indent = Some(char_len(line).strict_sub(char_len(stripped)));
            buf.push(stripped.to_owned());
        } else {
            buf.push(line.to_owned());
        }
    }
    flush_paragraph(&mut paragraphs, &mut buf, indent);
    paragraphs
        .into_iter()
        .map(|paragraph| {
            let initial = format!("{initial_indent}{}", " ".repeat(paragraph.indent));
            let subsequent = format!("{subsequent_indent}{}", " ".repeat(paragraph.indent));
            if paragraph.raw {
                paragraph
                    .text
                    .lines()
                    .enumerate()
                    .map(|(index, line)| {
                        format!("{}{line}", if index == 0 { &initial } else { &subsequent })
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                fill(&paragraph.text, width, &initial, &subsequent)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::{chunks, get_close_matches, repr, wrap_text};

    #[test]
    fn repr_picks_quotes_like_python() {
        assert_eq!(repr("foo"), "'foo'");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("a\"b"), "'a\"b'");
        assert_eq!(repr("a'\"b"), "'a\\'\"b'");
        assert_eq!(repr("\t\x01\u{e9}"), "'\\t\\x01\u{e9}'");
    }

    #[test]
    fn close_matches_follow_difflib() {
        let options: Vec<String> = ["--allow", "--deny", "--ignore", "--preset"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let mut matches = get_close_matches("--pre", &options);
        matches.sort();
        assert_eq!(matches, vec!["--ignore", "--preset"]);
        assert_eq!(
            get_close_matches("chek", &["check".to_owned()]),
            vec!["check"]
        );
        assert!(get_close_matches("zzz", &["check".to_owned()]).is_empty());
    }

    #[test]
    fn splits_chunks_like_textwrap() {
        let split = |text: &str| chunks(&text.chars().collect::<Vec<_>>());
        assert_eq!(split("the deny-list."), vec!["the", " ", "deny-", "list."]);
        assert_eq!(
            split("--statistics along"),
            vec!["--statistics", " ", "along"]
        );
        assert_eq!(
            split("Comma-separated, x--y"),
            vec!["Comma-", "separated,", " ", "x", "--", "y"]
        );
        assert_eq!(split("a1-b2 well-x"), vec!["a1-b2", " ", "well-x"]);
    }

    #[test]
    fn wraps_like_textwrap() {
        assert_eq!(
            wrap_text(
                "[OPTIONS] COMMAND [ARGS]...",
                78,
                "Usage: noprim ",
                "       "
            ),
            "Usage: noprim [OPTIONS] COMMAND [ARGS]..."
        );
        assert_eq!(
            wrap_text(
                "[OPTIONS] COMMAND [ARGS]...",
                30,
                "Usage: noprim ",
                "              "
            ),
            "Usage: noprim [OPTIONS]\n              COMMAND\n              [ARGS]..."
        );
    }
}
