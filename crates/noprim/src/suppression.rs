use core::ops::Range;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use regex::Regex;
use ruff_python_ast::token::TokenKind;
use ruff_python_parser::{Mode, ParseOptions};
use ruff_text_size::Ranged as _;

use crate::model::{
    NamePatterns, Qualname, RuleCode, SuppressedViolation, SuppressionOutcome, SuppressionReason,
    Surface, Violation,
};

const PY_SPACE: &str = r"[\s\x{1C}-\x{1F}]";

fn is_py_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

fn py_strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IgnoredCodes(pub Option<BTreeSet<RuleCode>>);

impl IgnoredCodes {
    #[must_use]
    pub fn covers(&self, code: &RuleCode) -> bool {
        self.0.as_ref().is_none_or(|codes| codes.contains(code))
    }

    #[must_use]
    pub fn merged(&self, other: &Self) -> Self {
        match (&self.0, &other.0) {
            (Some(mine), Some(theirs)) => Self(Some(mine.union(theirs).cloned().collect())),
            _ => Self(None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Line,
    File,
}

impl Scope {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Line => "ignore",
            Self::File => "ignore-file",
        }
    }

    #[expect(
        clippy::expect_used,
        reason = "the pattern is built from constants, and every test that reads a comment compiles it"
    )]
    fn grammar(self) -> &'static Regex {
        static LINE: OnceLock<Regex> = OnceLock::new();
        static FILE: OnceLock<Regex> = OnceLock::new();
        let cell = match self {
            Self::Line => &LINE,
            Self::File => &FILE,
        };
        cell.get_or_init(|| {
            let space = PY_SPACE;
            Regex::new(&format!(
                r"#{space}*noprim:{space}*{scope}{space}*(?:\[(?P<codes>[^\]]*)\])?{space}*\z",
                scope = regex::escape(self.as_str()),
            ))
            .expect("suppression grammar compiles")
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment(pub String);

impl Comment {
    #[must_use]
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
                .map(|code| RuleCode(code.to_owned()))
                .collect(),
        )))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub comments: Vec<(u32, Comment)>,
    pub first_code_line: Option<u32>,
}

#[derive(Debug)]
pub struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    #[must_use]
    pub fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut starts = vec![0_usize];
        for (index, byte) in bytes.iter().enumerate() {
            let next = index.strict_add(1);
            let ends_line = *byte == b'\n' || (*byte == b'\r' && bytes.get(next) != Some(&b'\n'));
            if ends_line {
                starts.push(next);
            }
        }
        Self { starts }
    }

    #[must_use]
    pub fn locate(&self, offset: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|start| *start <= offset);
        let start = self
            .starts
            .get(..line)
            .and_then(<[usize]>::last)
            .copied()
            .unwrap_or_default();
        (
            u32::try_from(line).unwrap_or(u32::MAX),
            u32::try_from(offset.saturating_sub(start)).unwrap_or(u32::MAX),
        )
    }
}

#[must_use]
pub fn tokens_in(source: &str) -> Tokens {
    let parsed = ruff_python_parser::parse_unchecked(source, ParseOptions::from(Mode::Module));
    let lines = Lines::new(source);
    let mut tokens = Tokens::default();
    for token in parsed.tokens() {
        let kind = token.kind();
        let range = token.range();
        if kind == TokenKind::Comment {
            let (line, _) = lines.locate(range.start().to_usize());
            let text = source.get(Range::<usize>::from(range)).unwrap_or_default();
            tokens.comments.push((line, Comment(text.to_owned())));
            continue;
        }
        let is_code = !matches!(
            kind,
            TokenKind::NonLogicalNewline | TokenKind::Newline | TokenKind::EndOfFile
        );
        if is_code && tokens.first_code_line.is_none() {
            tokens.first_code_line = Some(lines.locate(range.start().to_usize()).0);
        }
    }
    tokens
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IgnoredLines(pub BTreeMap<u32, IgnoredCodes>);

impl IgnoredLines {
    #[must_use]
    pub fn parse(tokens: &Tokens) -> Self {
        let mut lines = BTreeMap::new();
        for (line, comment) in &tokens.comments {
            if let Some(codes) = comment.ignored_codes(Scope::Line) {
                let _replaced = lines.insert(*line, codes);
            }
        }
        Self(lines)
    }

    #[must_use]
    pub fn covers(&self, violation: &Violation) -> bool {
        self.0
            .get(&violation.line)
            .is_some_and(|codes| codes.covers(&violation.code))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IgnoredFile(pub Option<IgnoredCodes>);

impl IgnoredFile {
    #[must_use]
    pub fn parse(tokens: &Tokens) -> Self {
        let boundary = tokens.first_code_line;
        Self(
            tokens
                .comments
                .iter()
                .filter(|(line, _)| boundary.is_none_or(|first| *line < first))
                .filter_map(|(_, comment)| comment.ignored_codes(Scope::File))
                .reduce(|left, right| left.merged(&right)),
        )
    }

    #[must_use]
    pub fn covers(&self, violation: &Violation) -> bool {
        self.0
            .as_ref()
            .is_some_and(|codes| codes.covers(&violation.code))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnedQualnames(pub BTreeSet<Qualname>);

impl OwnedQualnames {
    #[must_use]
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

#[must_use]
pub fn patterns_match(patterns: &NamePatterns, name: &Qualname) -> bool {
    !patterns.is_empty() && patterns.matches(name)
}

impl Suppressions {
    fn named_as_ignored(&self, violation: &Violation) -> bool {
        let patterns = match violation.surface {
            Surface::Parameter => &self.parameter_names,
            Surface::Attribute => &self.attribute_names,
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

    #[must_use]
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

    #[must_use]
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
        outcome
            .suppressed
            .iter()
            .map(|suppressed| suppressed.reason)
            .collect()
    }

    fn patterns(names: &[&str]) -> NamePatterns {
        NamePatterns::new(names.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn reports_a_violation_nothing_suppresses() {
        let outcome = Suppressions::default().apply(vec![parameter("f.x", 1)]);
        assert_eq!(
            outcome
                .reported
                .iter()
                .map(|reported| reported.qualname.0.as_str())
                .collect::<Vec<_>>(),
            ["f.x"]
        );
        assert!(outcome.suppressed.is_empty());
    }

    #[test]
    fn a_comment_suppresses_the_codes_it_names() {
        use SuppressionReason::Comment as ByComment;
        for (comment, code, expected) in [
            ("# noprim: ignore", "NOPRIM001", vec![ByComment]),
            ("# noprim: ignore", "NOPRIM002", vec![ByComment]),
            ("# noprim: ignore[NOPRIM002]", "NOPRIM002", vec![ByComment]),
            ("# noprim: ignore[NOPRIM002]", "NOPRIM001", vec![]),
            (
                "# noprim: ignore[NOPRIM001, NOPRIM002]",
                "NOPRIM002",
                vec![ByComment],
            ),
            ("# noprim: ignore[NOPRIM001,NOPRIM002]", "NOPRIM003", vec![]),
            ("# noprim: ignore[]", "NOPRIM001", vec![]),
            (
                "# type: ignore  # noprim: ignore[NOPRIM001]",
                "NOPRIM001",
                vec![ByComment],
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
        use SuppressionReason::FileComment as ByFile;
        for (source, code, expected) in [
            ("# noprim: ignore-file\n", "NOPRIM001", vec![ByFile]),
            (
                "#!/usr/bin/env python\n# noprim: ignore-file\n",
                "NOPRIM001",
                vec![ByFile],
            ),
            (
                "# noprim: ignore-file[NOPRIM002, NOPRIM003]\n",
                "NOPRIM002",
                vec![ByFile],
            ),
            (
                "# noprim: ignore-file[NOPRIM002, NOPRIM003]\n",
                "NOPRIM001",
                vec![],
            ),
            (
                "# noprim: ignore-file[NOPRIM002]\n# noprim: ignore-file[NOPRIM003]\n",
                "NOPRIM003",
                vec![ByFile],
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
                .map(|reported| reported.qualname.0.as_str())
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
            (by_attribute(), Surface::Attribute, ignored),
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
            ("is_*", "is_ready", ignored),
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
            pytest_owned: OwnedQualnames(BTreeSet::from([Qualname("test_walks.tmp_path".into())])),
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
                .map(|reported| reported.qualname.0.as_str())
                .collect::<Vec<_>>(),
            ["test_walks"]
        );
        assert_eq!(reasons(&outcome), [SuppressionReason::Pytest]);
    }

    fn codes(comment: &str, scope: Scope) -> Option<IgnoredCodes> {
        Comment(comment.to_owned()).ignored_codes(scope)
    }

    fn only(names: &[&str]) -> IgnoredCodes {
        IgnoredCodes(Some(
            names
                .iter()
                .map(|name| RuleCode((*name).to_owned()))
                .collect(),
        ))
    }

    #[test]
    fn grammar_follows_python_re() {
        let all = Some(IgnoredCodes(None));
        for (comment, scope, expected) in [
            ("#noprim:ignore", Scope::Line, all.clone()),
            ("#\u{1c}noprim:\u{1f}ignore\u{1d}", Scope::Line, all.clone()),
            (
                "# noprim: ignore[ A ,,\u{1e}B\u{1e}]",
                Scope::Line,
                Some(only(&["A", "B"])),
            ),
            ("# noprim: ignore[A]]", Scope::Line, None),
            ("# noprim: ignore[A[B]", Scope::Line, Some(only(&["A[B"]))),
            ("# noprim: ignore-file", Scope::Line, None),
            ("# noprim: ignore", Scope::File, None),
            ("# noprim: ignore-file[X]", Scope::File, Some(only(&["X"]))),
            ("# NOPRIM: ignore", Scope::Line, None),
            (
                "# noprim: ignore[A] # noprim: ignore",
                Scope::Line,
                all.clone(),
            ),
            ("# noprim: ignore\u{a0}", Scope::Line, all.clone()),
            ("# noprim: ignore\u{200b}", Scope::Line, None),
            ("# noprim: ignore  [A]", Scope::Line, Some(only(&["A"]))),
            ("# noprim: ignore[]", Scope::Line, Some(only(&[]))),
            ("# noprim: ignore[,]", Scope::Line, Some(only(&[]))),
            ("## noprim: ignore", Scope::Line, all),
        ] {
            assert_eq!(codes(comment, scope), expected, "{comment:?} {scope:?}");
        }
    }

    type Summary = (Vec<(u32, String)>, Option<u32>);

    fn summary(source: &str) -> Summary {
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

    #[test]
    fn tokens_follow_python_tokenize() {
        let comment = |line: u32, text: &str| (line, text.to_owned());
        for (source, expected) in [
            (
                "# a\n# b\n",
                (vec![comment(1, "# a"), comment(2, "# b")], None),
            ),
            ("# a", (vec![comment(1, "# a")], None)),
            ("", (vec![], None)),
            ("\n\n# a\nx = 1\n", (vec![comment(3, "# a")], Some(4))),
            ("x = '# no'\n", (vec![], Some(1))),
            (
                "x = '''\n# no\n'''  # yes\n",
                (vec![comment(3, "# yes")], Some(1)),
            ),
            ("x = f'{y!r:#>3}'\n", (vec![], Some(1))),
            (
                "x = f'''{\ny  # inside\n}'''\n",
                (vec![comment(2, "# inside")], Some(1)),
            ),
            (
                "x = (\n  # mid\n  1)\n",
                (vec![comment(2, "# mid")], Some(1)),
            ),
            ("x = 1 \\\n  + 2  # c\n", (vec![comment(2, "# c")], Some(1))),
            ("\x0c# a\nx = 1\n", (vec![comment(1, "# a")], Some(2))),
            (
                "# a\r\nx = 1  # b\r\n",
                (vec![comment(1, "# a"), comment(2, "# b")], Some(2)),
            ),
            (
                "if x:\n    # a\n    y = 1\n# b\n",
                (vec![comment(2, "# a"), comment(4, "# b")], Some(1)),
            ),
            (
                "    # indented\nx = 1\n",
                (vec![comment(1, "# indented")], Some(2)),
            ),
        ] {
            assert_eq!(summary(source), expected, "{source:?}");
        }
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
