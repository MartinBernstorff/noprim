//! Fixture tests against `CPython` 3.13, recorded by `tests/parse_fixtures/generate.py`.
//!
//! Acceptance must agree on every case. Line/offset/msg must agree on every case except
//! those listed in `known_gaps.json`, and that list must stay exact, so both a
//! regression and an unrecorded improvement fail the test.

use core::cmp::Reverse;
use core::fmt::Write as _;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{read, read_to_string, write};
use std::path::Path;
use std::time::Instant;

use ruff_python_ast::{Mod, PythonVersion};
use ruff_python_parser::{Mode, ParseOptions, Parsed, parse_unchecked};
use serde_json::{Map, Value};

use super::tokenizer::tokenize;
use super::warnings::{Action, Policy};
use super::{SyntaxFailure, cpython_verdict, decode_source, errors, module, on_parser_stack};

/// A recorded fixture under `tests/parse_fixtures/`, read when the test runs (the
/// syntax corpus is too large to compile in).
fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/parse_fixtures")
        .join(name);
    read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A recorded `SyntaxError` as `[line, column, msg]`, or `None` where `CPython` accepts.
fn expected_of(value: &Value) -> Option<SyntaxFailure> {
    value.as_array().map(|fields| failure_of(fields))
}

fn failure_of(fields: &[Value]) -> SyntaxFailure {
    let number =
        |index: usize, name: &str| u32::try_from(fields[index].as_u64().expect(name)).expect(name);
    SyntaxFailure {
        line: number(0, "line"),
        column: number(1, "column"),
        msg: fields[2].as_str().expect("msg").to_owned(),
    }
}

/// Group `CPython` messages into families for reporting, by stripping the variable parts.
fn family(msg: &str) -> String {
    let mut out = String::new();
    let mut in_quote = false;
    for character in msg.chars() {
        if character == '\'' {
            in_quote = !in_quote;
            if in_quote {
                out.push('_');
            }
            continue;
        }
        match (in_quote, character.is_ascii_digit()) {
            (true, _) => {}
            (false, false) => out.push(character),
            (false, true) => {
                if !out.ends_with('N') {
                    out.push('N');
                }
            }
        }
    }
    out
}

/// `CPython`'s verdict on `source` as this port reaches it: the grammar's own verdict,
/// without `module`'s ruff shortcut, wherever the two differ from the recording.
fn verdict_of(source: &str, expected: Option<&SyntaxFailure>) -> Option<SyntaxFailure> {
    let shortcut = module(source).err();
    let full = cpython_verdict(source);
    if full.as_ref() == expected {
        shortcut
    } else {
        full
    }
}

/// A case where this port's verdict differs from `CPython`'s.
#[derive(Debug)]
struct Mismatch {
    family: String,
    source: String,
    expected: Option<SyntaxFailure>,
    actual: Option<SyntaxFailure>,
}

impl Mismatch {
    /// Whether the port accepts where `CPython` rejects, or the other way round.
    const fn in_acceptance(&self) -> bool {
        self.actual.is_some() != self.expected.is_some()
    }
}

/// Matches and mismatches over the syntax corpus, by category and message family.
#[derive(Default)]
struct Tally {
    mismatches: Vec<Mismatch>,
    by_family: BTreeMap<String, (usize, usize)>,
    by_category: BTreeMap<String, (usize, usize)>,
}

impl Tally {
    /// Every case of the syntax corpus, compared.
    fn over(cases: &[Value]) -> Self {
        let mut tally = Self::default();
        for case in cases {
            let category = case[0].as_str().expect("category");
            let source = case[1].as_str().expect("source");
            let expected = expected_of(&case[2]);
            let actual = verdict_of(source, expected.as_ref());
            tally.record((category, source), expected, actual);
        }
        tally
    }

    fn record(
        &mut self,
        (category, source): (&str, &str),
        expected: Option<SyntaxFailure>,
        actual: Option<SyntaxFailure>,
    ) {
        let family_name = expected
            .as_ref()
            .map_or_else(|| "<accepted>".to_owned(), |failure| family(&failure.msg));
        let exact = actual == expected;
        for (table, key) in [
            (&mut self.by_family, family_name.clone()),
            (&mut self.by_category, category.to_owned()),
        ] {
            let entry = table.entry(key).or_default();
            entry.0 = entry.0.strict_add(1);
            entry.1 = entry.1.strict_add(usize::from(exact));
        }
        if !exact {
            self.mismatches.push(Mismatch {
                family: family_name,
                source: source.to_owned(),
                expected,
                actual,
            });
        }
    }

    /// The sources whose verdict differs in any detail.
    fn detail_mismatches(&self) -> BTreeSet<String> {
        self.mismatches
            .iter()
            .map(|mismatch| mismatch.source.clone())
            .collect()
    }

    fn report(&self, total: usize) -> String {
        let matched = total.strict_sub(self.detail_mismatches().len());
        let mut report = format!("exact match {matched}/{total}\n");
        for (name, table) in [("category", &self.by_category), ("family", &self.by_family)] {
            writeln!(report, "-- by {name}").unwrap_or_default();
            let mut rows: Vec<_> = table.iter().collect();
            rows.sort_by_key(|&(_, &(cases, _))| Reverse(cases));
            for (key, (cases, exact)) in rows {
                writeln!(report, "{exact:>5}/{cases:<5} {key}").unwrap_or_default();
            }
        }
        report
    }
}

#[test]
fn parse_matches_cpython_on_fixtures() {
    // NOPRIM_SYNTAX_FIXTURE swaps in a larger, uncommitted corpus for exploration.
    let external = env::var("NOPRIM_SYNTAX_FIXTURE").ok();
    let cases: Vec<Value> =
        serde_json::from_str(&corpus("NOPRIM_SYNTAX_FIXTURE", "syntax.json")).expect("syntax.json");
    let known: BTreeSet<String> =
        serde_json::from_str(&fixture("known_gaps.json")).expect("known_gaps.json");
    let tally = Tally::over(&cases);
    let report = tally.report(cases.len());
    let detail_mismatches = tally.detail_mismatches();
    if let Ok(path) = env::var("NOPRIM_PARSE_DUMP") {
        let dump = tally
            .mismatches
            .iter()
            .map(|mismatch| {
                let Mismatch {
                    family,
                    source,
                    expected,
                    actual,
                } = mismatch;
                format!(
                    "=== {family}\n{source:?}\n  expected {expected:?}\n  actual   {actual:?}\n"
                )
            })
            .collect::<Vec<_>>()
            .concat();
        write(&path, format!("{report}\n{dump}")).expect("write dump");
        let gaps: Vec<&String> = detail_mismatches.iter().collect();
        write(
            format!("{path}.gaps.json"),
            serde_json::to_string_pretty(&gaps).unwrap(),
        )
        .expect("write gaps");
    }
    let acceptance: Vec<&Mismatch> = tally
        .mismatches
        .iter()
        .filter(|mismatch| mismatch.in_acceptance())
        .collect();
    assert!(
        acceptance.is_empty(),
        "acceptance differs from CPython on {} cases, first: {:?}",
        acceptance.len(),
        acceptance.first()
    );
    if external.is_some() {
        return;
    }
    let regressions: Vec<_> = detail_mismatches.difference(&known).collect();
    let fixed: Vec<_> = known.difference(&detail_mismatches).collect();
    assert!(
        regressions.is_empty() && fixed.is_empty(),
        "{report}\n{} new mismatches (first {:?}), {} known gaps now match (first {:?}); \
         update known_gaps.json",
        regressions.len(),
        regressions.first(),
        fixed.len(),
        fixed.first()
    );
}

/// The options `module` parses with.
fn module_options() -> ParseOptions {
    ParseOptions::from(Mode::Module).with_target_version(PythonVersion::PY313)
}

/// The entries `tree_oracle.py` wrote to `NOPRIM_TREE_ORACLE`.
fn tree_oracle() -> Vec<Value> {
    let path = env::var("NOPRIM_TREE_ORACLE").expect("NOPRIM_TREE_ORACLE");
    serde_json::from_str(&read_to_string(path).expect("oracle file")).expect("json")
}

/// Replays `tree_oracle.py`'s output, e.g. over `.venv/lib/python3.13/site-packages`:
/// `NOPRIM_TREE_ORACLE=/tmp/tree.json cargo test --release -p noprim --lib parse -- --ignored`.
/// Also checks that ruff builds a tree without errors wherever `CPython` accepts.
#[test]
#[ignore = "needs NOPRIM_TREE_ORACLE from tests/parse_fixtures/tree_oracle.py"]
fn parse_matches_cpython_on_tree() {
    let entries = tree_oracle();
    let (mut accepted, mut rejected, mut detail, mut ruff_disagrees) =
        (0_usize, 0_usize, 0_usize, 0_usize);
    let mut failures = Vec::new();
    let started = Instant::now();
    for entry in &entries {
        let file = entry[0].as_str().expect("path");
        let bytes = read(file).expect("read");
        let recorded = &entry[1];
        let source = match (decode_source(&bytes), recorded.get("decode")) {
            (Err(reason), Some(want)) => {
                assert_eq!(reason, want.as_str().unwrap(), "{file}");
                continue;
            }
            (Ok(source), None) => source,
            (got, want) => panic!("{file}: decode {got:?} vs {want:?}"),
        };
        let expected = expected_of(recorded);
        let actual = verdict_of(&source, expected.as_ref());
        if expected.is_some() {
            rejected = rejected.strict_add(1);
        } else {
            accepted = accepted.strict_add(1);
            if !parse_unchecked(&source, module_options()).has_no_syntax_errors() {
                ruff_disagrees = ruff_disagrees.strict_add(1);
                failures.push(format!(
                    "{file}: ruff reports errors on a file CPython accepts"
                ));
            }
        }
        if actual.is_some() != expected.is_some() {
            failures.push(format!(
                "{file}: acceptance expected {expected:?} actual {actual:?}"
            ));
        } else if actual != expected {
            detail = detail.strict_add(1);
            failures.push(format!(
                "{file}: detail expected {expected:?} actual {actual:?}"
            ));
        } else {
            // Agrees with CPython on both acceptance and detail.
        }
    }
    eprintln!(
        "{} files ({accepted} accepted, {rejected} rejected) in {:?}; {detail} detail mismatches, \
         {ruff_disagrees} ruff disagreements",
        entries.len(),
        started.elapsed()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn decode_matches_cpython_on_fixtures() {
    let cases: Vec<Value> = serde_json::from_str(&fixture("decode.json")).expect("decode.json");
    for case in &cases {
        let hex = case[0].as_str().expect("hex");
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| {
                let digits = hex.get(i..i.strict_add(2)).expect("hex digits");
                u8::from_str_radix(digits, 16).expect("hex byte")
            })
            .collect();
        let expected = match (case[1].get("ok"), case[1].get("err")) {
            (Some(text), _) => Ok(text.as_str().expect("text").to_owned()),
            (_, Some(reason)) => Err(reason.as_str().expect("reason").to_owned()),
            _ => panic!("malformed decode case"),
        };
        assert_eq!(decode_source(&bytes), expected, "bytes {hex}");
    }
}

#[test]
fn parse_accepts_and_returns_the_tree() {
    let tree = module("def f(x: int) -> None:\n    pass\n").expect("valid");
    assert_eq!(tree.body.len(), 1);
}

#[test]
fn parse_rejects_null_bytes_before_anything_else() {
    let failure = module("x = (\0").unwrap_err();
    assert_eq!(
        failure,
        SyntaxFailure {
            line: 1,
            column: 1,
            msg: "source code string cannot contain null bytes".into()
        }
    );
}

#[test]
#[ignore = "timing only; needs NOPRIM_TREE_ORACLE"]
fn parse_timing_on_tree() {
    let sources: Vec<String> = tree_oracle()
        .iter()
        .filter_map(|entry| decode_source(&read(entry[0].as_str().unwrap()).unwrap()).ok())
        .collect();
    let tokenize_started = Instant::now();
    for source in &sources {
        let _tokens = tokenize(source, Policy::for_filename("<unknown>"));
    }
    eprintln!("tokenize {:?}", tokenize_started.elapsed());
    let grammar_started = Instant::now();
    for source in &sources {
        let _verdict = cpython_verdict(source);
    }
    eprintln!("tokenize+peg {:?}", grammar_started.elapsed());
    let ruff_started = Instant::now();
    for source in &sources {
        let _parsed: Parsed<Mod> = parse_unchecked(source, module_options());
    }
    eprintln!("ruff {:?}", ruff_started.elapsed());
}

/// The warnings recorded for one source, as (line, message).
fn recorded_warnings(recorded: Option<&Value>) -> Vec<(u32, String)> {
    recorded
        .map(|entry| {
            entry[0]
                .as_array()
                .expect("warnings")
                .iter()
                .map(|warning| {
                    (
                        u32::try_from(warning[0].as_u64().unwrap()).unwrap(),
                        warning[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A corpus from `var` when it is set, else the committed fixture `name`.
fn corpus(var: &str, name: &str) -> String {
    env::var(var).map_or_else(
        |_unset| fixture(name),
        |path| read_to_string(path).expect("fixture"),
    )
}

/// `SyntaxWarnings`, in order, for every fixture source, and the verdict when the
/// filters turn them into errors (`-W error`), both recorded from `CPython`.
#[test]
fn warnings_match_cpython_on_fixtures() {
    // NOPRIM_SYNTAX_FIXTURE / NOPRIM_WARNINGS_FIXTURE swap in larger, uncommitted corpora.
    let cases: Vec<Value> =
        serde_json::from_str(&corpus("NOPRIM_SYNTAX_FIXTURE", "syntax.json")).expect("syntax.json");
    let warned: Map<String, Value> =
        serde_json::from_str(&corpus("NOPRIM_WARNINGS_FIXTURE", "warnings.json"))
            .expect("warnings.json");
    let mut mismatches = Vec::new();
    for case in &cases {
        let source = case[1].as_str().expect("source");
        let recorded = warned.get(source);
        let expected = recorded_warnings(recorded);
        let actual: Vec<(u32, String)> = super::syntax_warnings(source)
            .into_iter()
            .map(|warning| (warning.lineno, warning.msg))
            .collect();
        if actual != expected {
            mismatches.push(format!(
                "{source:?}\n  warnings expected {expected:?}\n  actual {actual:?}"
            ));
        }
        let as_error =
            recorded.map_or_else(|| expected_of(&case[2]), |entry| expected_of(&entry[1]));
        if source.contains('\0') {
            continue;
        }
        let policy = Policy::forcing(Action::Error);
        let verdict =
            on_parser_stack(|| errors::diagnose(&tokenize(source, policy.clone()), &policy).0);
        if verdict != as_error {
            mismatches.push(format!(
                "{source:?}\n  -W error expected {as_error:?}\n  actual {verdict:?}"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
