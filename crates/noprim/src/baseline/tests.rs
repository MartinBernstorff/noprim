//! Ports of `noprim_core/test_baseline.py` and `noprim_io/test_baseline.py`, plus
//! byte-for-byte goldens written by the Python implementation (`golden/`).
use super::write as write_baseline;
use super::*;
use crate::check::pyos::not_a_directory;
use crate::check::tests::{TempDir, write};
use crate::model::{AnnotationText, FileError, Owner, Qualname, RuleCode, Surface};
use core::fmt::Debug;
use core::slice;
use serde_json::{from_str, json};
use std::fs::{create_dir_all, read_to_string, write as fs_write};
use std::os::unix::fs::symlink;

// ---------------------------------------------------------------- helpers

fn key_in(filename: &str, qualname: &str) -> BaselineKey {
    BaselineKey {
        filename: Filename(filename.into()),
        qualname: Qualname(qualname.into()),
        surface: SurfaceKey(Surface::Parameter),
        annotation: AnnotationText("str".into()),
        code: RuleCode("NOPRIM001".into()),
    }
}

fn full_key(
    filename: &str,
    code: &str,
    surface: &str,
    qualname: &str,
    annotation: &str,
) -> BaselineKey {
    BaselineKey {
        filename: Filename(filename.into()),
        qualname: Qualname(qualname.into()),
        surface: SurfaceKey(Surface::parse(surface).unwrap()),
        annotation: AnnotationText(annotation.into()),
        code: RuleCode(code.into()),
    }
}

fn violation_at(filename: &str, qualname: &str, line: u32) -> Violation {
    Violation {
        filename: Filename(filename.into()),
        code: RuleCode("NOPRIM001".into()),
        line,
        column: 1,
        surface: Surface::Parameter,
        qualname: Qualname(qualname.into()),
        annotation: AnnotationText("str".into()),
        owner: Owner::Author,
    }
}

fn baseline(keys: &[BaselineKey]) -> Baseline {
    keys.iter().cloned().collect()
}

fn touched(filenames: &[&str]) -> BTreeSet<Filename> {
    filenames
        .iter()
        .map(|name| Filename((*name).into()))
        .collect()
}

fn names(filenames: &BTreeSet<Filename>) -> Vec<&str> {
    filenames.iter().map(|name| name.0.as_str()).collect()
}

fn single(path: &Path, keys: &Baseline) {
    let _written = write_baseline(path, keys, Layout::Single, &BTreeSet::new()).unwrap();
}

fn message<Written>(result: Result<Written, Failure>) -> String
where
    Written: Debug,
{
    result.unwrap_err().message().to_owned()
}

// ---------------------------------------------------------------- core

fn keyed(qualnames: &[&str]) -> Vec<KeyedViolation> {
    qualnames
        .iter()
        .map(|qualname| KeyedViolation {
            key: key_in("src/a.py", qualname),
            violation: violation_at("/abs/src/a.py", qualname, 1),
        })
        .collect()
}

fn walked() -> BTreeSet<Filename> {
    touched(&["src/a.py"])
}

#[test]
fn reports_violations_absent_from_the_baseline() {
    let outcome = apply(
        &keyed(&["f.a", "f.b"]),
        &baseline(&[key_in("src/a.py", "f.a")]),
        &walked(),
    );

    let reported: Vec<&str> = outcome
        .reported
        .iter()
        .map(|found| found.qualname.0.as_str())
        .collect();
    assert_eq!(reported, ["f.b"]);
    let suppressed: Vec<&str> = outcome
        .suppressed
        .iter()
        .map(|suppressed| suppressed.violation.qualname.0.as_str())
        .collect();
    assert_eq!(suppressed, ["f.a"]);
    assert_eq!(outcome.suppressed[0].reason, SuppressionReason::Baseline);
}

#[test]
fn treats_an_unmatched_entry_in_a_walked_file_as_stale() {
    let outcome = apply(
        &keyed(&["f.a"]),
        &baseline(&[key_in("src/a.py", "f.a"), key_in("src/a.py", "f.gone")]),
        &walked(),
    );

    assert_eq!(outcome.stale, [key_in("src/a.py", "f.gone")]);
}

#[test]
fn keeps_entries_for_files_this_run_never_walked() {
    let elsewhere = key_in("src/b.py", "g.b");

    let outcome = apply(
        &keyed(&["f.a"]),
        &baseline(&[key_in("src/a.py", "f.a"), elsewhere.clone()]),
        &walked(),
    );

    assert!(outcome.stale.is_empty());
    assert_eq!(
        outcome.regenerated,
        baseline(&[key_in("src/a.py", "f.a"), elsewhere])
    );
}

#[test]
fn regenerates_from_the_violations_this_run_found() {
    let outcome = apply(
        &keyed(&["f.a", "f.new"]),
        &baseline(&[key_in("src/a.py", "f.a"), key_in("src/a.py", "f.gone")]),
        &walked(),
    );

    assert_eq!(
        outcome.regenerated,
        baseline(&[key_in("src/a.py", "f.a"), key_in("src/a.py", "f.new")])
    );
}

#[test]
fn suppresses_a_violation_that_moved_to_another_line() {
    let moved = vec![KeyedViolation {
        key: key_in("src/a.py", "f.a"),
        violation: violation_at("/abs/src/a.py", "f.a", 42),
    }];

    let outcome = apply(&moved, &baseline(&[key_in("src/a.py", "f.a")]), &walked());

    assert!(outcome.reported.is_empty());
}

#[test]
fn stale_entries_are_sorted_and_touched_covers_prunable_and_found_files() {
    let outcome = apply(
        &[KeyedViolation {
            key: key_in("src/c.py", "f.a"),
            violation: violation_at("/abs/src/c.py", "f.a", 1),
        }],
        &baseline(&[
            key_in("src/b.py", "z"),
            key_in("src/a.py", "b"),
            key_in("src/a.py", "a"),
            key_in("src/d.py", "a"),
        ]),
        &touched(&["src/a.py", "src/b.py"]),
    );

    assert_eq!(
        outcome.stale,
        [
            key_in("src/a.py", "a"),
            key_in("src/a.py", "b"),
            key_in("src/b.py", "z")
        ]
    );
    assert_eq!(
        names(&outcome.touched),
        ["src/a.py", "src/b.py", "src/c.py"]
    );
    assert_eq!(
        outcome.regenerated,
        baseline(&[key_in("src/c.py", "f.a"), key_in("src/d.py", "a")])
    );
}

// ---------------------------------------------------------------- io: layouts

#[test]
fn round_trips_a_single_file_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    let keys = baseline(&[key_in("src/a.py", "f.a"), key_in("src/a.py", "f.b")]);

    single(&path, &keys);

    assert_eq!(read(&path, Layout::Single).unwrap(), keys);
}

#[test]
fn round_trips_a_split_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    let keys = baseline(&[key_in("src/a.py", "f.a"), key_in("src/b.py", "f.a")]);

    let _written = write_baseline(
        &path,
        &keys,
        Layout::Split,
        &touched(&["src/a.py", "src/b.py"]),
    )
    .unwrap();

    assert_eq!(read(&path, Layout::Split).unwrap(), keys);
}

#[test]
fn groups_entries_by_filename_on_disk() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");

    single(
        &path,
        &baseline(&[key_in("src/a.py", "f.a"), key_in("src/b.py", "f.a")]),
    );

    let written: serde_json::Value = from_str(&read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["version"], 2_i32);
    let files: Vec<&String> = written["files"].as_object().unwrap().keys().collect();
    assert_eq!(files, ["src/a.py", "src/b.py"]);
    assert_eq!(
        written["files"]["src/a.py"],
        json!([{"code": "NOPRIM001", "surface": "parameter", "qualname": "f.a", "annotation": "str"}])
    );
}

#[test]
fn a_split_baseline_mirrors_the_source_tree() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");

    let _written = write_baseline(
        &path,
        &baseline(&[key_in("src/pkg/a.py", "f.a")]),
        Layout::Split,
        &touched(&["src/pkg/a.py"]),
    )
    .unwrap();

    let entry = path.join("src/pkg/a.py.json");
    let written: serde_json::Value = from_str(&read_to_string(entry).unwrap()).unwrap();
    assert_eq!(written["version"], 2_i32);
    let files: Vec<&String> = written["files"].as_object().unwrap().keys().collect();
    assert_eq!(files, ["src/pkg/a.py"]);
}

#[test]
fn a_split_write_leaves_files_it_did_not_touch_alone() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    let _written = write_baseline(
        &path,
        &baseline(&[key_in("a.py", "f.a"), key_in("b.py", "f.a")]),
        Layout::Split,
        &touched(&["a.py", "b.py"]),
    )
    .unwrap();
    // Hand-edited, so a rewrite would show.
    let edited = read_to_string(path.join("b.py.json"))
        .unwrap()
        .replace('\n', "\n ");
    write(&path.join("b.py.json"), &edited);

    let result = write_baseline(
        &path,
        &baseline(&[key_in("a.py", "f.b"), key_in("b.py", "f.a")]),
        Layout::Split,
        &touched(&["a.py"]),
    )
    .unwrap();

    assert_eq!(
        result,
        Written {
            written: 1,
            deleted: 0
        }
    );
    assert_eq!(read_to_string(path.join("b.py.json")).unwrap(), edited);
    assert_eq!(
        read(&path, Layout::Split).unwrap(),
        baseline(&[key_in("a.py", "f.b"), key_in("b.py", "f.a")])
    );
}

#[test]
fn a_split_write_deletes_the_file_of_a_source_file_with_no_entries() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    let _written = write_baseline(
        &path,
        &baseline(&[key_in("src/pkg/a.py", "f.a")]),
        Layout::Split,
        &touched(&["src/pkg/a.py"]),
    )
    .unwrap();

    let result = write_baseline(
        &path,
        &Baseline::new(),
        Layout::Split,
        &touched(&["src/pkg/a.py"]),
    )
    .unwrap();

    assert_eq!(result.deleted, 1);
    // An empty directory is dirty locally and absent for everyone who pulls.
    assert_eq!(read_dir(&path).unwrap().count(), 0);
}

#[test]
fn pruning_stops_at_a_directory_that_still_holds_something() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    let _written = write_baseline(
        &path,
        &baseline(&[key_in("src/pkg/a.py", "f.a"), key_in("src/b.py", "f.a")]),
        Layout::Split,
        &touched(&["src/pkg/a.py", "src/b.py"]),
    )
    .unwrap();

    let result = write_baseline(
        &path,
        &baseline(&[key_in("src/b.py", "f.a")]),
        Layout::Split,
        &touched(&["src/pkg/a.py", "src/b.py", "src/never.py"]),
    )
    .unwrap();

    assert_eq!(
        result,
        Written {
            written: 1,
            deleted: 1
        }
    );
    assert!(!path.join("src/pkg").exists());
    assert!(path.join("src/b.py.json").is_file());
}

#[test]
fn an_empty_split_directory_is_not_a_baseline_yet() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();

    assert!(!exists(&path, Layout::Split).unwrap());
    assert_eq!(read(&path, Layout::Split).unwrap(), Baseline::new());
}

#[test]
fn a_missing_baseline_does_not_exist_in_either_layout() {
    let tmp = TempDir::new();
    let path = tmp.path().join("nowhere");

    assert!(!exists(&path, Layout::Split).unwrap());
    assert!(!exists(&path, Layout::Single).unwrap());
}

#[test]
fn any_json_entry_at_any_depth_makes_a_split_baseline_hidden_ones_too() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(path.join("a/.hidden")).unwrap();
    write(
        &path.join("a/.hidden/x.json"),
        "{\"version\": 2, \"files\": {}}",
    );
    write(&path.join("notes.txt"), "");

    assert!(exists(&path, Layout::Split).unwrap());
}

#[test]
fn a_directory_named_like_a_document_is_read_as_one() {
    // rglob("*.json") matches directories too, and reading one is an OSError.
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(path.join("odd.json")).unwrap();

    assert!(exists(&path, Layout::Split).unwrap());
    assert_eq!(
        message(read(&path, Layout::Split)),
        format!(
            "[Errno 21] Is a directory: '{}'",
            path.join("odd.json").display()
        )
    );
}

#[test]
fn a_shared_file_is_never_read_as_an_absent_split_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    single(&path, &Baseline::new());

    assert_eq!(
        message(exists(&path, Layout::Split)),
        format!(
            "{}: is a file, but --baseline-layout split writes a directory; pass --baseline-layout single",
            path.display()
        )
    );
}

#[test]
fn a_directory_is_never_read_as_an_absent_shared_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();

    assert_eq!(
        message(exists(&path, Layout::Single)),
        format!(
            "{}: is a directory, but --baseline-layout single writes a file; pass --baseline-layout split",
            path.display()
        )
    );
}

#[test]
fn a_source_file_outside_the_baseline_directory_cannot_be_split() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");

    let result = write_baseline(
        &path,
        &baseline(&[key_in("../a.py", "f.a")]),
        Layout::Split,
        &touched(&["../a.py"]),
    );

    assert_eq!(
        message(result),
        "../a.py: lies outside the baseline directory, so it has no file of its own; pass --baseline-layout single"
    );
    assert!(!path.exists());
}

#[test]
fn the_first_unmirrorable_filename_in_sorted_order_is_named() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");

    let result = write_baseline(
        &path,
        &Baseline::new(),
        Layout::Split,
        &touched(&["b/../x.py", "a.py", "/abs.py"]),
    );

    assert!(message(result).starts_with("/abs.py: lies outside"));
}

#[test]
fn a_single_file_is_not_a_split_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    single(&path, &Baseline::new());

    assert!(message(read(&path, Layout::Split)).contains("--baseline-layout single"));
}

#[test]
fn a_split_directory_is_not_a_single_baseline() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();

    let result = write_baseline(&path, &Baseline::new(), Layout::Single, &BTreeSet::new());

    assert!(message(result).contains("--baseline-layout split"));
}

// ---------------------------------------------------------------- io: validation

#[test]
fn rejects_a_baseline_that_is_not_json() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    write(&path, "{oops");

    let failure = read(&path, Layout::Single).unwrap_err();

    assert_eq!(
        failure.message(),
        format!("{}: not a valid noprim baseline", path.display())
    );
    assert!(matches!(
        failure,
        Failure::Baseline(Error {
            unsupported_version: false,
            ..
        })
    ));
}

#[test]
fn rejects_a_split_entry_that_is_not_json() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();
    write(&path.join("a.py.json"), "{oops");

    assert_eq!(
        message(read(&path, Layout::Split)),
        format!(
            "{}: not a valid noprim baseline",
            path.join("a.py.json").display()
        )
    );
}

#[test]
fn rejects_a_baseline_written_by_a_later_noprim() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    write(&path, r#"{"version": 3, "files": {}}"#);

    let failure = read(&path, Layout::Single).unwrap_err();

    assert_eq!(
        failure.message(),
        format!(
            "{}: unsupported baseline version 3; upgrade noprim",
            path.display()
        )
    );
    assert!(matches!(
        failure,
        Failure::Baseline(Error {
            unsupported_version: true,
            outdated: false,
            ..
        })
    ));
}

#[test]
fn an_older_baseline_asks_to_be_regenerated() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    write(&path, r#"{"version": 1, "files": {}}"#);

    let failure = read(&path, Layout::Single).unwrap_err();

    assert_eq!(
        failure.message(),
        format!(
            "{}: unsupported baseline version 1; rerun with --write-baseline to regenerate it",
            path.display()
        )
    );
    assert!(matches!(
        failure,
        Failure::Baseline(Error {
            unsupported_version: true,
            outdated: true,
            ..
        })
    ));
}

const ENTRY: &str =
    r#"{"code":"NOPRIM001","surface":"parameter","qualname":"f","annotation":"str"}"#;

/// A document and what pydantic made of it: `Ok(n)` for a valid one with n entries,
/// `Err("malformed")`, or `Err("<version>; <remedy>")`.
type Case = (String, Result<usize, &'static str>);

fn version_cases() -> Vec<Case> {
    vec![
        (r#"{"version":2,"files":{}}"#.into(), Ok(0)),
        (r#"{"version":2.0,"files":{}}"#.into(), Ok(0)),
        (r#"{"version":2.5,"files":{}}"#.into(), Err("malformed")),
        (r#"{"version":"2","files":{}}"#.into(), Ok(0)),
        (r#"{"version":" 2 ","files":{}}"#.into(), Ok(0)),
        (r#"{"version":"2.0","files":{}}"#.into(), Ok(0)),
        (r#"{"version":"0x2","files":{}}"#.into(), Err("malformed")),
        (r#"{"version":"+2","files":{}}"#.into(), Ok(0)),
        (
            r#"{"version":"2_0","files":{}}"#.into(),
            Err("20; upgrade noprim"),
        ),
        (
            r#"{"version":true,"files":{}}"#.into(),
            Err("1; rerun with --write-baseline to regenerate it"),
        ),
        (
            r#"{"version":false,"files":{}}"#.into(),
            Err("0; rerun with --write-baseline to regenerate it"),
        ),
        (
            r#"{"version":1e0,"files":{}}"#.into(),
            Err("1; rerun with --write-baseline to regenerate it"),
        ),
        (r#"{"version":2e0,"files":{}}"#.into(), Ok(0)),
        (
            r#"{"version":-0,"files":{}}"#.into(),
            Err("0; rerun with --write-baseline to regenerate it"),
        ),
        (
            r#"{"version":100000000000000000000000000000,"files":{}}"#.into(),
            Err("100000000000000000000000000000; upgrade noprim"),
        ),
        (r#"{"version":1e400,"files":{}}"#.into(), Err("malformed")),
        (r#"{"version":NaN,"files":{}}"#.into(), Err("malformed")),
        (
            r#"{"version":-Infinity,"files":{}}"#.into(),
            Err("malformed"),
        ),
        (r#"{"version":2,"files":{},"x":NaN}"#.into(), Ok(0)),
        (r#"{"version":2,"files":{},"x":Infinity}"#.into(), Ok(0)),
        (r#"{"version":2,"files":{},"x":1e400}"#.into(), Ok(0)),
        (
            r#"{"version":2,"files":{},"x":"\ud800"}"#.into(),
            Err("malformed"),
        ),
        (
            r#"{"version":2,"files":{"a\ud800":[]}}"#.into(),
            Err("malformed"),
        ),
    ]
}

fn document_cases() -> Vec<Case> {
    let without_code = ENTRY.replace(r#""code":"NOPRIM001","#, "");
    vec![
    ("\u{feff}{\"version\":2,\"files\":{}}".into(), Err("malformed")),
    ("{\"version\":2,\"files\":{}}  \n".into(), Ok(0)),
    ("{\"version\":2,\"files\":{}}\r\n\t ".into(), Ok(0)),
    (r#"{"version":2,"files":{}} x"#.into(), Err("malformed")),
    (r#"{"version":2,"files":{},}"#.into(), Err("malformed")),
    (r#"{"version":2,"files":[]}"#.into(), Err("malformed")),
    ("[]".into(), Err("malformed")),
    (String::new(), Err("malformed")),
    (r#"{"version":2,"version":3,"files":{}}"#.into(), Err("3; upgrade noprim")),
    (r#"{"version":3,"version":2,"files":{}}"#.into(), Ok(0)),
    (r#"{"version":"bad","version":2,"files":{}}"#.into(), Ok(0)),
    (format!(r#"{{"version":2,"files":{{"a":[{ENTRY}],"a":[]}}}}"#), Ok(0)),
    (format!(r#"{{"version":2,"files":{{"a":[],"a":[{ENTRY}]}}}}"#), Ok(1)),
    (format!(r#"{{"version":2,"files":{{"a":"bad","a":[{ENTRY}]}}}}"#), Err("malformed")),
    (r#"{"version":2,"files":{},"files":"bad"}"#.into(), Err("malformed")),
    (r#"{"version":2,"files":"bad","files":{}}"#.into(), Ok(0)),
    (format!(r#"{{"version":2,"files":{{"a":[{}]}}}}"#, ENTRY.replace(r#""str""#, "5")), Err("malformed")),
    (format!(r#"{{"version":2,"files":{{"a":[{}]}}}}"#, ENTRY.replace("parameter", "PARAMETER")), Err("malformed")),
    (format!(r#"{{"version":2,"files":{{"a":[{}]}}}}"#, ENTRY.replace(r#""f""#, "null")), Err("malformed")),
    (format!(r#"{{"version":2,"files":{{"a":[{}{}]}}}}"#, ENTRY.strip_suffix('}').unwrap(), r#","extra":1}"#), Ok(1)),
    (format!(r#"{{"version":2,"files":{{"a":[{ENTRY},]}}}}"#), Err("malformed")),
    // A version-1 document has no codes, so it fails validation before its version is read.
    (format!(r#"{{"version":1,"files":{{"a":[{without_code}]}}}}"#), Err("malformed")),
    (r#"{"version":2,"files":{"a":[{"code":"X","surface":"parameter","qualname":"f","annotation":"s","code":"Y"}]}}"#.into(), Ok(1)),
    (r#"{"version":2,"files":null}"#.into(), Err("malformed")),
    (r#"{"version":2}"#.into(), Err("malformed")),
    ]
}

fn entry_cases() -> Vec<Case> {
    vec![
        (
            r#"{"version":-5,"files":{}}"#.into(),
            Err("-5; rerun with --write-baseline to regenerate it"),
        ),
        ("{\"version\":2,\"files\":{}}\x00".into(), Err("malformed")),
        (r#"{"version":02,"files":{}}"#.into(), Err("malformed")),
        (r#"{"version":2.,"files":{}}"#.into(), Err("malformed")),
        (
            r#"{"version":-2.0e-0,"files":{}}"#.into(),
            Err("-2; rerun with --write-baseline to regenerate it"),
        ),
        (r#"{"version":20e-1,"files":{}}"#.into(), Ok(0)),
        (
            r#"{"version":1.9999999999999999999,"files":{}}"#.into(),
            Ok(0),
        ),
        (r#"{"version":"2.5","files":{}}"#.into(), Err("malformed")),
        (r#"{"version":"","files":{}}"#.into(), Err("malformed")),
        (r#"{"version":"1e1","files":{}}"#.into(), Err("malformed")),
        (
            "{\"version\":\"\u{662}\",\"files\":{}}".into(),
            Err("malformed"),
        ),
        (
            r#"{"version":"03","files":{}}"#.into(),
            Err("3; upgrade noprim"),
        ),
        (
            r#"{"version":"\n3\t","files":{}}"#.into(),
            Err("3; upgrade noprim"),
        ),
        (r#"{"version":"3.","files":{}}"#.into(), Err("malformed")),
        (
            r#"{"version":"3.00","files":{}}"#.into(),
            Err("3; upgrade noprim"),
        ),
        (
            r#"{"version":"3_000","files":{}}"#.into(),
            Err("3000; upgrade noprim"),
        ),
        (r#"{"version":"2__0","files":{}}"#.into(), Err("malformed")),
        (r#"{"version":"+_1","files":{}}"#.into(), Err("malformed")),
        (
            r#"{"version":-0.0,"files":{}}"#.into(),
            Err("0; rerun with --write-baseline to regenerate it"),
        ),
        (
            r#"{"version":1e15,"files":{}}"#.into(),
            Err("1000000000000000; upgrade noprim"),
        ),
        (r#"{"version":1e20,"files":{}}"#.into(), Err("malformed")),
        (
            r#"{"version":9223372036854775807.0,"files":{}}"#.into(),
            Err("malformed"),
        ),
    ]
}

fn more_cases() -> Vec<Case> {
    vec![
        (
            r#"{"version":"12345678901234567890123","files":{}}"#.into(),
            Err("12345678901234567890123; upgrade noprim"),
        ),
        (r#"{"version":[2],"files":{}}"#.into(), Err("malformed")),
        (r#"{"version" : 2 , "files" : { } }"#.into(), Ok(0)),
        (r#"{"version":2,"files":{"a\u0000b":[]}}"#.into(), Ok(0)),
        (
            "{\"version\":2,\"files\":{\"a\tb\":[]}}".into(),
            Err("malformed"),
        ),
    ]
}

/// What reading the single-layout baseline at `path` gave, in the cases' terms.
fn verdict(path: &Path) -> Result<usize, String> {
    match read(path, Layout::Single) {
        Ok(keys) => Ok(keys.len()),
        Err(failure) => {
            let message = failure.message().to_owned();
            let prefix = format!("{}: ", path.display());
            let rest = message.strip_prefix(&prefix).unwrap().to_owned();
            if let Some(version) = rest.strip_prefix("unsupported baseline version ") {
                return Err(version.to_owned());
            }
            // Any other message fails the comparison with the expected outcome.
            Err(if rest == "not a valid noprim baseline" {
                "malformed".to_owned()
            } else {
                rest
            })
        }
    }
}

/// What pydantic 2.13.4 made of each document under `CPython` 3.13.
#[test]
fn validates_documents_as_pydantic_does() {
    let tmp = TempDir::new();
    let path = tmp.path().join("b.json");
    for (document, expected) in [
        version_cases(),
        document_cases(),
        entry_cases(),
        more_cases(),
    ]
    .concat()
    {
        write(&path, &document);
        assert_eq!(
            verdict(&path),
            expected.map_err(String::from),
            "{document:?}"
        );
    }
}

#[test]
fn rejects_invalid_utf8() {
    let tmp = TempDir::new();
    let path = tmp.path().join("b.json");
    fs_write(&path, b"{\"version\":2,\"files\":{\"\xff\":[]}}").unwrap();

    assert!(message(read(&path, Layout::Single)).ends_with("not a valid noprim baseline"));
}

// ---------------------------------------------------------------- io: goldens

/// The keys `scratch/golden.py` wrote `golden/` from, with the Python implementation.
fn golden_keys() -> Baseline {
    [
        ("src/b.py", "NOPRIM001", "parameter", "f.x", "int"),
        ("src/a.py", "NOPRIM002", "return", "f", "str"),
        ("src/a.py", "NOPRIM001", "parameter", "f", "str"),
        ("src/a.py", "NOPRIM005", "attribute", "f", "str"),
        ("src/a.py", "NOPRIM001", "parameter", "f", "Path"),
        ("src/a.py", "NOPRIM004", "parameter", "f", "str"),
        (
            "src/\u{e9}/\u{fc}.py",
            "NOPRIM001",
            "parameter",
            "Klass.m\u{e9}todo",
            "dict[str, \"Ref\"]",
        ),
        (
            "src/a.py",
            "NOPRIM001",
            "parameter",
            "g.\\x",
            "Literal['\\n\t\x01\x7f']",
        ),
        ("src/Z.py", "NOPRIM001", "parameter", "f.a", "int"),
        (
            "emoji/\u{1f600}.py",
            "NOPRIM001",
            "parameter",
            "f.\u{1f600}",
            "str",
        ),
        ("src/a-b.py", "NOPRIM001", "parameter", "f.a", "int"),
        ("src/a/b.py", "NOPRIM001", "parameter", "f.a", "int"),
    ]
    .into_iter()
    .map(|(filename, code, surface, qualname, annotation)| {
        full_key(filename, code, surface, qualname, annotation)
    })
    .collect()
}

#[test]
fn writes_a_single_file_byte_for_byte_as_python_does() {
    let tmp = TempDir::new();
    let path = tmp.path().join("single.json");

    let result = write_baseline(&path, &golden_keys(), Layout::Single, &BTreeSet::new()).unwrap();

    assert_eq!(
        result,
        Written {
            written: 1,
            deleted: 0
        }
    );
    assert_eq!(
        read_to_string(&path).unwrap(),
        include_str!("golden/single.json")
    );
    assert_eq!(read(&path, Layout::Single).unwrap(), golden_keys());
}

#[test]
fn writes_an_empty_single_file_byte_for_byte_as_python_does() {
    let tmp = TempDir::new();
    let path = tmp.path().join("empty.json");

    single(&path, &Baseline::new());

    assert_eq!(
        read_to_string(&path).unwrap(),
        include_str!("golden/empty.json")
    );
}

#[test]
fn writes_split_files_byte_for_byte_as_python_does() {
    let tmp = TempDir::new();
    let path = tmp.path().join("split");
    let keys = golden_keys();
    let all: BTreeSet<Filename> = keys.iter().map(|key| key.filename.clone()).collect();

    let result = write_baseline(&path, &keys, Layout::Split, &all).unwrap();

    assert_eq!(
        result,
        Written {
            written: 7,
            deleted: 0
        }
    );
    for (name, golden) in [
        ("src/Z.py.json", include_str!("golden/split/src/Z.py.json")),
        (
            "src/a-b.py.json",
            include_str!("golden/split/src/a-b.py.json"),
        ),
        ("src/a.py.json", include_str!("golden/split/src/a.py.json")),
        (
            "src/a/b.py.json",
            include_str!("golden/split/src/a/b.py.json"),
        ),
        ("src/b.py.json", include_str!("golden/split/src/b.py.json")),
    ] {
        assert_eq!(read_to_string(path.join(name)).unwrap(), golden, "{name}");
    }
    // Kept out of the repo: non-ASCII filenames do not survive every checkout.
    assert!(path.join("src/\u{e9}/\u{fc}.py.json").is_file());
    assert!(path.join("emoji/\u{1f600}.py.json").is_file());
    let found: Vec<String> = documents(&path)
        .iter()
        .map(|document| document.strip_prefix(&path).unwrap().display().to_string())
        .collect();
    assert_eq!(
        found,
        [
            "emoji/\u{1f600}.py.json",
            "src/Z.py.json",
            "src/a/b.py.json",
            "src/a-b.py.json",
            "src/a.py.json",
            "src/b.py.json",
            "src/\u{e9}/\u{fc}.py.json",
        ]
    );
    assert_eq!(read(&path, Layout::Split).unwrap(), keys);
}

// ---------------------------------------------------------------- io: anchoring

#[test]
fn keys_violations_relative_to_the_repo_above_the_baseline() {
    let tmp = TempDir::new();
    create_dir_all(tmp.path().join(".git")).unwrap();
    create_dir_all(tmp.path().join("nested")).unwrap();
    let path = tmp.path().join("nested/.noprim.json");
    let violation = violation_at(&tmp.path().join("src/a.py").display().to_string(), "f.a", 1);

    let keyed = keyed_violations(&[violation], &path).unwrap();

    let filenames: Vec<&str> = keyed
        .iter()
        .map(|entry| entry.key.filename.0.as_str())
        .collect();
    assert_eq!(filenames, ["src/a.py"]);
}

#[test]
fn keys_a_file_outside_the_anchor_with_dot_dot() {
    let tmp = TempDir::new();
    create_dir_all(tmp.path().join("inner")).unwrap();
    let path = tmp.path().join("inner/.noprim.json");
    let violation = violation_at(
        &tmp.path().join("other/a.py").display().to_string(),
        "f.a",
        1,
    );

    let keyed = keyed_violations(&[violation], &path).unwrap();

    assert_eq!(keyed[0].key.filename.0, "../other/a.py");
}

#[test]
fn keys_through_symlinks_to_where_the_file_lives() {
    let tmp = TempDir::new();
    create_dir_all(tmp.path().join("real")).unwrap();
    symlink(tmp.path().join("real"), tmp.path().join("link")).unwrap();
    let path = tmp.path().join(".noprim.json");
    let violation = violation_at(
        &tmp.path().join("link/../real/./a.py").display().to_string(),
        "f.a",
        1,
    );

    let keyed = keyed_violations(&[violation], &path).unwrap();

    // realpath resolves `link` before applying `..`, so this is `<tmp>/real/a.py`.
    assert_eq!(keyed[0].key.filename.0, "real/a.py");
}

#[test]
fn a_baseline_in_a_missing_directory_fails_as_pydantic_does() {
    let tmp = TempDir::new();
    let missing = tmp.path().join("missing");
    let path = missing.join(".noprim.json");

    let failure = keyed_violations(&[], &path).unwrap_err();

    assert_eq!(failure, Failure::Other(not_a_directory(&missing)));
    assert!(
        failure
            .message()
            .starts_with("1 validation error for ExistingDirectory\n")
    );
}

fn report(checked: &[PathBuf], errors: &[&Path]) -> CheckReport {
    CheckReport {
        checked: checked.iter().cloned().map(SourceFile).collect(),
        errors: errors
            .iter()
            .map(|file| FileError {
                filename: Filename(file.display().to_string()),
                line: 1,
                column: 1,
                message: "syntax error: nope".into(),
            })
            .collect(),
        ..CheckReport::default()
    }
}

#[test]
fn keys_relative_to_the_baseline_directory_without_a_repo() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    create_dir_all(tmp.path().join("src")).unwrap();
    let analysed = tmp.path().join("src/a.py");
    write(&analysed, "");

    let prunable = prunable_files(
        &report(&[analysed], &[]),
        slice::from_ref(&tmp.0),
        &Baseline::new(),
        &path,
    )
    .unwrap();

    assert_eq!(names(&prunable), ["src/a.py"]);
}

#[test]
fn a_file_that_would_not_parse_is_not_prunable() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    let broken = tmp.path().join("broken.py");
    write(&broken, "");

    let prunable = prunable_files(
        &report(slice::from_ref(&broken), &[&broken]),
        slice::from_ref(&tmp.0),
        &Baseline::new(),
        &path,
    )
    .unwrap();

    assert!(prunable.is_empty());
}

#[test]
fn an_entry_whose_file_is_gone_is_prunable() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");

    let prunable = prunable_files(
        &report(&[], &[]),
        slice::from_ref(&tmp.0),
        &baseline(&[key_in("deleted.py", "f.a")]),
        &path,
    )
    .unwrap();

    assert_eq!(names(&prunable), ["deleted.py"]);
}

#[test]
fn an_entry_outside_the_run_is_not_prunable() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    create_dir_all(tmp.path().join("inside")).unwrap();

    let prunable = prunable_files(
        &report(&[], &[]),
        &[tmp.path().join("inside")],
        &baseline(&[key_in("outside/deleted.py", "f.a")]),
        &path,
    )
    .unwrap();

    assert!(prunable.is_empty());
}

#[test]
fn an_entry_whose_file_still_exists_but_was_not_walked_is_not_prunable() {
    let tmp = TempDir::new();
    let path = tmp.path().join(".noprim.json");
    write(&tmp.path().join("kept.py"), "");

    let prunable = prunable_files(
        &report(&[], &[]),
        slice::from_ref(&tmp.0),
        &baseline(&[key_in("kept.py", "f.a")]),
        &path,
    )
    .unwrap();

    assert!(prunable.is_empty());
}

// ---------------------------------------------------------------- io: write failures

#[test]
fn writing_where_a_file_blocks_the_mirror_fails_with_python_s_os_error() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();
    write(&path.join("src"), "");

    let result = write_baseline(
        &path,
        &baseline(&[key_in("src/pkg/a.py", "f.a")]),
        Layout::Split,
        &touched(&["src/pkg/a.py"]),
    );

    assert_eq!(
        message(result),
        format!(
            "[Errno 20] Not a directory: '{}'",
            path.join("src/pkg").display()
        )
    );
}

#[test]
fn writing_a_single_file_into_a_missing_directory_fails_with_python_s_os_error() {
    let tmp = TempDir::new();
    let path = tmp.path().join("missing/.noprim.json");

    let result = write_baseline(&path, &Baseline::new(), Layout::Single, &BTreeSet::new());

    assert_eq!(
        message(result),
        format!("[Errno 2] No such file or directory: '{}'", path.display())
    );
}

#[test]
fn paths_print_as_pathlib_spells_them() {
    let tmp = TempDir::new();
    let path = tmp.path().join("baseline");
    create_dir_all(&path).unwrap();
    let spelled = PathBuf::from(format!("{}/./baseline/", tmp.path().display()));

    let result = write_baseline(&spelled, &Baseline::new(), Layout::Single, &BTreeSet::new());

    assert!(message(result).starts_with(&format!("{}: is a directory", path.display())));
}
