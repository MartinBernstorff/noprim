//! OWNER: agent C. Port of `pathspec.PathSpec.from_lines("gitignore", ...)` matching.
//!
//! pathspec 1.1.1 maps "gitignore" to `GitIgnoreBasicPattern` and, with neither re2
//! nor hyperscan installed, matches with the "simple" backend: every pattern compiles
//! to a Python regex that is `search`ed against the path, and the last pattern that
//! matches decides. This module builds the same regexes, but in `regex`-crate syntax:
//! Python's `$` (end, or before a final newline) and its bracket expressions are
//! translated rather than copied, so the two engines agree on every input.
use crate::settings::pyrepr::str_repr;
use core::fmt::Write as _;
use regex::Regex;

#[derive(Debug, Clone)]
struct CompiledPattern {
    regex: Regex,
    include: bool,
}

/// A compiled `pathspec.PathSpec` of gitignore patterns.
#[derive(Debug, Clone)]
pub struct PathSpec {
    /// Non-null patterns, in reverse order: the first that matches wins.
    patterns: Vec<CompiledPattern>,
}

/// What constructing the spec raises in Python: `GitIgnorePatternError` ("Invalid
/// git pattern: '...'") or `re.error` for a bracket expression Python's `re` rejects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternError(pub String);

impl PathSpec {
    /// Compiles gitignore lines, crashing where Python raises while compiling a
    /// pattern (an uncaught exception there, too). Use [`PathSpec::try_from_lines`] to
    /// handle it.
    ///
    /// # Panics
    ///
    /// When a pattern is invalid, with the message Python's exception carries.
    #[must_use]
    #[expect(
        clippy::panic,
        reason = "Python lets the pattern error escape uncaught; callers rely on the crash"
    )]
    pub fn from_lines(lines: &[String]) -> Self {
        match Self::try_from_lines(lines) {
            Ok(spec) => spec,
            Err(error) => panic!("{}", error.0),
        }
    }

    /// Compiles gitignore lines.
    ///
    /// # Errors
    ///
    /// The message Python raises for the first pattern that does not compile.
    pub fn try_from_lines(lines: &[String]) -> Result<Self, PatternError> {
        let mut patterns = Vec::new();
        for line in lines {
            // `from_lines` skips falsy lines before the factory sees them.
            if line.is_empty() {
                continue;
            }
            if let Some((regex, include)) = pattern_to_regex(line)? {
                patterns.push(CompiledPattern { regex, include });
            }
        }
        patterns.reverse();
        Ok(Self { patterns })
    }

    /// `PathSpec.match_file(path)` with the same pathspec version the Python uses.
    #[must_use]
    pub fn match_file(&self, path: &str) -> bool {
        let file = normalize_file(path);
        for pattern in &self.patterns {
            if pattern.regex.is_match(file) {
                return pattern.include;
            }
        }
        false
    }
}

/// `util.normalize_file` on POSIX: no separators to translate; drop one leading "/"
/// or else one leading "./".
fn normalize_file(path: &str) -> &str {
    path.strip_prefix('/')
        .or_else(|| path.strip_prefix("./"))
        .unwrap_or(path)
}

fn invalid(original: &str) -> PatternError {
    PatternError(format!("Invalid git pattern: {}", str_repr(original)))
}

/// Python's `str.rstrip()` with no argument: strips Unicode whitespace.
fn python_rstrip(text: &str) -> &str {
    text.trim_end_matches(is_python_whitespace)
}

/// Python's `str.isspace()` for one character.
#[must_use]
pub const fn is_python_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n'
            | '\x0b'
            | '\x0c'
            | '\r'
            | '\x1c'
            | '\x1d'
            | '\x1e'
            | '\x1f'
            | ' '
            | '\u{85}'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

/// Python's `$` outside MULTILINE: the end, or just before a newline that ends the
/// string. Only ever searched for, so consuming the newline is harmless.
const END: &str = r"(?:\n?\z)";

/// A compiled pattern and whether it includes (rather than negates); `None` is a null
/// pattern.
type Compiled = Option<(Regex, bool)>;

/// `GitIgnoreBasicPattern.pattern_to_regex`, compiled.
fn pattern_to_regex(pattern: &str) -> Result<Compiled, PatternError> {
    let stripped: &str = if pattern.ends_with("\\ ") {
        pattern
    } else {
        python_rstrip(pattern)
    };
    if stripped.is_empty() || stripped.starts_with('#') {
        return Ok(None);
    }
    let (include, pattern_str) = stripped
        .strip_prefix('!')
        .map_or((true, stripped), |rest| (false, rest));
    let orig_segs: Vec<String> = pattern_str.split('/').map(String::from).collect();
    let is_dir_pattern = pattern_str != "/" && orig_segs.last().is_some_and(String::is_empty);
    let regex = match normalize_segments(is_dir_pattern, orig_segs) {
        Err(()) => return Err(invalid(pattern)),
        Ok(Normalized::Override(regex)) => regex.to_owned(),
        Ok(Normalized::Segments(segs)) => {
            translate_segments(&segs).map_err(|error| match error {
                TranslateError::Escape => invalid(pattern),
                TranslateError::Rejected(message) => PatternError(message),
            })?
        }
    };
    let compiled = Regex::new(&regex).map_err(|error| PatternError(error.to_string()))?;
    Ok(Some((compiled, include)))
}

enum Normalized {
    Segments(Vec<String>),
    Override(&'static str),
}

/// Whether the segments name one thing (`name` or `name/`) other than `**`.
fn is_bare_name(segs: &[String]) -> bool {
    let name = match segs {
        [only] => only,
        [only, trailing] if trailing.is_empty() => only,
        _ => return false,
    };
    name != "**"
}

fn normalize_segments(is_dir_pattern: bool, mut segs: Vec<String>) -> Result<Normalized, ()> {
    let anchored = segs.first().is_some_and(String::is_empty);
    if anchored {
        let _anchor = segs.remove(0);
    }
    if !anchored && is_bare_name(&segs) {
        segs.insert(0, "**".to_owned());
    }
    if segs.is_empty() {
        return Err(());
    }
    if let Some(last) = segs.last_mut()
        && last.is_empty()
    {
        "**".clone_into(last);
    }
    // Consecutive `**` segments collapse into one.
    segs.dedup_by(|later, earlier| later == "**" && earlier == "**");
    match segs.as_slice() {
        [only] if only == "**" => {
            return Ok(Normalized::Override(if is_dir_pattern { "/" } else { "." }));
        }
        [first, second] if first == "**" && second == "*" => {
            return Ok(Normalized::Override("."));
        }
        [first, second, third] if first == "**" && second == "*" && third == "**" => {
            return Ok(Normalized::Override("/"));
        }
        _ => {}
    }
    Ok(Normalized::Segments(segs))
}

enum TranslateError {
    /// A trailing backslash: `GitIgnorePatternError`.
    Escape,
    /// Python's `re.compile` rejects the bracket expression.
    Rejected(String),
}

/// What closes the regex after the last segment.
fn segment_end(seg: &str) -> String {
    if seg == "*" {
        format!("/?{END}")
    } else {
        format!("(?:/|{END})")
    }
}

fn translate_segments(segs: &[String]) -> Result<String, TranslateError> {
    let mut out = String::new();
    let mut need_slash = false;
    // `segs` is never empty, so this is `len - 1`.
    let last = segs.len().saturating_sub(1);
    for (index, seg) in segs.iter().enumerate() {
        if seg == "**" {
            if index == 0 {
                out.push_str("^(?:.+/)?");
            } else if index < last {
                out.push_str("(?:/.+)?");
                need_slash = true;
            } else {
                out.push('/');
            }
            continue;
        }
        if index == 0 {
            out.push('^');
        }
        if need_slash {
            out.push('/');
        }
        if seg == "*" {
            out.push_str("[^/]+");
        } else {
            out.push_str(&translate_segment_glob(seg)?);
        }
        if index == last {
            out.push_str(&segment_end(seg));
        }
        need_slash = true;
    }
    Ok(out)
}

fn literal(character: char) -> String {
    regex::escape(character.encode_utf8(&mut [0; 4]))
}

/// After a `[`, the length of the bracket expression up to and including its closing
/// `]`; `None` when it never closes.
fn bracket_len(rest: &[char]) -> Option<usize> {
    let mut position = usize::from(matches!(rest.first(), Some('!' | '^')));
    if rest.get(position) == Some(&']') {
        position = position.strict_add(1);
    }
    let close = rest
        .get(position..)?
        .iter()
        .position(|&found| found == ']')?;
    Some(position.strict_add(close).strict_add(1))
}

/// `_translate_segment_glob(pattern, 'literal')`.
fn translate_segment_glob(pattern: &str) -> Result<String, TranslateError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut rest: &[char] = &chars;
    let mut escape = false;
    let mut regex = String::new();
    while let Some((&character, after)) = rest.split_first() {
        rest = after;
        if escape {
            escape = false;
            regex.push_str(&literal(character));
        } else if character == '\\' {
            escape = true;
        } else if character == '*' {
            regex.push_str("[^/]*");
        } else if character == '?' {
            regex.push_str("[^/]");
        } else if character == '[' {
            if let Some((expression, after_bracket)) =
                bracket_len(rest).and_then(|len| rest.split_at_checked(len))
            {
                // Python builds "[" + ("^" if negated) + pattern[i:j] with every
                // backslash doubled, then hands it to `re`. Parse that the way
                // sre_parse would.
                regex.push_str(&negated_bracket(expression)?);
                rest = after_bracket;
            } else {
                regex.push_str(r"\[");
            }
        } else {
            regex.push_str(&literal(character));
        }
    }
    if escape {
        return Err(TranslateError::Escape);
    }
    Ok(regex)
}

/// `bracket` of an expression that may open with a negating "!" or "^".
fn negated_bracket(expression: &[char]) -> Result<String, TranslateError> {
    if let Some((&('!' | '^'), body)) = expression.split_first() {
        bracket(body, true)
    } else {
        bracket(expression, false)
    }
}

fn unterminated() -> TranslateError {
    TranslateError::Rejected("unterminated character set".into())
}

/// The body of a Python regex character set (after "[" and any "^"), ending with
/// its closing "]", where every backslash is literal (pathspec doubles them).
/// Mirrors `sre_parse`: a "^" after the negating one is literal,
/// a "]" first is literal, "a-]" is "a" and "-", and a reversed range is an error.
fn bracket(body: &[char], negate: bool) -> Result<String, TranslateError> {
    let mut items: Vec<(char, char)> = Vec::new();
    let mut rest = body;
    loop {
        let Some((&this, after_this)) = rest.split_first() else {
            return Err(unterminated());
        };
        rest = after_this;
        if this == ']' && !items.is_empty() {
            break;
        }
        let Some((&'-', after_dash)) = rest.split_first() else {
            items.push((this, this));
            continue;
        };
        let Some((&that, after_that)) = after_dash.split_first() else {
            return Err(unterminated());
        };
        rest = after_that;
        if that == ']' {
            items.push((this, this));
            items.push(('-', '-'));
            break;
        }
        if that < this {
            return Err(TranslateError::Rejected(format!(
                "bad character range {this}-{that}"
            )));
        }
        items.push((this, that));
    }
    let mut out = String::from("[");
    if negate {
        out.push('^');
    }
    for (low, high) in items {
        if low == high {
            write!(out, "\\x{{{:X}}}", u32::from(low)).unwrap_or_default();
        } else {
            write!(
                out,
                "\\x{{{:X}}}-\\x{{{:X}}}",
                u32::from(low),
                u32::from(high)
            )
            .unwrap_or_default();
        }
    }
    out.push(']');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(lines: &[&str]) -> PathSpec {
        PathSpec::from_lines(&lines.iter().map(ToString::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn basic_patterns() {
        assert!(spec(&["*.py"]).match_file("a/b.py"));
        assert!(spec(&["test_infra/**"]).match_file("test_infra/a.py"));
        assert!(!spec(&["test_infra/**"]).match_file("domain/a.py"));
        assert!(!spec(&["**/*.py", "!src/**"]).match_file("src/a.py"));
        assert!(spec(&["**/*.py", "!src/**"]).match_file("legacy/a.py"));
        assert!(spec(&["value"]).match_file("value"));
        assert!(!spec(&["!value"]).match_file("value"));
    }

    #[test]
    fn invalid_patterns_are_errors() {
        let lines = vec!["!".to_owned()];
        assert_eq!(
            PathSpec::try_from_lines(&lines).unwrap_err().0,
            "Invalid git pattern: '!'"
        );
        let trailing_backslash = vec!["a\\".to_owned()];
        assert_eq!(
            PathSpec::try_from_lines(&trailing_backslash).unwrap_err().0,
            "Invalid git pattern: 'a\\\\'"
        );
    }
}
