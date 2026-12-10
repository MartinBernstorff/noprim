//! Port of `noprim_cli/test_render.py`.
use super::*;
use crate::model::{
    AnnotationText, Filename, Owner, Qualname, RuleCode, SourceFile, SuppressedViolation,
    SuppressionReason, Surface,
};
use std::collections::BTreeSet;
use std::path::PathBuf;

fn violation(
    filename: &str,
    code: &str,
    (line, column): (u32, u32),
    surface: Surface,
    (qualname, annotation): (&str, &str),
) -> Violation {
    Violation {
        filename: Filename(filename.into()),
        code: RuleCode(code.into()),
        line,
        column,
        surface,
        qualname: Qualname(qualname.into()),
        annotation: AnnotationText(annotation.into()),
        owner: Owner::Author,
    }
}

fn located_at(filename: &str, line: u32, column: u32) -> Violation {
    violation(
        filename,
        "NOPRIM001",
        (line, column),
        Surface::Parameter,
        ("f.a", "int"),
    )
}

fn error(filename: &str, line: u32) -> FileError {
    FileError {
        filename: Filename(filename.into()),
        line,
        column: 1,
        message: "syntax error: invalid syntax".into(),
    }
}

fn report(
    violations: Vec<Violation>,
    errors: Vec<FileError>,
    checked: usize,
    suppressed: Vec<SuppressedViolation>,
) -> CheckReport {
    CheckReport {
        violations,
        errors,
        checked: (0..checked)
            .map(|n| SourceFile(PathBuf::from(format!("f{n}.py"))))
            .collect(),
        suppressed,
    }
}

fn suppressed(reason: SuppressionReason, count: u32) -> Vec<SuppressedViolation> {
    (0..count)
        .map(|n| SuppressedViolation {
            violation: located_at("a.py", n.strict_add(1), 1),
            reason,
        })
        .collect()
}

fn nothing() -> CheckReport {
    report(vec![], vec![], 1, vec![])
}

fn one_violation() -> CheckReport {
    report(vec![located_at("a.py", 1, 1)], vec![], 1, vec![])
}

fn outcome(report: CheckReport) -> RunOutcome {
    RunOutcome {
        report,
        stale: 0,
        written: None,
    }
}

fn wrote_single(count: usize) -> WrittenBaseline {
    WrittenBaseline {
        path: ".noprim.json".into(),
        layout: Layout::Single,
        written: count,
        files: 1,
        deleted: 0,
    }
}

fn split(count: usize, files: usize, deleted: usize) -> WrittenBaseline {
    WrittenBaseline {
        path: ".noprim".into(),
        layout: Layout::Split,
        written: count,
        files,
        deleted,
    }
}

/// Stands in for `rules::message`, which another module owns.
fn fake_message(flagged: &Violation) -> String {
    format!("<{}>", flagged.qualname.0)
}

fn rendered(outcome: &RunOutcome, options: &Options) -> Rendered {
    with_message(outcome, Duration(0.5), options, &fake_message)
}

fn loud(outcome: &RunOutcome) -> Rendered {
    rendered(outcome, &Options::default())
}

fn as_json(outcome: &RunOutcome, options: &Options) -> Value {
    serde_json::from_str(&rendered(outcome, options).stdout.join("\n")).unwrap()
}

#[test]
fn pretty_duration_rounds_like_python() {
    for (seconds, expected) in [
        (0.0_f64, "0ms"),
        (0.38_f64, "380ms"),
        (0.9999_f64, "1.00s"),
        (1.0_f64, "1.00s"),
        (1.2351_f64, "1.24s"),
        (62.5_f64, "62.50s"),
        // Ties round to even, on the float's exact value, as CPython does.
        (1.125_f64, "1.12s"),
        (1.015_f64, "1.01s"),
        (0.0005_f64, "0ms"),
        (0.0015_f64, "2ms"),
    ] {
        assert_eq!(pretty_duration(Duration(seconds)), expected, "{seconds}");
    }
}

#[test]
fn names_the_rule_and_surface_it_found() {
    for (code, surface, expected) in [
        (
            "NOPRIM001",
            Surface::Parameter,
            r#"a.py:2:7: NOPRIM001 parameter "user_id" is annotated "str""#,
        ),
        (
            "NOPRIM002",
            Surface::Return,
            r#"a.py:2:7: NOPRIM002 return type is annotated "str""#,
        ),
        (
            "NOPRIM003",
            Surface::Attribute,
            r#"a.py:2:7: NOPRIM003 attribute "user_id" is annotated "str""#,
        ),
    ] {
        let flagged = violation("a.py", code, (2, 7), surface, ("greet.user_id", "str"));
        let out = render(
            &outcome(report(vec![flagged], vec![], 1, vec![])),
            Duration(0.5),
            &Options::default(),
        );
        assert_eq!(out.stdout, vec![expected.to_owned()]);
    }
}

#[test]
fn prefixes_the_message_with_location_and_code() {
    let flagged = violation(
        "a.py",
        "NOPRIM001",
        (2, 7),
        Surface::Parameter,
        ("greet.user_id", "str"),
    );
    let out = loud(&outcome(report(vec![flagged], vec![], 1, vec![])));
    assert_eq!(out.stdout, vec!["a.py:2:7: NOPRIM001 <greet.user_id>"]);
}

#[test]
fn sorts_diagnostics_by_path_line_and_column() {
    let made = report(
        vec![
            located_at("b.py", 1, 1),
            located_at("a.py", 2, 1),
            located_at("a.py", 1, 9),
            located_at("a.py", 1, 3),
        ],
        vec![],
        2,
        vec![],
    );
    let out = loud(&outcome(made));
    let located: Vec<Vec<&str>> = out
        .stdout
        .iter()
        .map(|printed| printed.split(':').take(3).collect())
        .collect();
    assert_eq!(
        located,
        vec![
            vec!["a.py", "1", "3"],
            vec!["a.py", "1", "9"],
            vec!["a.py", "2", "1"],
            vec!["b.py", "1", "1"]
        ]
    );
}

#[test]
fn interleaves_file_errors_with_violations() {
    let made = report(
        vec![located_at("c.py", 1, 1)],
        vec![error("b.py", 1)],
        2,
        vec![],
    );
    let out = loud(&outcome(made));
    let files: Vec<&str> = out
        .stdout
        .iter()
        .map(|printed| printed.split(':').next().unwrap())
        .collect();
    assert_eq!(files, vec!["b.py", "c.py"]);
}

#[test]
fn summarises_the_run_on_stderr() {
    let cases = vec![
        (outcome(nothing()), "no violations"),
        (outcome(one_violation()), "found 1 violation"),
        (
            outcome(report(
                vec![located_at("a.py", 1, 1), located_at("a.py", 2, 1)],
                vec![],
                1,
                vec![],
            )),
            "found 2 violations",
        ),
        (
            outcome(report(
                vec![],
                vec![error("a.py", 1)],
                1,
                suppressed(SuppressionReason::Baseline, 3),
            )),
            "no violations, 3 suppressed, 1 error",
        ),
        (
            outcome(report(
                vec![],
                vec![],
                1,
                suppressed(SuppressionReason::Comment, 2),
            )),
            "no violations, 2 suppressed",
        ),
        (
            outcome(report(
                vec![],
                vec![],
                1,
                suppressed(SuppressionReason::Pytest, 2),
            )),
            "no violations",
        ),
    ];
    for (run, expected) in cases {
        assert_eq!(
            loud(&run).stderr,
            vec![format!("Checked 1 file in 500ms - {expected}")]
        );
    }
}

#[test]
fn counts_the_files_it_checked() {
    let out = loud(&outcome(report(vec![], vec![], 3, vec![])));
    assert!(out.stderr[0].starts_with("Checked 3 files in "));
}

#[test]
fn quiet_hides_the_notices_but_not_the_diagnostics() {
    let run = RunOutcome {
        report: one_violation(),
        stale: 1,
        written: None,
    };
    let out = rendered(
        &run,
        &Options {
            quiet: true,
            ..Options::default()
        },
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout.len(), 1);
}

#[test]
fn reports_stale_baseline_entries_before_the_summary() {
    for (count, expected) in [
        (1, "error: 1 baseline entry no longer matches"),
        (2, "error: 2 baseline entries no longer match"),
    ] {
        let out = loud(&RunOutcome {
            report: nothing(),
            stale: count,
            written: None,
        });
        assert_eq!(
            out.stderr[0],
            format!("{expected}; rerun with --write-baseline to prune")
        );
        assert!(out.stderr[1].starts_with("Checked "));
    }
}

#[test]
fn quiet_hides_the_stale_entries_but_still_fails() {
    let run = RunOutcome {
        report: nothing(),
        stale: 1,
        written: None,
    };
    let out = rendered(
        &run,
        &Options {
            quiet: true,
            ..Options::default()
        },
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.exit_code, 1_i32);
}

#[test]
fn a_written_baseline_reports_what_it_recorded() {
    for (written, expected) in [(0, "0 violations"), (1, "1 violation")] {
        let out = loud(&RunOutcome {
            report: one_violation(),
            stale: 0,
            written: Some(wrote_single(written)),
        });
        assert_eq!(
            out.stderr[0],
            format!("Checked 1 file in 500ms - wrote {expected} to .noprim.json")
        );
    }
}

#[test]
fn a_split_baseline_reports_the_files_it_touched() {
    for (deleted, expected) in [
        (0, "wrote 3 violations to 2 files under .noprim"),
        (
            1,
            "wrote 3 violations to 2 files under .noprim, deleted 1 file",
        ),
        (
            2,
            "wrote 3 violations to 2 files under .noprim, deleted 2 files",
        ),
    ] {
        let out = loud(&RunOutcome {
            report: one_violation(),
            stale: 0,
            written: Some(split(3, 2, deleted)),
        });
        assert_eq!(
            out.stderr[0],
            format!("Checked 1 file in 500ms - {expected}")
        );
    }
}

#[test]
fn a_written_baseline_records_violations_instead_of_printing_them() {
    let run = RunOutcome {
        report: report(
            vec![located_at("a.py", 1, 1)],
            vec![error("b.py", 1)],
            2,
            vec![],
        ),
        stale: 0,
        written: Some(wrote_single(1)),
    };
    let out = loud(&run);
    let files: Vec<&str> = out
        .stdout
        .iter()
        .map(|printed| printed.split(':').next().unwrap())
        .collect();
    assert_eq!(files, vec!["b.py"]);
    assert_eq!(out.exit_code, 1_i32);
}

fn mixed() -> CheckReport {
    report(
        vec![
            violation(
                "a.py",
                "NOPRIM001",
                (1, 1),
                Surface::Parameter,
                ("f.name", "str"),
            ),
            violation(
                "a.py",
                "NOPRIM001",
                (1, 1),
                Surface::Parameter,
                ("g.name", "str"),
            ),
            violation(
                "b.py",
                "NOPRIM001",
                (1, 1),
                Surface::Parameter,
                ("h.size", "int"),
            ),
            violation(
                "b.py",
                "NOPRIM002",
                (1, 1),
                Surface::Parameter,
                ("h", "int"),
            ),
        ],
        vec![],
        2,
        vec![],
    )
}

fn stats(axes: Vec<GroupAxis>) -> Options {
    Options {
        statistics: true,
        group_by: GroupAxes(axes),
        ..Options::default()
    }
}

#[test]
fn statistics_counts_by_rule_descending() {
    let out = rendered(&outcome(mixed()), &stats(vec![GroupAxis::Rule]));
    assert_eq!(out.stdout, vec!["3  NOPRIM001", "1  NOPRIM002"]);
}

#[test]
fn statistics_splits_on_every_requested_axis() {
    let out = rendered(
        &outcome(mixed()),
        &stats(vec![GroupAxis::Rule, GroupAxis::Type]),
    );
    assert_eq!(
        out.stdout,
        vec![
            "2  NOPRIM001  str",
            "1  NOPRIM001  int",
            "1  NOPRIM002  int"
        ]
    );
}

#[test]
fn statistics_groups_on_each_axis() {
    for (axis, expected) in [
        (GroupAxis::Path, vec!["2  a.py", "2  b.py"]),
        (GroupAxis::Name, vec!["2  name", "1  h", "1  size"]),
        (GroupAxis::Type, vec!["2  int", "2  str"]),
    ] {
        assert_eq!(
            rendered(&outcome(mixed()), &stats(vec![axis])).stdout,
            expected
        );
    }
}

#[test]
fn statistics_aligns_counts_to_the_widest() {
    let mut violations: Vec<Violation> = (0_i32..10_i32)
        .map(|n| {
            violation(
                "a.py",
                "NOPRIM001",
                (1, 1),
                Surface::Parameter,
                (&format!("f{n}.a"), "str"),
            )
        })
        .collect();
    violations.push(violation(
        "a.py",
        "NOPRIM002",
        (1, 1),
        Surface::Parameter,
        ("g", "int"),
    ));
    let out = rendered(
        &outcome(report(violations, vec![], 1, vec![])),
        &stats(vec![GroupAxis::Rule]),
    );
    assert_eq!(out.stdout, vec!["10  NOPRIM001", " 1  NOPRIM002"]);
}

#[test]
fn statistics_keeps_reporting_what_would_not_parse() {
    let made = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let out = rendered(&outcome(made), &stats(vec![GroupAxis::Rule]));
    assert_eq!(out.stdout, vec!["b.py:3:1: syntax error: invalid syntax"]);
}

#[test]
fn statistics_as_json_keeps_what_would_not_parse() {
    let made = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let options = Options {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Rule])
    };
    let document = as_json(&outcome(made), &options);
    assert_eq!(
        document["errors"],
        serde_json::json!([{"path": "b.py", "line": 3_i32, "column": 1_i32, "message": "syntax error: invalid syntax"}])
    );
}

#[test]
fn statistics_of_a_clean_run_prints_nothing() {
    assert!(
        rendered(&outcome(nothing()), &stats(vec![GroupAxis::Rule]))
            .stdout
            .is_empty()
    );
}

#[test]
fn statistics_as_json_names_each_axis() {
    let options = Options {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Rule, GroupAxis::Path])
    };
    let document = as_json(&outcome(mixed()), &options);
    assert_eq!(
        document,
        serde_json::json!({
            "statistics": [
                {"count": 2_i32, "rule": "NOPRIM001", "path": "a.py"},
                {"count": 1_i32, "rule": "NOPRIM001", "path": "b.py"},
                {"count": 1_i32, "rule": "NOPRIM002", "path": "b.py"},
            ],
            "errors": [],
        })
    );
}

#[test]
fn statistics_json_keys_follow_declaration_order_not_axis_order() {
    let options = Options {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Path, GroupAxis::Rule])
    };
    let out = rendered(&outcome(mixed()), &options);
    assert!(
        out.stdout[0]
            .contains("\"count\": 2,\n      \"rule\": \"NOPRIM001\",\n      \"path\": \"a.py\"")
    );
}

#[test]
fn statistics_leaves_the_exit_code_alone() {
    assert_eq!(
        rendered(&outcome(one_violation()), &stats(vec![GroupAxis::Rule])).exit_code,
        1_i32
    );
}

fn json_options() -> Options {
    Options {
        output_format: OutputFormat::Json,
        ..Options::default()
    }
}

#[test]
fn json_describes_every_violation() {
    let flagged = violation(
        "a.py",
        "NOPRIM001",
        (2, 7),
        Surface::Parameter,
        ("greet.user_id", "str"),
    );
    let document = as_json(
        &outcome(report(vec![flagged], vec![], 1, vec![])),
        &json_options(),
    );
    assert_eq!(
        document["violations"],
        serde_json::json!([{
            "path": "a.py", "line": 2_i32, "column": 7_i32, "code": "NOPRIM001", "surface": "parameter",
            "name": "user_id", "qualname": "greet.user_id", "annotation": "str",
        }])
    );
}

#[test]
fn json_is_byte_for_byte_pydantic() {
    // `model_dump_json(indent=2)` as Python emits it: non-ASCII raw, controls escaped.
    let flagged = violation(
        "\u{e9}.py",
        "NOPRIM001",
        (2, 7),
        Surface::Parameter,
        ("greet.user_id", "Literal['\u{1f}']"),
    );
    let out = rendered(
        &outcome(report(vec![flagged], vec![], 1, vec![])),
        &json_options(),
    );
    let expected = "{\n  \"violations\": [\n    {\n      \"path\": \"\u{e9}.py\",\n      \"line\": 2,\n      \"column\": 7,\n      \"code\": \"NOPRIM001\",\n      \"surface\": \"parameter\",\n      \"name\": \"user_id\",\n      \"qualname\": \"greet.user_id\",\n      \"annotation\": \"Literal['\\u001f']\"\n    }\n  ],\n  \"errors\": []\n}";
    assert_eq!(out.stdout, vec![expected]);
}

#[test]
fn json_is_parseable_with_nothing_to_report() {
    let document = as_json(&outcome(nothing()), &json_options());
    assert_eq!(
        document,
        serde_json::json!({"violations": [], "errors": []})
    );
}

#[test]
fn json_keeps_file_errors_out_of_the_violations() {
    let made = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let document = as_json(&outcome(made), &json_options());
    assert_eq!(
        document["errors"],
        serde_json::json!([{"path": "b.py", "line": 3_i32, "column": 1_i32, "message": "syntax error: invalid syntax"}])
    );
}

#[test]
fn json_still_summarises_on_stderr() {
    assert!(
        rendered(&outcome(one_violation()), &json_options()).stderr[0]
            .ends_with("found 1 violation")
    );
}

#[test]
fn exit_code_follows_the_diagnostics() {
    let cases = vec![
        (outcome(nothing()), 0_i32),
        (outcome(one_violation()), 1_i32),
        (
            outcome(report(vec![], vec![error("a.py", 1)], 1, vec![])),
            1_i32,
        ),
        (
            RunOutcome {
                report: one_violation(),
                stale: 0,
                written: Some(wrote_single(1)),
            },
            0_i32,
        ),
        (
            RunOutcome {
                report: nothing(),
                stale: 1,
                written: None,
            },
            1_i32,
        ),
    ];
    for (run, expected) in cases {
        assert_eq!(loud(&run).exit_code, expected);
    }
}

#[test]
fn baseline_applied_reports_what_the_baseline_left() {
    let base = one_violation();
    let applied = BaselineOutcome {
        reported: vec![],
        suppressed: suppressed(SuppressionReason::Baseline, 1),
        stale: vec![],
        regenerated: BTreeSet::default(),
        touched: BTreeSet::default(),
    };
    let run = baseline_applied(&base, &applied);
    assert_eq!(
        loud(&run).stderr,
        vec!["Checked 1 file in 500ms - no violations, 1 suppressed"]
    );
}
