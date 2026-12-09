//! Python standard-library behaviour the CLI's text depends on: `repr(str)`,
//! `difflib.get_close_matches`, `inspect.cleandoc` and click's `TextWrapper.fill`.
use std::collections::HashMap;

/// `str.isprintable`, approximated without a Unicode category table: controls,
/// the common format characters and non-space separators are not printable.
fn printable(c: char) -> bool {
    if c == ' ' {
        return true;
    }
    if c.is_control() {
        return false;
    }
    let code = c as u32;
    let format_or_separator = matches!(code,
        0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x180E | 0x200B..=0x200F | 0x2028..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0xA0 | 0x1680
        | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 | 0xE000..=0xF8FF);
    !format_or_separator
}

/// `repr(value)` for a `str`.
pub fn repr(value: &str) -> String {
    let quote = if value.contains('\'') && !value.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if printable(c) => out.push(c),
            c if (c as u32) < 0x100 => out.push_str(&format!("\\x{:02x}", c as u32)),
            c if (c as u32) < 0x10000 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push_str(&format!("\\U{:08x}", c as u32)),
        }
    }
    out.push(quote);
    out
}

struct SequenceMatcher<'s> {
    a: &'s [char],
    b: &'s [char],
    b2j: HashMap<char, Vec<usize>>,
}

impl<'s> SequenceMatcher<'s> {
    fn new(a: &'s [char], b: &'s [char]) -> Self {
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (index, c) in b.iter().enumerate() {
            b2j.entry(*c).or_default().push(index);
        }
        let n = b.len();
        if n >= 200 {
            let ntest = n / 100 + 1;
            b2j.retain(|_, indices| indices.len() <= ntest);
        }
        SequenceMatcher { a, b, b2j }
    }

    fn find_longest_match(
        &self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let (a, b) = (self.a, self.b);
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for (i, c) in a.iter().enumerate().take(ahi).skip(alo) {
            let mut newj2len = HashMap::new();
            if let Some(indices) = self.b2j.get(c) {
                for &j in indices {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j
                        .checked_sub(1)
                        .and_then(|p| j2len.get(&p))
                        .copied()
                        .unwrap_or(0)
                        + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi
            && bestj + bestsize < bhi
            && a[besti + bestsize] == b[bestj + bestsize]
        {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    }

    fn matches(&self) -> usize {
        let mut queue = vec![(0, self.a.len(), 0, self.b.len())];
        let mut total = 0;
        while let Some((alo, ahi, blo, bhi)) = queue.pop() {
            let (i, j, k) = self.find_longest_match(alo, ahi, blo, bhi);
            if k > 0 {
                total += k;
                if alo < i && blo < j {
                    queue.push((alo, i, blo, j));
                }
                if i + k < ahi && j + k < bhi {
                    queue.push((i + k, ahi, j + k, bhi));
                }
            }
        }
        total
    }

    fn ratio(&self) -> f64 {
        calculate_ratio(self.matches(), self.a.len() + self.b.len())
    }

    fn quick_ratio(&self) -> f64 {
        let mut available: HashMap<char, isize> = HashMap::new();
        for c in self.b {
            *available.entry(*c).or_default() += 1;
        }
        let mut matches = 0;
        for c in self.a {
            let count = available.entry(*c).or_default();
            if *count > 0 {
                matches += 1;
            }
            *count -= 1;
        }
        calculate_ratio(matches, self.a.len() + self.b.len())
    }

    fn real_quick_ratio(&self) -> f64 {
        calculate_ratio(self.a.len().min(self.b.len()), self.a.len() + self.b.len())
    }
}

fn calculate_ratio(matches: usize, length: usize) -> f64 {
    if length == 0 {
        1.0
    } else {
        2.0 * matches as f64 / length as f64
    }
}

/// `difflib.get_close_matches(word, possibilities)` with n=3, cutoff=0.6.
pub fn get_close_matches(word: &str, possibilities: &[String]) -> Vec<String> {
    let b: Vec<char> = word.chars().collect();
    let mut result: Vec<(f64, String)> = Vec::new();
    for x in possibilities {
        let a: Vec<char> = x.chars().collect();
        let matcher = SequenceMatcher::new(&a, &b);
        if matcher.real_quick_ratio() >= 0.6 && matcher.quick_ratio() >= 0.6 {
            let ratio = matcher.ratio();
            if ratio >= 0.6 {
                result.push((ratio, x.clone()));
            }
        }
    }
    // heapq.nlargest over (score, x): ties go to the larger string.
    result.sort_by(|l, r| r.0.partial_cmp(&l.0).unwrap().then_with(|| r.1.cmp(&l.1)));
    result.into_iter().take(3).map(|(_, x)| x).collect()
}

/// `inspect.cleandoc`.
pub fn cleandoc(doc: &str) -> String {
    let expanded = expandtabs(doc);
    let mut lines: Vec<String> = expanded.split('\n').map(String::from).collect();
    let margin = lines
        .iter()
        .skip(1)
        .filter_map(|l| {
            let content = l.trim_start_matches(' ');
            (!content.is_empty()).then_some(l.len() - content.len())
        })
        .min();
    if let Some(first) = lines.first_mut() {
        *first = first.trim_start().to_string();
    }
    if let Some(margin) = margin {
        for line in lines.iter_mut().skip(1) {
            *line = line.chars().skip(margin).collect();
        }
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn expandtabs(text: &str) -> String {
    let mut out = String::new();
    let mut column = 0;
    for c in text.chars() {
        match c {
            '\t' => {
                let spaces = 8 - column % 8;
                out.push_str(&" ".repeat(spaces));
                column += spaces;
            }
            '\n' | '\r' => {
                out.push(c);
                column = 0;
            }
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

fn tw_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{0b}' | '\u{0c}' | '\r' | ' ')
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `[^\d\W]`
fn letter(c: Option<&char>) -> bool {
    c.is_some_and(|c| word(*c) && !c.is_numeric())
}

/// `[\w!"'&.,?]`
fn word_punct(c: char) -> bool {
    word(c) || "!\"'&.,?".contains(c)
}

fn dashes_then_word(text: &[char], at: usize) -> bool {
    let run = text[at.min(text.len())..]
        .iter()
        .take_while(|c| **c == '-')
        .count();
    run >= 2 && text.get(at + run).is_some_and(|c| word(*c))
}

/// One match of `textwrap.TextWrapper.wordsep_re` starting at `p`: its end.
fn wordsep_at(text: &[char], p: usize) -> Option<usize> {
    if tw_space(text[p]) {
        return Some(p + text[p..].iter().take_while(|c| tw_space(**c)).count());
    }
    if p > 0 && word_punct(text[p - 1]) && dashes_then_word(text, p) {
        return Some(p + text[p..].iter().take_while(|c| **c == '-').count());
    }
    let mut e = p;
    while e < text.len() && !tw_space(text[e]) {
        e += 1;
        // hyphenated word
        if text.get(e) == Some(&'-') {
            let q = e + 1;
            let behind = (q >= 3 && letter(text.get(q - 3)) && letter(text.get(q - 2)))
                || (q >= 4
                    && letter(text.get(q - 4))
                    && text[q - 3] == '-'
                    && letter(text.get(q - 2)));
            let ahead = letter(text.get(q))
                && (letter(text.get(q + 1))
                    || (text.get(q + 1) == Some(&'-') && letter(text.get(q + 2))));
            if behind && ahead {
                return Some(q);
            }
        }
        // end of word
        if e == text.len() || tw_space(text[e]) {
            return Some(e);
        }
        // em-dash
        if word_punct(text[e - 1]) && dashes_then_word(text, e) {
            return Some(e);
        }
    }
    None
}

/// `TextWrapper._split`: `wordsep_re.split(text)`, empties dropped.
fn chunks(text: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    let mut p = 0;
    while p < text.len() {
        match wordsep_at(text, p) {
            Some(end) => {
                if p > last {
                    out.push(text[last..p].iter().collect());
                }
                out.push(text[p..end].iter().collect());
                last = end;
                p = end;
            }
            None => p += 1,
        }
    }
    if last < text.len() {
        out.push(text[last..].iter().collect());
    }
    out
}

/// click's `TextWrapper.fill` (break_on_hyphens, drop_whitespace, the overridden
/// long-word cut).
pub fn fill(text: &str, width: usize, initial_indent: &str, subsequent_indent: &str) -> String {
    let text: Vec<char> = expandtabs(text).chars().collect();
    let mut chunks = chunks(&text);
    chunks.reverse();
    let len = |s: &String| s.chars().count();
    let mut lines: Vec<String> = Vec::new();
    while !chunks.is_empty() {
        let indent = if lines.is_empty() {
            initial_indent
        } else {
            subsequent_indent
        };
        let width = width as isize - indent.chars().count() as isize;
        if chunks.last().unwrap().trim().is_empty() && !lines.is_empty() {
            chunks.pop();
        }
        let mut current: Vec<String> = Vec::new();
        let mut current_len = 0isize;
        while let Some(chunk) = chunks.last() {
            let length = len(chunk) as isize;
            if current_len + length <= width {
                current_len += length;
                current.push(chunks.pop().unwrap());
            } else {
                break;
            }
        }
        if let Some(chunk) = chunks.last_mut() {
            if len(chunk) as isize > width {
                let space_left = (width - current_len).max(1) as usize;
                let cut: String = chunk.chars().take(space_left).collect();
                *chunk = chunk.chars().skip(space_left).collect();
                current.push(cut);
            }
        }
        if current.last().is_some_and(|c| c.trim().is_empty()) {
            current.pop();
        }
        if !current.is_empty() {
            lines.push(format!("{indent}{}", current.concat()));
        }
    }
    lines.join("\n")
}

/// click's `wrap_text(text, width, initial_indent, subsequent_indent)`.
pub fn wrap_text(
    text: &str,
    width: usize,
    initial_indent: &str,
    subsequent_indent: &str,
) -> String {
    fill(text, width, initial_indent, subsequent_indent)
}

/// click's `wrap_text(..., preserve_paragraphs=True)`.
pub fn wrap_paragraphs(
    text: &str,
    width: usize,
    initial_indent: &str,
    subsequent_indent: &str,
) -> String {
    let text = expandtabs(text);
    let mut paragraphs: Vec<(usize, bool, String)> = Vec::new();
    let mut buf: Vec<String> = Vec::new();
    let mut indent: Option<usize> = None;
    let mut flush = |buf: &mut Vec<String>, indent: Option<usize>| {
        if buf.is_empty() {
            return;
        }
        if buf[0].trim() == "\u{8}" {
            paragraphs.push((indent.unwrap_or(0), true, buf[1..].join("\n")));
        } else {
            paragraphs.push((indent.unwrap_or(0), false, buf.join(" ")));
        }
        buf.clear();
    };
    for line in text.lines() {
        if line.is_empty() {
            flush(&mut buf, indent);
            indent = None;
        } else {
            let mut line = line.to_string();
            if indent.is_none() {
                let stripped = line.trim_start().to_string();
                indent = Some(line.chars().count() - stripped.chars().count());
                line = stripped;
            }
            buf.push(line);
        }
    }
    flush(&mut buf, indent);
    paragraphs
        .into_iter()
        .map(|(extra, raw, text)| {
            let initial = format!("{initial_indent}{}", " ".repeat(extra));
            let subsequent = format!("{subsequent_indent}{}", " ".repeat(extra));
            if raw {
                text.lines()
                    .enumerate()
                    .map(|(i, l)| format!("{}{l}", if i == 0 { &initial } else { &subsequent }))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                fill(&text, width, &initial, &subsequent)
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repr_picks_quotes_like_python() {
        assert_eq!(repr("foo"), "'foo'");
        assert_eq!(repr("it's"), "\"it's\"");
        assert_eq!(repr("a\"b"), "'a\"b'");
        assert_eq!(repr("a'\"b"), "'a\\'\"b'");
        assert_eq!(repr("\t\x01é"), "'\\t\\x01é'");
    }

    #[test]
    fn close_matches_follow_difflib() {
        let options: Vec<String> = ["--allow", "--deny", "--ignore", "--preset"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut matches = get_close_matches("--pre", &options);
        matches.sort();
        assert_eq!(matches, vec!["--ignore", "--preset"]);
        assert_eq!(
            get_close_matches("chek", &["check".to_string()]),
            vec!["check"]
        );
        assert!(get_close_matches("zzz", &["check".to_string()]).is_empty());
    }

    #[test]
    fn splits_chunks_like_textwrap() {
        let split = |t: &str| chunks(&t.chars().collect::<Vec<_>>());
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
