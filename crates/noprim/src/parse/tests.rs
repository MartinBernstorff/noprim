//! Fixture tests against CPython 3.13, recorded by `tests/parse_fixtures/generate.py`.
//!
//! Acceptance must agree on every case. Line/offset/msg must agree on every case except
//! those listed in `known_gaps.json`, and that list must stay exact, so both a
//! regression and an unrecorded improvement fail the test.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{decode_source, parse_module, SyntaxFailure};

const SYNTAX: &str = include_str!("../../tests/parse_fixtures/syntax.json");
const DECODE: &str = include_str!("../../tests/parse_fixtures/decode.json");
const WARNINGS: &str = include_str!("../../tests/parse_fixtures/warnings.json");
const KNOWN_GAPS: &str = include_str!("../../tests/parse_fixtures/known_gaps.json");

fn expected_of(value: &Value) -> Option<SyntaxFailure> {
    let fields = value.as_array()?;
    Some(SyntaxFailure {
        line: fields[0].as_u64().expect("line") as u32,
        column: fields[1].as_u64().expect("column") as u32,
        msg: fields[2].as_str().expect("msg").to_string(),
    })
}

/// Group CPython messages into families for reporting, by stripping the variable parts.
fn family(msg: &str) -> String {
    let mut out = String::new();
    let mut in_quote = false;
    for c in msg.chars() {
        if c == '\'' {
            in_quote = !in_quote;
            if in_quote {
                out.push('_');
            }
        } else if !in_quote {
            if c.is_ascii_digit() {
                if !out.ends_with('N') {
                    out.push('N');
                }
            } else {
                out.push(c);
            }
        }
    }
    out
}

#[test]
fn parse_matches_cpython_on_fixtures() {
    // NOPRIM_SYNTAX_FIXTURE swaps in a larger, uncommitted corpus for exploration.
    let external = std::env::var("NOPRIM_SYNTAX_FIXTURE").ok();
    let text = external
        .as_ref()
        .map(|p| std::fs::read_to_string(p).expect("fixture"));
    let cases: Vec<Value> =
        serde_json::from_str(text.as_deref().unwrap_or(SYNTAX)).expect("syntax.json");
    let known: BTreeSet<String> = serde_json::from_str::<Vec<String>>(KNOWN_GAPS)
        .expect("known_gaps.json")
        .into_iter()
        .collect();
    let mut acceptance_mismatches = Vec::new();
    let mut detail_mismatches = BTreeSet::new();
    let mut dump = String::new();
    let mut by_family: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut by_category: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for case in &cases {
        let category = case[0].as_str().expect("category");
        let source = case[1].as_str().expect("source");
        let expected = expected_of(&case[2]);
        let actual = parse_module(source).err();
        // The grammar's own verdict, without `parse_module`'s ruff shortcut.
        let full = super::cpython_verdict(source);
        let actual = if full == expected { actual } else { full };
        let fam = expected
            .as_ref()
            .map_or("<accepted>".to_string(), |e| family(&e.msg));
        let ok = actual == expected;
        for key in [
            (&mut by_family, fam.clone()),
            (&mut by_category, category.to_string()),
        ] {
            let entry = key.0.entry(key.1).or_default();
            entry.0 += 1;
            entry.1 += usize::from(ok);
        }
        if actual.is_some() != expected.is_some() {
            acceptance_mismatches.push((source.to_string(), expected.clone(), actual.clone()));
        }
        if !ok {
            detail_mismatches.insert(source.to_string());
            dump.push_str(&format!(
                "=== {fam}\n{source:?}\n  expected {expected:?}\n  actual   {actual:?}\n"
            ));
        }
    }
    let total = cases.len();
    let matched = total - detail_mismatches.len();
    let mut report = format!("exact match {matched}/{total}\n");
    for (name, table) in [("category", &by_category), ("family", &by_family)] {
        report.push_str(&format!("-- by {name}\n"));
        let mut rows: Vec<_> = table.iter().collect();
        rows.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        for (key, (n, ok)) in rows {
            report.push_str(&format!("{ok:>5}/{n:<5} {key}\n"));
        }
    }
    if let Ok(path) = std::env::var("NOPRIM_PARSE_DUMP") {
        std::fs::write(&path, format!("{report}\n{dump}")).expect("write dump");
        let gaps: Vec<&String> = detail_mismatches.iter().collect();
        std::fs::write(
            format!("{path}.gaps.json"),
            serde_json::to_string_pretty(&gaps).unwrap(),
        )
        .expect("write gaps");
    }
    assert!(
        acceptance_mismatches.is_empty(),
        "acceptance differs from CPython on {} cases, first: {:?}",
        acceptance_mismatches.len(),
        acceptance_mismatches.first()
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

/// Replays `tree_oracle.py`'s output, e.g. over `.venv/lib/python3.13/site-packages`:
/// `NOPRIM_TREE_ORACLE=/tmp/tree.json cargo test --release -p noprim --lib parse -- --ignored`.
/// Also checks that ruff builds a tree without errors wherever CPython accepts.
#[test]
#[ignore = "needs NOPRIM_TREE_ORACLE from tests/parse_fixtures/tree_oracle.py"]
fn parse_matches_cpython_on_tree() {
    let path = std::env::var("NOPRIM_TREE_ORACLE").expect("NOPRIM_TREE_ORACLE");
    let entries: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).expect("oracle file")).expect("json");
    let options = ruff_python_parser::ParseOptions::from(ruff_python_parser::Mode::Module)
        .with_target_version(ruff_python_ast::PythonVersion::PY313);
    let (mut accepted, mut rejected, mut detail, mut ruff_disagrees) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    let started = std::time::Instant::now();
    for entry in &entries {
        let file = entry[0].as_str().expect("path");
        let bytes = std::fs::read(file).expect("read");
        let expected = &entry[1];
        let source = match (decode_source(&bytes), expected.get("decode")) {
            (Err(reason), Some(want)) => {
                assert_eq!(reason, want.as_str().unwrap(), "{file}");
                continue;
            }
            (Ok(source), None) => source,
            (got, want) => panic!("{file}: decode {got:?} vs {want:?}"),
        };
        let expected = expected_of(expected);
        let actual = parse_module(&source).err();
        let full = super::cpython_verdict(&source);
        let actual = if full == expected { actual } else { full };
        if expected.is_none() {
            accepted += 1;
            if !ruff_python_parser::parse_unchecked(&source, options.clone()).has_no_syntax_errors()
            {
                ruff_disagrees += 1;
                failures.push(format!(
                    "{file}: ruff reports errors on a file CPython accepts"
                ));
            }
        } else {
            rejected += 1;
        }
        if actual.is_some() != expected.is_some() {
            failures.push(format!(
                "{file}: acceptance expected {expected:?} actual {actual:?}"
            ));
        } else if actual != expected {
            detail += 1;
            failures.push(format!(
                "{file}: detail expected {expected:?} actual {actual:?}"
            ));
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
    let cases: Vec<Value> = serde_json::from_str(DECODE).expect("decode.json");
    for case in &cases {
        let hex = case[0].as_str().expect("hex");
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
            .collect();
        let expected = match (case[1].get("ok"), case[1].get("err")) {
            (Some(text), _) => Ok(text.as_str().expect("text").to_string()),
            (_, Some(reason)) => Err(reason.as_str().expect("reason").to_string()),
            _ => panic!("malformed decode case"),
        };
        assert_eq!(decode_source(&bytes), expected, "bytes {hex}");
    }
}

#[test]
fn parse_accepts_and_returns_the_tree() {
    let module = parse_module("def f(x: int) -> None:\n    pass\n").expect("valid");
    assert_eq!(module.body.len(), 1);
}

#[test]
fn parse_rejects_null_bytes_before_anything_else() {
    let failure = parse_module("x = (\0").unwrap_err();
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
    let path = std::env::var("NOPRIM_TREE_ORACLE").expect("NOPRIM_TREE_ORACLE");
    let entries: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).expect("oracle file")).expect("json");
    let sources: Vec<String> = entries
        .iter()
        .filter_map(|e| decode_source(&std::fs::read(e[0].as_str().unwrap()).unwrap()).ok())
        .collect();
    let options = ruff_python_parser::ParseOptions::from(ruff_python_parser::Mode::Module)
        .with_target_version(ruff_python_ast::PythonVersion::PY313);
    let started = std::time::Instant::now();
    for source in &sources {
        let _ =
            super::tokenizer::tokenize(source, super::warnings::Policy::for_filename("<unknown>"));
    }
    eprintln!("tokenize {:?}", started.elapsed());
    let started = std::time::Instant::now();
    for source in &sources {
        let _ = super::cpython_verdict(source);
    }
    eprintln!("tokenize+peg {:?}", started.elapsed());
    let started = std::time::Instant::now();
    for source in &sources {
        let _ = ruff_python_parser::parse_unchecked(source, options.clone());
    }
    eprintln!("ruff {:?}", started.elapsed());
}

/// SyntaxWarnings, in order, for every fixture source, and the verdict when the
/// filters turn them into errors (`-W error`), both recorded from CPython.
#[test]
fn warnings_match_cpython_on_fixtures() {
    use super::warnings::{Action, Policy};
    // NOPRIM_SYNTAX_FIXTURE / NOPRIM_WARNINGS_FIXTURE swap in larger, uncommitted corpora.
    let read = |var: &str| {
        std::env::var(var)
            .ok()
            .map(|p| std::fs::read_to_string(p).expect("fixture"))
    };
    let (syntax, warnings) = (
        read("NOPRIM_SYNTAX_FIXTURE"),
        read("NOPRIM_WARNINGS_FIXTURE"),
    );
    let cases: Vec<Value> =
        serde_json::from_str(syntax.as_deref().unwrap_or(SYNTAX)).expect("syntax.json");
    let warned: serde_json::Map<String, Value> =
        serde_json::from_str(warnings.as_deref().unwrap_or(WARNINGS)).expect("warnings.json");
    let mut mismatches = Vec::new();
    for case in &cases {
        let source = case[1].as_str().expect("source");
        let recorded = warned.get(source);
        let expected: Vec<(u32, String)> = recorded
            .map(|entry| {
                entry[0]
                    .as_array()
                    .expect("warnings")
                    .iter()
                    .map(|w| {
                        (
                            w[0].as_u64().unwrap() as u32,
                            w[1].as_str().unwrap().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let actual: Vec<(u32, String)> = super::syntax_warnings(source)
            .into_iter()
            .map(|w| (w.lineno, w.msg))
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
        let verdict = super::on_parser_stack(|| {
            super::errors::diagnose(&super::tokenizer::tokenize(source, policy.clone()), &policy).0
        });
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
