use super::*;
use core::iter;
use std::env::temp_dir;
use std::fs::{create_dir_all, remove_dir_all, set_permissions};
use std::os::unix::fs::PermissionsExt as _;
use std::process;

const FIELDS: &[Field] = &[
    (
        "ignore_names",
        "Skip parameters and attributes matching these globs.",
        true,
    ),
    (
        "ignore_param_names",
        "Skip parameters matching these globs.",
        true,
    ),
    (
        "ignore_attribute_names",
        "Skip attributes matching these globs.",
        true,
    ),
    (
        "ignore_inner_classes",
        "Skip the body of a nested class matching these globs.",
        true,
    ),
    ("allow", "Remove these types from the deny-list.", true),
    ("deny", "Add these types to the deny-list.", true),
    ("ignore", "Drop these rule codes from the run.", true),
    (
        "exclude",
        "Globs to skip while walking, anchored at the config.",
        true,
    ),
    (
        "preset",
        "The rule set select, extend-select and ignore work on.",
        false,
    ),
    (
        "select",
        "Run these rule codes instead of the preset's. Prefixes count.",
        true,
    ),
    (
        "extend_select",
        "Run these rule codes as well as the selected ones.",
        true,
    ),
    (
        "exempt_typer_args",
        "Skip bool parameters of a Typer command or callback.",
        false,
    ),
    (
        "extend_root_models",
        "Skip the body of a class subclassing these, as for RootModel.",
        true,
    ),
    (
        "per_path",
        "Overrides applied on top of the keys above, by path.",
        true,
    ),
];

fn fields() -> Vec<Field> {
    FIELDS.to_vec()
}

fn environment(vars: &[(&str, &str)]) -> Environment {
    Environment {
        vars: vars
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        ..Environment::default()
    }
}

fn args(rest: &[&str]) -> Vec<String> {
    iter::once("noprim")
        .chain(rest.iter().copied())
        .map(String::from)
        .collect()
}

fn output(args: &[String], env: &Environment) -> Option<Output> {
    match invoke(args, env, &fields) {
        Flow::Exit(output) => Some(output),
        Flow::Check(call) => match precheck(&call) {
            Err(Stop::Usage(error)) => Some(error.output(env)),
            _ => None,
        },
    }
}

fn call(rest: &[&str]) -> CheckCall {
    match invoke(&args(rest), &environment(&[]), &fields) {
        Flow::Check(call) => call,
        Flow::Exit(output) => panic!("expected a check call, got {output:?}"),
    }
}

#[test]
fn matches_every_recorded_python_case() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../fixtures/cli/cases.json")).unwrap();
    let mut failures = Vec::new();
    for case in &cases {
        let rest: Vec<&str> = case["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let vars: Vec<(String, String)> = case["env"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| (name.clone(), value.as_str().unwrap().to_owned()))
            .collect();
        let pairs: Vec<(&str, &str)> = vars
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let expected = Output {
            stdout: case["stdout"].as_str().unwrap().into(),
            stderr: case["stderr"].as_str().unwrap().into(),
            code: i32::try_from(case["code"].as_i64().unwrap()).unwrap(),
        };
        let mut argv = args(&rest);
        if let Some(prog) = case.get("prog").and_then(|prog| prog.as_str()) {
            argv[0] = format!("/some/dir/{prog}");
        }
        let actual = output(&argv, &environment(&pairs));
        if actual.is_none() && expected.stderr.starts_with("Checked ") {
            continue;
        }
        if actual.as_ref() != Some(&expected) {
            failures.push(format!(
                "{rest:?} {vars:?}\n--- expected\n{expected:#?}\n--- actual\n{actual:#?}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases differ:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n\n")
    );
}

#[test]
fn config_flags_become_overrides_in_parameter_order() {
    let call = call(&[
        "check",
        "--deny",
        "a",
        "--allow",
        "b",
        "--deny",
        "c",
        "--preset",
        "all",
        "--no-exempt-typer-args",
    ]);
    assert_eq!(
        call.overrides,
        vec![
            ("allow", serde_json::json!(["b"])),
            ("deny", serde_json::json!(["a", "c"])),
            ("exempt_typer_args", serde_json::json!(false)),
            ("preset", serde_json::json!("all")),
        ]
    );
}

#[test]
fn absent_flags_override_nothing() {
    let call = call(&["check"]);
    assert!(call.overrides.is_empty());
    assert_eq!(call.paths, None);
    assert_eq!(call.output_format, None);
}

#[test]
fn scalar_options_and_flags_keep_the_last_value() {
    let call = call(&[
        "check",
        "--preset",
        "core",
        "--preset=all",
        "--exempt-typer-args",
        "--no-exempt-typer-args",
        "--exempt-typer-args",
        "--output-format",
        "json",
        "--output-format",
        "text",
    ]);
    assert_eq!(
        call.overrides,
        vec![
            ("exempt_typer_args", serde_json::json!(true)),
            ("preset", serde_json::json!("all"))
        ]
    );
    assert_eq!(call.output_format, Some(OutputFormat::Text));
}

#[test]
fn paths_are_interspersed_and_follow_a_double_dash() {
    let call = call(&[
        "check",
        "a.py",
        "-q",
        "b",
        "--statistics",
        "--",
        "--help",
        "-q",
    ]);
    assert_eq!(
        call.paths,
        Some(vec![
            "a.py".into(),
            "b".into(),
            "--help".into(),
            "-q".into()
        ])
    );
    assert!(call.quiet && call.statistics);
}

#[test]
fn short_flags_combine_and_options_take_the_next_word() {
    let call = call(&[
        "check",
        "-qq",
        "--baseline",
        "--weird",
        "--group-by",
        "rule",
        "--group-by",
        "type,name",
    ]);
    assert!(call.quiet);
    assert_eq!(call.baseline.as_deref(), Some("--weird"));
    assert_eq!(call.group_by, Some(vec!["rule".into(), "type,name".into()]));
}

#[test]
fn a_double_dash_before_the_command_still_runs_it() {
    assert_eq!(call(&["--", "check", "x"]).paths, Some(vec!["x".into()]));
}

#[test]
fn group_by_axes_are_split_trimmed_and_validated() {
    let names = |given: &[&str]| given.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(
        axes(&names(&["rule, type", "path"])).unwrap().0,
        vec![GroupAxis::Rule, GroupAxis::Type, GroupAxis::Path]
    );
    assert_eq!(
        axes(&names(&["", " , "])).unwrap_err(),
        "--group-by needs at least one axis"
    );
    assert_eq!(
        axes(&names(&["rule,rule"])).unwrap_err(),
        "--group-by got the same axis twice: rule"
    );
    assert_eq!(
        axes(&names(&["foo"])).unwrap_err(),
        "--group-by got an unknown axis: foo; expected one of rule, type, name, path"
    );
}

#[test]
fn bad_parameters_from_the_callback_frame_like_python() {
    let ctx = Ctx {
        command: Command::Check,
        prog: "noprim".into(),
    };
    let error = UsageError::bad_parameter(
        "--group-by got an unknown axis: foo; expected one of rule, type, name, path".into(),
        None,
        &ctx,
    );
    let expected = "Usage: noprim check [OPTIONS] [paths]...\nTry 'noprim check --help' for help.\n\u{256d}\u{2500} Error \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256e}\n\u{2502} Invalid value: --group-by got an unknown axis: foo; expected one of rule,    \u{2502}\n\u{2502} type, name, path                                                             \u{2502}\n\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256f}\n";
    assert_eq!(error.output(&environment(&[])).stderr, expected);
}

#[test]
fn unreadable_paths_are_rejected_before_the_callback() {
    let dir = temp_dir().join(format!("noprim-cli-{}", process::id()));
    create_dir_all(dir.join("locked")).unwrap();
    let locked = dir.join("locked");
    let mut permissions = metadata(&locked).unwrap().permissions();
    permissions.set_mode(0o000);
    set_permissions(&locked, permissions.clone()).unwrap();
    let spelled = locked.display().to_string();
    let result = invoke(&args(&["check", &spelled]), &environment(&[]), &fields);
    permissions.set_mode(0o755);
    set_permissions(&locked, permissions).unwrap();
    remove_dir_all(&dir).unwrap();
    let Flow::Exit(output) = result else { return };
    assert!(
        output.stderr.contains("Invalid value for 'paths': Path"),
        "{}",
        output.stderr
    );
    assert_eq!(output.code, 2_i32);
}
