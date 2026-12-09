//! OWNER: agent B. Port of `noprim_core.suppression`.
//!
//! The value types (`SuppressionReason`, `SuppressedViolation`, `SuppressionOutcome`)
//! live in `model.rs`; this module reads the comments and decides the reasons.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use ruff_python_ast::token::TokenKind;
use ruff_python_parser::{Mode, ParseOptions};
use ruff_text_size::Ranged;

use crate::model::{
    NamePatterns, Qualname, RuleCode, SuppressedViolation, SuppressionOutcome, SuppressionReason,
    Surface, Violation,
};

/// Python's `\s` (and `str.isspace`) for `str` patterns: Unicode `White_Space` plus the
/// four information separators U+001C..U+001F, which Rust's `\s` leaves out.
const PY_SPACE: &str = r"[\s\x{1C}-\x{1F}]";

fn is_py_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// `str.strip()` with no arguments.
fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `None` is a comment that wrote no brackets at all, which speaks for every rule.
/// Brackets narrow the suppression, so empty brackets narrow it to nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IgnoredCodes(pub Option<BTreeSet<RuleCode>>);

impl IgnoredCodes {
    pub fn covers(&self, code: &RuleCode) -> bool {
        match &self.0 {
            None => true,
            Some(codes) => codes.contains(code),
        }
    }

    pub fn merged(&self, other: &IgnoredCodes) -> IgnoredCodes {
        match (&self.0, &other.0) {
            (Some(mine), Some(theirs)) => IgnoredCodes(Some(mine.union(theirs).cloned().collect())),
            _ => IgnoredCodes(None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Line,
    File,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Line => "ignore",
            Scope::File => "ignore-file",
        }
    }

    /// `#\s*noprim:\s*{re.escape(scope)}\s*(?:\[(?P<codes>[^]]*)])?\s*$`, searched.
    fn grammar(self) -> &'static Regex {
        static LINE: OnceLock<Regex> = OnceLock::new();
        static FILE: OnceLock<Regex> = OnceLock::new();
        let cell = match self {
            Scope::Line => &LINE,
            Scope::File => &FILE,
        };
        cell.get_or_init(|| {
            let s = PY_SPACE;
            // `$` in Python also matches before a final "\n", but the `\s*` before it
            // already consumes one, so plain end-of-text is equivalent.
            Regex::new(&format!(
                r"#{s}*noprim:{s}*{scope}{s}*(?:\[(?P<codes>[^\]]*)\])?{s}*\z",
                scope = regex::escape(self.as_str()),
            ))
            .expect("suppression grammar compiles")
        })
    }
}

/// The text of a COMMENT token, `#` included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment(pub String);

impl Comment {
    // Anchored to end-of-line so a suppression cannot hide behind trailing prose.
    // Searched, not matched, so it can stack after another tool's suppression.
    pub fn ignored_codes(&self, scope: Scope) -> Option<IgnoredCodes> {
        let found = scope.grammar().captures(&self.0)?;
        let Some(spelled) = found.name("codes") else {
            return Some(IgnoredCodes(None));
        };
        Some(IgnoredCodes(Some(
            spelled
                .as_str()
                .split(',')
                .map(py_strip)
                .filter(|code| !code.is_empty())
                .map(|code| RuleCode(code.to_string()))
                .collect(),
        )))
    }
}

/// What the two parsers read from `tokenize.generate_tokens`: every COMMENT token, with
/// the line it starts on, and the line of the first token that is not a COMMENT, NL,
/// NEWLINE or ENDMARKER.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub comments: Vec<(u32, Comment)>,
    pub first_code_line: Option<u32>,
}

/// 1-based line of a byte offset, where "\n", "\r\n" and a lone "\r" each end a line,
/// as CPython's tokenizer (which translates newlines) counts them.
pub(crate) struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    pub(crate) fn new(source: &str) -> Lines {
        let bytes = source.as_bytes();
        let mut starts = vec![0];
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'\n' => starts.push(index + 1),
                b'\r' => {
                    if bytes.get(index + 1) == Some(&b'\n') {
                        index += 1;
                    }
                    starts.push(index + 1);
                }
                _ => {}
            }
            index += 1;
        }
        Lines { starts }
    }

    /// (1-based line, 0-based byte column).
    pub(crate) fn locate(&self, offset: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= offset);
        let start = self.starts[line - 1];
        (line as u32, (offset - start) as u32)
    }
}

/// Port of `tokens_in`: the caller tokenizes once and hands the stream to both parsers.
///
/// Uses ruff's lexer, which agrees with CPython's tokenizer on what is a comment (not
/// inside a string, but inside an f-string replacement field) for any source
/// `ast.parse` accepts, which is the only source `check_source` tokenizes. INDENT and
/// DEDENT count as code in Python, but neither can precede the first real token of
/// valid source.
pub fn tokens_in(source: &str) -> Tokens {
    let parsed = ruff_python_parser::parse_unchecked(source, ParseOptions::from(Mode::Module));
    let lines = Lines::new(source);
    let mut tokens = Tokens::default();
    for token in parsed.tokens().iter() {
        let kind = token.kind();
        let range = token.range();
        match kind {
            TokenKind::Comment => {
                let (line, _) = lines.locate(range.start().to_usize());
                tokens
                    .comments
                    .push((line, Comment(source[range].to_string())));
            }
            TokenKind::NonLogicalNewline | TokenKind::Newline | TokenKind::EndOfFile => {}
            _ => {
                if tokens.first_code_line.is_none() {
                    tokens.first_code_line = Some(lines.locate(range.start().to_usize()).0);
                }
            }
        }
    }
    tokens
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IgnoredLines(pub HashMap<u32, IgnoredCodes>);

impl IgnoredLines {
    pub fn parse(tokens: &Tokens) -> IgnoredLines {
        let mut lines = HashMap::new();
        for (line, comment) in &tokens.comments {
            if let Some(codes) = comment.ignored_codes(Scope::Line) {
                lines.insert(*line, codes);
            }
        }
        IgnoredLines(lines)
    }

    pub fn covers(&self, violation: &Violation) -> bool {
        self.0
            .get(&violation.line)
            .is_some_and(|codes| codes.covers(&violation.code))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IgnoredFile(pub Option<IgnoredCodes>);

impl IgnoredFile {
    pub fn parse(tokens: &Tokens) -> IgnoredFile {
        // Only the leading block speaks for the module: past the first statement a
        // comment sits beside code, and belongs to that line.
        let boundary = tokens.first_code_line;
        tokens
            .comments
            .iter()
            .filter(|(line, _)| boundary.is_none_or(|boundary| *line < boundary))
            .filter_map(|(_, comment)| comment.ignored_codes(Scope::File))
            .reduce(|left, right| left.merged(&right))
            .map_or(IgnoredFile(None), |codes| IgnoredFile(Some(codes)))
    }

    pub fn covers(&self, violation: &Violation) -> bool {
        self.0
            .as_ref()
            .is_some_and(|codes| codes.covers(&violation.code))
    }
}

/// The walk is the only place that can see who chose an annotation, so it hands over
/// the qualnames rather than the tree these readings would each have to walk again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedQualnames(pub HashSet<Qualname>);

impl OwnedQualnames {
    pub fn covers(&self, violation: &Violation) -> bool {
        self.0.contains(&violation.qualname)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Suppressions {
    pub file: IgnoredFile,
    pub lines: IgnoredLines,
    pub parameter_names: NamePatterns,
    pub attribute_names: NamePatterns,
    pub inner_class_owned: OwnedQualnames,
    pub pytest_owned: OwnedQualnames,
    pub typer_owned: OwnedQualnames,
}

/// `NamePatterns.matches`, skipping the compile when there is nothing to match: an empty
/// `PathSpec` matches nothing.
pub(crate) fn patterns_match(patterns: &NamePatterns, name: &Qualname) -> bool {
    !patterns.patterns.is_empty() && patterns.matches(name)
}

impl Suppressions {
    fn named_as_ignored(&self, violation: &Violation) -> bool {
        let patterns = match violation.surface {
            Surface::Parameter => &self.parameter_names,
            Surface::Attribute => &self.attribute_names,
            // A return type carries the function's name, not a symbol name of its own.
            Surface::Return => return false,
        };
        patterns_match(patterns, &violation.qualname.leaf())
    }

    fn owner_reason(&self, violation: &Violation) -> Option<SuppressionReason> {
        if self.inner_class_owned.covers(violation) {
            return Some(SuppressionReason::InnerClass);
        }
        if self.pytest_owned.covers(violation) {
            return Some(SuppressionReason::Pytest);
        }
        if self.typer_owned.covers(violation) {
            return Some(SuppressionReason::Typer);
        }
        None
    }

    pub fn reason_for(&self, violation: &Violation) -> Option<SuppressionReason> {
        if self.file.covers(violation) {
            return Some(SuppressionReason::FileComment);
        }
        if self.lines.covers(violation) {
            return Some(SuppressionReason::Comment);
        }
        if self.named_as_ignored(violation) {
            return Some(SuppressionReason::IgnoredName);
        }
        self.owner_reason(violation)
    }

    pub fn apply(&self, violations: Vec<Violation>) -> SuppressionOutcome {
        let mut outcome = SuppressionOutcome::default();
        for violation in violations {
            match self.reason_for(&violation) {
                None => outcome.reported.push(violation),
                Some(reason) => outcome
                    .suppressed
                    .push(SuppressedViolation { violation, reason }),
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AnnotationText, Filename, Owner};

    fn violation(qualname: &str, line: u32, code: &str, surface: Surface) -> Violation {
        Violation {
            filename: Filename("a.py".into()),
            code: RuleCode(code.into()),
            line,
            column: 1,
            surface,
            qualname: Qualname(qualname.into()),
            annotation: AnnotationText("str".into()),
            owner: Owner::Author,
        }
    }

    fn parameter(qualname: &str, line: u32) -> Violation {
        violation(qualname, line, "NOPRIM001", Surface::Parameter)
    }

    fn reasons(outcome: &SuppressionOutcome) -> Vec<SuppressionReason> {
        outcome.suppressed.iter().map(|s| s.reason).collect()
    }

    fn patterns(names: &[&str]) -> NamePatterns {
        NamePatterns::new(names.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn reports_a_violation_nothing_suppresses() {
        let outcome = Suppressions::default().apply(vec![parameter("f.x", 1)]);
        assert_eq!(
            outcome
                .reported
                .iter()
                .map(|v| v.qualname.0.as_str())
                .collect::<Vec<_>>(),
            ["f.x"]
        );
        assert!(outcome.suppressed.is_empty());
    }

    #[test]
    fn a_comment_suppresses_the_codes_it_names() {
        use SuppressionReason::Comment as C;
        for (comment, code, expected) in [
            ("# noprim: ignore", "NOPRIM001", vec![C]),
            ("# noprim: ignore", "NOPRIM002", vec![C]),
            ("# noprim: ignore[NOPRIM002]", "NOPRIM002", vec![C]),
            ("# noprim: ignore[NOPRIM002]", "NOPRIM001", vec![]),
            (
                "# noprim: ignore[NOPRIM001, NOPRIM002]",
                "NOPRIM002",
                vec![C],
            ),
            ("# noprim: ignore[NOPRIM001,NOPRIM002]", "NOPRIM003", vec![]),
            ("# noprim: ignore[]", "NOPRIM001", vec![]),
            (
                "# type: ignore  # noprim: ignore[NOPRIM001]",
                "NOPRIM001",
                vec![C],
            ),
            ("# noprim: ignore[NOPRIM001]  # legacy", "NOPRIM001", vec![]),
            ("# noqa", "NOPRIM001", vec![]),
        ] {
            let suppressions = Suppressions {
                lines: IgnoredLines::parse(&tokens_in(&format!("x = 1  {comment}\n"))),
                ..Suppressions::default()
            };
            let outcome = suppressions.apply(vec![violation("f.x", 1, code, Surface::Parameter)]);
            assert_eq!(reasons(&outcome), expected, "{comment} {code}");
        }
    }

    #[test]
    fn a_leading_comment_suppresses_the_whole_file() {
        use SuppressionReason::FileComment as F;
        for (source, code, expected) in [
            ("# noprim: ignore-file\n", "NOPRIM001", vec![F]),
            (
                "#!/usr/bin/env python\n# noprim: ignore-file\n",
                "NOPRIM001",
                vec![F],
            ),
            (
                "# noprim: ignore-file[NOPRIM002, NOPRIM003]\n",
                "NOPRIM002",
                vec![F],
            ),
            (
                "# noprim: ignore-file[NOPRIM002, NOPRIM003]\n",
                "NOPRIM001",
                vec![],
            ),
            (
                "# noprim: ignore-file[NOPRIM002]\n# noprim: ignore-file[NOPRIM003]\n",
                "NOPRIM003",
                vec![F],
            ),
            (
                "# noprim: ignore-file[NOPRIM002]\n# noprim: ignore-file[NOPRIM003]\n",
                "NOPRIM001",
                vec![],
            ),
            ("# noprim: ignore-file[]\n", "NOPRIM001", vec![]),
            ("# noprim: ignore\n", "NOPRIM001", vec![]),
            ("x = 1\n# noprim: ignore-file\n", "NOPRIM001", vec![]),
            (
                "\"\"\"Docstring.\"\"\"\n# noprim: ignore-file\n",
                "NOPRIM001",
                vec![],
            ),
            ("# noprim: ignore-file  # legacy\n", "NOPRIM001", vec![]),
        ] {
            let suppressions = Suppressions {
                file: IgnoredFile::parse(&tokens_in(source)),
                ..Suppressions::default()
            };
            let outcome = suppressions.apply(vec![violation("f.x", 9, code, Surface::Parameter)]);
            assert_eq!(reasons(&outcome), expected, "{source:?} {code}");
        }
    }

    #[test]
    fn a_comment_suppresses_only_its_own_line() {
        let suppressions = Suppressions {
            lines: IgnoredLines::parse(&tokens_in("x = 1  # noprim: ignore\ny = 2\n")),
            ..Suppressions::default()
        };
        let outcome = suppressions.apply(vec![parameter("f.x", 1), parameter("f.y", 2)]);
        assert_eq!(
            outcome
                .reported
                .iter()
                .map(|v| v.qualname.0.as_str())
                .collect::<Vec<_>>(),
            ["f.y"]
        );
        assert_eq!(reasons(&outcome), [SuppressionReason::Comment]);
    }

    #[test]
    fn a_name_is_ignored_on_the_surface_it_names() {
        let by_parameter = || Suppressions {
            parameter_names: patterns(&["kwargs"]),
            ..Suppressions::default()
        };
        let by_attribute = || Suppressions {
            attribute_names: patterns(&["kwargs"]),
            ..Suppressions::default()
        };
        let ignored = vec![SuppressionReason::IgnoredName];
        for (suppressions, surface, expected) in [
            (by_parameter(), Surface::Parameter, ignored.clone()),
            (by_parameter(), Surface::Return, vec![]),
            (by_parameter(), Surface::Attribute, vec![]),
            (by_attribute(), Surface::Attribute, ignored.clone()),
            (by_attribute(), Surface::Parameter, vec![]),
        ] {
            let outcome = suppressions.apply(vec![violation("f.kwargs", 1, "NOPRIM001", surface)]);
            assert_eq!(reasons(&outcome), expected, "{surface}");
        }
    }

    #[test]
    fn an_ignored_name_matches_as_a_glob() {
        let ignored = vec![SuppressionReason::IgnoredName];
        for (pattern, name, expected) in [
            ("kwargs", "kwargs", ignored.clone()),
            ("kwargs", "kwargs_2", vec![]),
            ("*_contains", "name_contains", ignored.clone()),
            ("is_*", "is_ready", ignored.clone()),
            ("is_*", "ready", vec![]),
        ] {
            let suppressions = Suppressions {
                parameter_names: patterns(&[pattern]),
                ..Suppressions::default()
            };
            let outcome = suppressions.apply(vec![parameter(&format!("f.{name}"), 1)]);
            assert_eq!(reasons(&outcome), expected, "{pattern} {name}");
        }
    }

    #[test]
    fn pytest_owns_the_parameters_it_names() {
        let suppressions = Suppressions {
            pytest_owned: OwnedQualnames(HashSet::from([Qualname("test_walks.tmp_path".into())])),
            ..Suppressions::default()
        };
        let outcome = suppressions.apply(vec![
            parameter("test_walks.tmp_path", 1),
            violation("test_walks", 1, "NOPRIM002", Surface::Return),
        ]);
        assert_eq!(
            outcome
                .reported
                .iter()
                .map(|v| v.qualname.0.as_str())
                .collect::<Vec<_>>(),
            ["test_walks"]
        );
        assert_eq!(reasons(&outcome), [SuppressionReason::Pytest]);
    }

    fn codes(comment: &str, scope: Scope) -> Option<Option<Vec<String>>> {
        Comment(comment.to_string())
            .ignored_codes(scope)
            .map(|codes| codes.0.map(|set| set.into_iter().map(|c| c.0).collect()))
    }

    /// Cases checked against Python's `re` by `tests/oracle/dump_checker.py --grammar`.
    #[test]
    fn grammar_follows_python_re() {
        let all = Some(None);
        let only = |codes: &[&str]| {
            Some(Some(
                codes.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
            ))
        };
        assert_eq!(codes("#noprim:ignore", Scope::Line), all);
        assert_eq!(codes("#\u{1c}noprim:\u{1f}ignore\u{1d}", Scope::Line), all);
        assert_eq!(
            codes("# noprim: ignore[ A ,,\u{1e}B\u{1e}]", Scope::Line),
            only(&["A", "B"])
        );
        assert_eq!(codes("# noprim: ignore[A]]", Scope::Line), None);
        assert_eq!(codes("# noprim: ignore[A[B]", Scope::Line), only(&["A[B"]));
        assert_eq!(codes("# noprim: ignore-file", Scope::Line), None);
        assert_eq!(codes("# noprim: ignore", Scope::File), None);
        assert_eq!(codes("# noprim: ignore-file[X]", Scope::File), only(&["X"]));
        assert_eq!(codes("# NOPRIM: ignore", Scope::Line), None);
        assert_eq!(
            codes("# noprim: ignore[A] # noprim: ignore", Scope::Line),
            all
        );
        assert_eq!(codes("# noprim: ignore\u{a0}", Scope::Line), all);
        assert_eq!(codes("# noprim: ignore\u{200b}", Scope::Line), None);
        assert_eq!(codes("# noprim: ignore  [A]", Scope::Line), only(&["A"]));
        assert_eq!(codes("# noprim: ignore[]", Scope::Line), only(&[]));
        assert_eq!(codes("# noprim: ignore[,]", Scope::Line), only(&[]));
        assert_eq!(codes("## noprim: ignore", Scope::Line), all);
    }

    fn summary(source: &str) -> (Vec<(u32, String)>, Option<u32>) {
        let tokens = tokens_in(source);
        (
            tokens
                .comments
                .into_iter()
                .map(|(line, comment)| (line, comment.0))
                .collect(),
            tokens.first_code_line,
        )
    }

    /// Cases checked against `tokenize.generate_tokens` (see `tests/oracle`).
    #[test]
    fn tokens_follow_python_tokenize() {
        let c = |line: u32, text: &str| (line, text.to_string());
        assert_eq!(
            summary("# a\n# b\n"),
            (vec![c(1, "# a"), c(2, "# b")], None)
        );
        assert_eq!(summary("# a"), (vec![c(1, "# a")], None));
        assert_eq!(summary(""), (vec![], None));
        assert_eq!(summary("\n\n# a\nx = 1\n"), (vec![c(3, "# a")], Some(4)));
        assert_eq!(summary("x = '# no'\n"), (vec![], Some(1)));
        assert_eq!(
            summary("x = '''\n# no\n'''  # yes\n"),
            (vec![c(3, "# yes")], Some(1))
        );
        assert_eq!(summary("x = f'{y!r:#>3}'\n"), (vec![], Some(1)));
        assert_eq!(
            summary("x = f'''{\ny  # inside\n}'''\n"),
            (vec![c(2, "# inside")], Some(1))
        );
        assert_eq!(
            summary("x = (\n  # mid\n  1)\n"),
            (vec![c(2, "# mid")], Some(1))
        );
        assert_eq!(
            summary("x = 1 \\\n  + 2  # c\n"),
            (vec![c(2, "# c")], Some(1))
        );
        assert_eq!(summary("\x0c# a\nx = 1\n"), (vec![c(1, "# a")], Some(2)));
        assert_eq!(
            summary("# a\r\nx = 1  # b\r\n"),
            (vec![c(1, "# a"), c(2, "# b")], Some(2))
        );
        assert_eq!(
            summary("if x:\n    # a\n    y = 1\n# b\n"),
            (vec![c(2, "# a"), c(4, "# b")], Some(1))
        );
        assert_eq!(
            summary("    # indented\nx = 1\n"),
            (vec![c(1, "# indented")], Some(2))
        );
    }

    #[test]
    fn lines_count_every_newline_spelling() {
        let lines = Lines::new("a\nbc\r\nd\re");
        assert_eq!(lines.locate(0), (1, 0));
        assert_eq!(lines.locate(3), (2, 1));
        assert_eq!(lines.locate(6), (3, 0));
        assert_eq!(lines.locate(8), (4, 0));
    }
}
