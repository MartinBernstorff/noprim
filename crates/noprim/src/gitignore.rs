//! OWNER: agent C. Port of `pathspec.PathSpec.from_lines("gitignore", ...)` matching.
//!
//! pathspec 1.1.1 maps "gitignore" to `GitIgnoreBasicPattern` and, with neither re2
//! nor hyperscan installed, matches with the "simple" backend: every pattern compiles
//! to a Python regex that is `search`ed against the path, and the last pattern that
//! matches decides. This module builds the same regexes, but in `regex`-crate syntax:
//! Python's `$` (end, or before a final newline) and its bracket expressions are
//! translated rather than copied, so the two engines agree on every input.
use regex::Regex;

#[derive(Debug, Clone)]
struct CompiledPattern {
    regex: Regex,
    include: bool,
}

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
    /// Panics where Python raises while compiling a pattern (an uncaught exception
    /// there, too). Use [`PathSpec::try_from_lines`] to handle it.
    pub fn from_lines(lines: &[String]) -> PathSpec {
        match PathSpec::try_from_lines(lines) {
            Ok(spec) => spec,
            Err(error) => panic!("{}", error.0),
        }
    }

    pub fn try_from_lines(lines: &[String]) -> Result<PathSpec, PatternError> {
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
        Ok(PathSpec { patterns })
    }

    /// `PathSpec.match_file(path)` with the same pathspec version the Python uses.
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
    if let Some(rest) = path.strip_prefix('/') {
        rest
    } else if let Some(rest) = path.strip_prefix("./") {
        rest
    } else {
        path
    }
}

fn invalid(original: &str) -> PatternError {
    PatternError(format!(
        "Invalid git pattern: {}",
        crate::settings::pyrepr::str_repr(original)
    ))
}

/// Python's `str.rstrip()` with no argument: strips Unicode whitespace.
fn python_rstrip(text: &str) -> &str {
    text.trim_end_matches(is_python_whitespace)
}

pub(crate) fn is_python_whitespace(c: char) -> bool {
    matches!(
        c,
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

/// `GitIgnoreBasicPattern.pattern_to_regex`, compiled. `None` is a null pattern.
fn pattern_to_regex(pattern: &str) -> Result<Option<(Regex, bool)>, PatternError> {
    let original = pattern;
    let mut pattern_str: &str = if pattern.ends_with("\\ ") {
        pattern
    } else {
        python_rstrip(pattern)
    };
    if pattern_str.is_empty() || pattern_str.starts_with('#') {
        return Ok(None);
    }
    let include = if let Some(rest) = pattern_str.strip_prefix('!') {
        pattern_str = rest;
        false
    } else {
        true
    };
    let orig_segs: Vec<String> = pattern_str.split('/').map(String::from).collect();
    let mut is_dir_pattern = orig_segs.last().is_some_and(|seg| seg.is_empty());
    if pattern_str == "/" {
        is_dir_pattern = false;
    }
    let regex = match normalize_segments(is_dir_pattern, orig_segs) {
        Err(()) => return Err(invalid(original)),
        Ok(Normalized::Override(regex)) => regex.to_string(),
        Ok(Normalized::Segments(segs)) => {
            translate_segments(&segs).map_err(|error| match error {
                TranslateError::Escape => invalid(original),
                TranslateError::Re(message) => PatternError(message),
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

fn normalize_segments(is_dir_pattern: bool, mut segs: Vec<String>) -> Result<Normalized, ()> {
    if segs[0].is_empty() {
        segs.remove(0);
    } else if (segs.len() == 1 || (segs.len() == 2 && segs[1].is_empty())) && segs[0] != "**" {
        segs.insert(0, "**".to_string());
    }
    if segs.is_empty() {
        return Err(());
    }
    let last = segs.len() - 1;
    if segs[last].is_empty() {
        segs[last] = "**".to_string();
    }
    let mut i = segs.len() - 1;
    while i > 0 {
        if segs[i - 1] == "**" && segs[i] == "**" {
            segs.remove(i);
        }
        i -= 1;
    }
    let count = segs.len();
    if count == 1 && segs[0] == "**" {
        return Ok(Normalized::Override(if is_dir_pattern { "/" } else { "." }));
    }
    if count == 2 && segs[0] == "**" && segs[1] == "*" {
        return Ok(Normalized::Override("."));
    }
    if count == 3 && segs[0] == "**" && segs[1] == "*" && segs[2] == "**" {
        return Ok(Normalized::Override("/"));
    }
    Ok(Normalized::Segments(segs))
}

enum TranslateError {
    /// A trailing backslash: `GitIgnorePatternError`.
    Escape,
    /// Python's `re.compile` rejects the bracket expression.
    Re(String),
}

fn translate_segments(segs: &[String]) -> Result<String, TranslateError> {
    let mut out = String::new();
    let mut need_slash = false;
    let end = segs.len() - 1;
    for (i, seg) in segs.iter().enumerate() {
        if seg == "**" {
            if i == 0 {
                out.push_str("^(?:.+/)?");
            } else if i < end {
                out.push_str("(?:/.+)?");
                need_slash = true;
            } else {
                out.push('/');
            }
        } else {
            if i == 0 {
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
            if i == end {
                if seg == "*" {
                    out.push_str("/?");
                    out.push_str(END);
                } else {
                    out.push_str("(?:/|");
                    out.push_str(END);
                    out.push(')');
                }
            }
            need_slash = true;
        }
    }
    Ok(out)
}

fn literal(c: char) -> String {
    regex::escape(c.encode_utf8(&mut [0; 4]))
}

/// `_translate_segment_glob(pattern, 'literal')`.
fn translate_segment_glob(pattern: &str) -> Result<String, TranslateError> {
    let chars: Vec<char> = pattern.chars().collect();
    let end = chars.len();
    let mut escape = false;
    let mut regex = String::new();
    let mut i = 0;
    while i < end {
        let c = chars[i];
        i += 1;
        if escape {
            escape = false;
            regex.push_str(&literal(c));
        } else if c == '\\' {
            escape = true;
        } else if c == '*' {
            regex.push_str("[^/]*");
        } else if c == '?' {
            regex.push_str("[^/]");
        } else if c == '[' {
            let mut j = i;
            if j < end && (chars[j] == '!' || chars[j] == '^') {
                j += 1;
            }
            if j < end && chars[j] == ']' {
                j += 1;
            }
            while j < end && chars[j] != ']' {
                j += 1;
            }
            if j < end {
                j += 1;
                // Python builds "[" + ("^" if negated) + pattern[i:j] with every
                // backslash doubled, then hands it to `re`. Parse that the way
                // sre_parse would.
                let mut negate = false;
                if chars[i] == '!' || chars[i] == '^' {
                    negate = true;
                    i += 1;
                }
                regex.push_str(&bracket(&chars[i..j], negate)?);
                i = j;
            } else {
                regex.push_str(r"\[");
            }
        } else {
            regex.push_str(&literal(c));
        }
    }
    if escape {
        return Err(TranslateError::Escape);
    }
    Ok(regex)
}

/// The body of a Python regex character set (after "[" and any "^"), ending with
/// its closing "]", where every backslash is literal (pathspec doubles them).
/// Mirrors sre_parse: a "^" after the negating one is literal,
/// a "]" first is literal, "a-]" is "a" and "-", and a reversed range is an error.
fn bracket(body: &[char], negate: bool) -> Result<String, TranslateError> {
    let mut items: Vec<(char, char)> = Vec::new();
    let mut k = 0;
    let get = |k: usize| body.get(k).copied();
    loop {
        let Some(this) = get(k) else {
            return Err(TranslateError::Re("unterminated character set".into()));
        };
        k += 1;
        if this == ']' && !items.is_empty() {
            break;
        }
        if get(k) == Some('-') {
            k += 1;
            let Some(that) = get(k) else {
                return Err(TranslateError::Re("unterminated character set".into()));
            };
            k += 1;
            if that == ']' {
                items.push((this, this));
                items.push(('-', '-'));
                break;
            }
            if that < this {
                return Err(TranslateError::Re(format!(
                    "bad character range {this}-{that}"
                )));
            }
            items.push((this, that));
        } else {
            items.push((this, this));
        }
    }
    let mut out = String::from("[");
    if negate {
        out.push('^');
    }
    for (lo, hi) in items {
        if lo == hi {
            out.push_str(&format!("\\x{{{:X}}}", lo as u32));
        } else {
            out.push_str(&format!("\\x{{{:X}}}-\\x{{{:X}}}", lo as u32, hi as u32));
        }
    }
    out.push(']');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(lines: &[&str]) -> PathSpec {
        PathSpec::from_lines(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>())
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
        let lines = vec!["!".to_string()];
        assert_eq!(
            PathSpec::try_from_lines(&lines).unwrap_err().0,
            "Invalid git pattern: '!'"
        );
        let lines = vec!["a\\".to_string()];
        assert!(PathSpec::try_from_lines(&lines).is_err());
    }
}
