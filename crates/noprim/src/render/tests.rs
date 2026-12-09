//! Port of `noprim_cli/test_render.py`.
use super::*;
use crate::model::{
    AnnotationText, Filename, Owner, Qualname, RuleCode, SourceFile, SuppressedViolation,
    SuppressionReason, Surface,
};
use std::path::PathBuf;

fn violation(
    filename: &str,
    code: &str,
    line: u32,
    column: u32,
    surface: Surface,
    qualname: &str,
    annotation: &str,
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

fn at(filename: &str, line: u32, column: u32) -> Violation {
    violation(
        filename,
        "NOPRIM001",
        line,
        column,
        Surface::Parameter,
        "f.a",
        "int",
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
            violation: at("a.py", n + 1, 1),
            reason,
        })
        .collect()
}

fn nothing() -> CheckReport {
    report(vec![], vec![], 1, vec![])
}

fn one_violation() -> CheckReport {
    report(vec![at("a.py", 1, 1)], vec![], 1, vec![])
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
        layout: BaselineLayout::Single,
        written: count,
        files: 1,
        deleted: 0,
    }
}

fn split(count: usize, files: usize, deleted: usize) -> WrittenBaseline {
    WrittenBaseline {
        path: ".noprim".into(),
        layout: BaselineLayout::Split,
        written: count,
        files,
        deleted,
    }
}

/// Stands in for `rules::message`, which another module owns.
fn fake_message(v: &Violation) -> String {
    format!("<{}>", v.qualname.0)
}

fn rendered(outcome: &RunOutcome, options: &RenderOptions) -> Rendered {
    render_with(outcome, Duration(0.5), options, &fake_message)
}

fn loud(outcome: &RunOutcome) -> Rendered {
    rendered(outcome, &RenderOptions::default())
}

fn as_json(outcome: &RunOutcome, options: &RenderOptions) -> serde_json::Value {
    serde_json::from_str(&rendered(outcome, options).stdout.join("\n")).unwrap()
}

#[test]
fn test_pretty_duration() {
    for (seconds, expected) in [
        (0.0, "0ms"),
        (0.38, "380ms"),
        (0.9999, "1.00s"),
        (1.0, "1.00s"),
        (1.2351, "1.24s"),
        (62.5, "62.50s"),
        // Ties round to even, on the float's exact value, as CPython does.
        (1.125, "1.12s"),
        (1.015, "1.01s"),
        (0.0005, "0ms"),
        (0.0015, "2ms"),
    ] {
        assert_eq!(pretty_duration(Duration(seconds)), expected, "{seconds}");
    }
}

#[test]
#[ignore = "needs rules::message, owned by another module"]
fn test_names_the_rule_and_surface_it_found() {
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
        let v = violation("a.py", code, 2, 7, surface, "greet.user_id", "str");
        let out = render(
            &outcome(report(vec![v], vec![], 1, vec![])),
            Duration(0.5),
            &RenderOptions::default(),
        );
        assert_eq!(out.stdout, vec![expected.to_string()]);
    }
}

#[test]
fn test_prefixes_the_message_with_location_and_code() {
    let v = violation(
        "a.py",
        "NOPRIM001",
        2,
        7,
        Surface::Parameter,
        "greet.user_id",
        "str",
    );
    let out = loud(&outcome(report(vec![v], vec![], 1, vec![])));
    assert_eq!(out.stdout, vec!["a.py:2:7: NOPRIM001 <greet.user_id>"]);
}

#[test]
fn test_sorts_diagnostics_by_path_line_and_column() {
    let r = report(
        vec![
            at("b.py", 1, 1),
            at("a.py", 2, 1),
            at("a.py", 1, 9),
            at("a.py", 1, 3),
        ],
        vec![],
        2,
        vec![],
    );
    let out = loud(&outcome(r));
    let located: Vec<Vec<&str>> = out
        .stdout
        .iter()
        .map(|l| l.split(':').take(3).collect())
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
fn test_interleaves_file_errors_with_violations() {
    let r = report(vec![at("c.py", 1, 1)], vec![error("b.py", 1)], 2, vec![]);
    let out = loud(&outcome(r));
    let files: Vec<&str> = out
        .stdout
        .iter()
        .map(|l| l.split(':').next().unwrap())
        .collect();
    assert_eq!(files, vec!["b.py", "c.py"]);
}

#[test]
fn test_summarises_the_run_on_stderr() {
    let cases = vec![
        (outcome(nothing()), "no violations"),
        (outcome(one_violation()), "found 1 violation"),
        (
            outcome(report(
                vec![at("a.py", 1, 1), at("a.py", 2, 1)],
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
    for (o, expected) in cases {
        assert_eq!(
            loud(&o).stderr,
            vec![format!("Checked 1 file in 500ms - {expected}")]
        );
    }
}

#[test]
fn test_counts_the_files_it_checked() {
    let out = loud(&outcome(report(vec![], vec![], 3, vec![])));
    assert!(out.stderr[0].starts_with("Checked 3 files in "));
}

#[test]
fn test_quiet_hides_the_notices_but_not_the_diagnostics() {
    let o = RunOutcome {
        report: one_violation(),
        stale: 1,
        written: None,
    };
    let out = rendered(
        &o,
        &RenderOptions {
            quiet: true,
            ..RenderOptions::default()
        },
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout.len(), 1);
}

#[test]
fn test_reports_stale_baseline_entries_before_the_summary() {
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
fn test_quiet_hides_the_stale_entries_but_still_fails() {
    let o = RunOutcome {
        report: nothing(),
        stale: 1,
        written: None,
    };
    let out = rendered(
        &o,
        &RenderOptions {
            quiet: true,
            ..RenderOptions::default()
        },
    );
    assert!(out.stderr.is_empty());
    assert_eq!(out.exit_code, 1);
}

#[test]
fn test_a_written_baseline_reports_what_it_recorded() {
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
fn test_a_split_baseline_reports_the_files_it_touched() {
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
fn test_a_written_baseline_records_violations_instead_of_printing_them() {
    let o = RunOutcome {
        report: report(vec![at("a.py", 1, 1)], vec![error("b.py", 1)], 2, vec![]),
        stale: 0,
        written: Some(wrote_single(1)),
    };
    let out = loud(&o);
    let files: Vec<&str> = out
        .stdout
        .iter()
        .map(|l| l.split(':').next().unwrap())
        .collect();
    assert_eq!(files, vec!["b.py"]);
    assert_eq!(out.exit_code, 1);
}

fn mixed() -> CheckReport {
    report(
        vec![
            violation(
                "a.py",
                "NOPRIM001",
                1,
                1,
                Surface::Parameter,
                "f.name",
                "str",
            ),
            violation(
                "a.py",
                "NOPRIM001",
                1,
                1,
                Surface::Parameter,
                "g.name",
                "str",
            ),
            violation(
                "b.py",
                "NOPRIM001",
                1,
                1,
                Surface::Parameter,
                "h.size",
                "int",
            ),
            violation("b.py", "NOPRIM002", 1, 1, Surface::Parameter, "h", "int"),
        ],
        vec![],
        2,
        vec![],
    )
}

fn stats(axes: Vec<GroupAxis>) -> RenderOptions {
    RenderOptions {
        statistics: true,
        group_by: GroupAxes(axes),
        ..RenderOptions::default()
    }
}

#[test]
fn test_statistics_counts_by_rule_descending() {
    let out = rendered(&outcome(mixed()), &stats(vec![GroupAxis::Rule]));
    assert_eq!(out.stdout, vec!["3  NOPRIM001", "1  NOPRIM002"]);
}

#[test]
fn test_statistics_splits_on_every_requested_axis() {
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
fn test_statistics_groups_on_each_axis() {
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
fn test_statistics_aligns_counts_to_the_widest() {
    let mut violations: Vec<Violation> = (0..10)
        .map(|n| {
            violation(
                "a.py",
                "NOPRIM001",
                1,
                1,
                Surface::Parameter,
                &format!("f{n}.a"),
                "str",
            )
        })
        .collect();
    violations.push(violation(
        "a.py",
        "NOPRIM002",
        1,
        1,
        Surface::Parameter,
        "g",
        "int",
    ));
    let out = rendered(
        &outcome(report(violations, vec![], 1, vec![])),
        &stats(vec![GroupAxis::Rule]),
    );
    assert_eq!(out.stdout, vec!["10  NOPRIM001", " 1  NOPRIM002"]);
}

#[test]
fn test_statistics_keeps_reporting_what_would_not_parse() {
    let r = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let out = rendered(&outcome(r), &stats(vec![GroupAxis::Rule]));
    assert_eq!(out.stdout, vec!["b.py:3:1: syntax error: invalid syntax"]);
}

#[test]
fn test_statistics_as_json_keeps_what_would_not_parse() {
    let r = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let options = RenderOptions {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Rule])
    };
    let document = as_json(&outcome(r), &options);
    assert_eq!(
        document["errors"],
        serde_json::json!([{"path": "b.py", "line": 3, "column": 1, "message": "syntax error: invalid syntax"}])
    );
}

#[test]
fn test_statistics_of_a_clean_run_prints_nothing() {
    assert!(rendered(&outcome(nothing()), &stats(vec![GroupAxis::Rule]))
        .stdout
        .is_empty());
}

#[test]
fn test_statistics_as_json_names_each_axis() {
    let options = RenderOptions {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Rule, GroupAxis::Path])
    };
    let document = as_json(&outcome(mixed()), &options);
    assert_eq!(
        document,
        serde_json::json!({
            "statistics": [
                {"count": 2, "rule": "NOPRIM001", "path": "a.py"},
                {"count": 1, "rule": "NOPRIM001", "path": "b.py"},
                {"count": 1, "rule": "NOPRIM002", "path": "b.py"},
            ],
            "errors": [],
        })
    );
}

#[test]
fn test_statistics_json_keys_follow_declaration_order_not_axis_order() {
    let options = RenderOptions {
        output_format: OutputFormat::Json,
        ..stats(vec![GroupAxis::Path, GroupAxis::Rule])
    };
    let out = rendered(&outcome(mixed()), &options);
    assert!(out.stdout[0]
        .contains("\"count\": 2,\n      \"rule\": \"NOPRIM001\",\n      \"path\": \"a.py\""));
}

#[test]
fn test_statistics_leaves_the_exit_code_alone() {
    assert_eq!(
        rendered(&outcome(one_violation()), &stats(vec![GroupAxis::Rule])).exit_code,
        1
    );
}

fn json_options() -> RenderOptions {
    RenderOptions {
        output_format: OutputFormat::Json,
        ..RenderOptions::default()
    }
}

#[test]
fn test_json_describes_every_violation() {
    let v = violation(
        "a.py",
        "NOPRIM001",
        2,
        7,
        Surface::Parameter,
        "greet.user_id",
        "str",
    );
    let document = as_json(
        &outcome(report(vec![v], vec![], 1, vec![])),
        &json_options(),
    );
    assert_eq!(
        document["violations"],
        serde_json::json!([{
            "path": "a.py", "line": 2, "column": 7, "code": "NOPRIM001", "surface": "parameter",
            "name": "user_id", "qualname": "greet.user_id", "annotation": "str",
        }])
    );
}

#[test]
fn test_json_is_byte_for_byte_pydantic() {
    // `model_dump_json(indent=2)` as Python emits it: non-ASCII raw, controls escaped.
    let v = violation(
        "é.py",
        "NOPRIM001",
        2,
        7,
        Surface::Parameter,
        "greet.user_id",
        "Literal['\u{1f}']",
    );
    let out = rendered(
        &outcome(report(vec![v], vec![], 1, vec![])),
        &json_options(),
    );
    let expected = "{\n  \"violations\": [\n    {\n      \"path\": \"é.py\",\n      \"line\": 2,\n      \"column\": 7,\n      \"code\": \"NOPRIM001\",\n      \"surface\": \"parameter\",\n      \"name\": \"user_id\",\n      \"qualname\": \"greet.user_id\",\n      \"annotation\": \"Literal['\\u001f']\"\n    }\n  ],\n  \"errors\": []\n}";
    assert_eq!(out.stdout, vec![expected]);
}

#[test]
fn test_json_is_parseable_with_nothing_to_report() {
    let document = as_json(&outcome(nothing()), &json_options());
    assert_eq!(
        document,
        serde_json::json!({"violations": [], "errors": []})
    );
}

#[test]
fn test_json_keeps_file_errors_out_of_the_violations() {
    let r = report(vec![], vec![error("b.py", 3)], 1, vec![]);
    let document = as_json(&outcome(r), &json_options());
    assert_eq!(
        document["errors"],
        serde_json::json!([{"path": "b.py", "line": 3, "column": 1, "message": "syntax error: invalid syntax"}])
    );
}

#[test]
fn test_json_still_summarises_on_stderr() {
    assert!(
        rendered(&outcome(one_violation()), &json_options()).stderr[0]
            .ends_with("found 1 violation")
    );
}

#[test]
fn test_exit_code_follows_the_diagnostics() {
    let cases = vec![
        (outcome(nothing()), 0),
        (outcome(one_violation()), 1),
        (
            outcome(report(vec![], vec![error("a.py", 1)], 1, vec![])),
            1,
        ),
        (
            RunOutcome {
                report: one_violation(),
                stale: 0,
                written: Some(wrote_single(1)),
            },
            0,
        ),
        (
            RunOutcome {
                report: nothing(),
                stale: 1,
                written: None,
            },
            1,
        ),
    ];
    for (o, expected) in cases {
        assert_eq!(loud(&o).exit_code, expected);
    }
}

#[test]
fn test_baseline_applied_reports_what_the_baseline_left() {
    let base = one_violation();
    let applied = crate::model::BaselineOutcome {
        reported: vec![],
        suppressed: suppressed(SuppressionReason::Baseline, 1),
        stale: vec![],
        regenerated: Default::default(),
        touched: Default::default(),
    };
    let o = baseline_applied(&base, &applied);
    assert_eq!(
        loud(&o).stderr,
        vec!["Checked 1 file in 500ms - no violations, 1 suppressed"]
    );
}
