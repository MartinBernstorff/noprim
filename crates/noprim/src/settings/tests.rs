//! Ports of `noprim_core/test_settings.py` and `noprim_io/test_settings.py`, and the
//! oracle corpora `oracle/generate.py` records from the Python implementation.
use super::*;
use crate::model::{Qualname, RuleCode};
use core::sync::atomic::{AtomicUsize, Ordering};
use serde_json::json;
use std::env::temp_dir;
use std::fs::{
    Permissions, canonicalize, create_dir_all, read as read_file, read_to_string, remove_dir_all,
    set_permissions, write as write_file,
};
use std::process::id as process_id;

const ANY: &str = "a.py";

fn doc(value: Json) -> Map<String, Json> {
    let Json::Object(map) = value else {
        panic!("not an object");
    };
    map
}

fn valid(value: Json) -> Settings {
    Settings::validate(&doc(value)).unwrap()
}

fn invalid(value: Json) -> String {
    Settings::validate(&doc(value)).unwrap_err().0
}

fn code(text: &str) -> RuleCode {
    RuleCode(text.into())
}

fn all_rules() -> BTreeSet<RuleCode> {
    [
        "NOPRIM001",
        "NOPRIM002",
        "NOPRIM003",
        "NOPRIM004",
        "NOPRIM005",
        "NOPRIM006",
    ]
    .map(code)
    .into()
}

// ---------------------------------------------------------------- core

#[test]
fn defaults_resolve_to_the_default_deny_list() {
    assert_eq!(
        Settings::default().resolve(ANY).denied,
        default_denied_types()
    );
}

#[test]
fn defaults_resolve_to_every_rule() {
    assert_eq!(Settings::default().resolve(ANY).selection.0, all_rules());
}

#[test]
fn a_preset_is_the_base_selection_and_is_spelled_as_a_string() {
    let selection = valid(json!({"preset": "core"})).resolve(ANY).selection.0;
    assert_eq!(
        selection,
        ["NOPRIM001", "NOPRIM002", "NOPRIM003"].map(code).into()
    );
}

#[test]
fn a_preset_that_names_nothing_is_rejected() {
    assert!(invalid(json!({"preset": "pedantic"})).contains("Input should be 'core' or 'all'"));
}

#[test]
fn select_narrows_the_rules_that_run() {
    let selection = valid(json!({"select": ["NOPRIM007"]}))
        .resolve(ANY)
        .selection;
    assert!(selection.contains(&code("NOPRIM007")));
    assert!(!selection.contains(&code("NOPRIM001")));
}

#[test]
fn ignore_subtracts_from_the_rules_that_run() {
    let selection = valid(json!({"ignore": ["NOPRIM002"]}))
        .resolve(ANY)
        .selection;
    assert!(!selection.contains(&code("NOPRIM002")));
    assert!(selection.contains(&code("NOPRIM001")));
}

#[test]
fn a_selector_that_names_no_rule_is_rejected() {
    assert!(
        invalid(json!({"select": ["NOPRIM999"]}))
            .contains("Value error, no rule matches: NOPRIM999")
    );
}

#[test]
fn deny_adds_and_allow_removes() {
    assert!(
        valid(json!({"deny": ["Enum"]}))
            .resolve(ANY)
            .denied
            .0
            .contains("Enum")
    );
    assert!(
        !valid(json!({"allow": ["str"]}))
            .resolve(ANY)
            .denied
            .0
            .contains("str")
    );
}

fn lenient_on(paths: &[&str]) -> Json {
    json!({"per-path": [{"paths": paths, "allow": ["str"]}]})
}

fn str_denied(settings: &Settings, path: &str) -> bool {
    settings.resolve(path).denied.0.contains("str")
}

#[test]
fn an_override_applies_only_to_paths_it_matches() {
    let settings = valid(lenient_on(&["test_infra/**"]));
    assert!(!str_denied(&settings, "test_infra/a.py"));
    assert!(str_denied(&settings, "domain/a.py"));
}

#[test]
fn one_override_can_list_several_patterns() {
    assert!(!str_denied(
        &valid(lenient_on(&["test_infra/**", "django_app/**"])),
        "django_app/a.py"
    ));
}

#[test]
fn a_bare_pattern_matches_at_any_depth() {
    assert!(!str_denied(
        &valid(lenient_on(&["test_*.py"])),
        "a/b/test_c.py"
    ));
}

#[test]
fn a_leading_bang_re_includes_a_pattern() {
    let settings = valid(lenient_on(&["**/*.py", "!src/**"]));
    assert!(!str_denied(&settings, "legacy/a.py"));
    assert!(str_denied(&settings, "src/a.py"));
}

#[test]
fn an_empty_path_matches_no_override() {
    assert!(str_denied(&valid(lenient_on(&["**"])), ""));
}

#[test]
fn every_matching_override_contributes() {
    let settings = valid(json!({"per-path": [
        {"paths": ["domain/**"], "deny": ["Enum"]},
        {"paths": ["**/*.py"], "deny": ["Flag"]},
    ]}));
    let denied = settings.resolve("domain/a.py").denied.0;
    assert!(denied.contains("Enum") && denied.contains("Flag"));
}

#[test]
fn an_override_can_relax_a_top_level_deny() {
    let settings =
        valid(json!({"deny": ["Enum"], "per-path": [{"paths": ["legacy/**"], "allow": ["Enum"]}]}));
    assert!(!settings.resolve("legacy/a.py").denied.0.contains("Enum"));
    assert!(settings.resolve("domain/a.py").denied.0.contains("Enum"));
}

fn qualname(name: &str) -> Qualname {
    Qualname(name.into())
}

#[test]
fn ignore_names_fills_both_surfaces() {
    let resolved = valid(json!({"ignore_names": ["value"]})).resolve(ANY);
    assert!(resolved.ignored_parameter_names.matches(&qualname("value")));
    assert!(resolved.ignored_attribute_names.matches(&qualname("value")));
}

#[test]
fn each_surface_keeps_its_own_names() {
    let resolved =
        valid(json!({"ignore-param-names": ["value"], "ignore-attribute-names": ["size"]}))
            .resolve(ANY);
    assert!(resolved.ignored_parameter_names.matches(&qualname("value")));
    assert!(!resolved.ignored_parameter_names.matches(&qualname("size")));
    assert!(resolved.ignored_attribute_names.matches(&qualname("size")));
    assert!(!resolved.ignored_attribute_names.matches(&qualname("value")));
}

#[test]
fn an_override_ignores_names_for_the_paths_it_matches() {
    for key in ["ignore_param_names", "ignore_names"] {
        let settings = valid(json!({"per-path": [{"paths": ["django_app/**"], key: ["name"]}]}));
        assert!(
            settings
                .resolve("django_app/a.py")
                .ignored_parameter_names
                .matches(&qualname("name"))
        );
        assert!(
            !settings
                .resolve("domain/a.py")
                .ignored_parameter_names
                .matches(&qualname("name"))
        );
    }
}

#[test]
fn inner_class_names_are_their_own_key() {
    assert!(
        !valid(json!({"ignore_names": ["Meta"]}))
            .resolve(ANY)
            .ignored_inner_classes
            .matches(&qualname("Meta"))
    );
    assert!(
        valid(json!({"ignore_inner_classes": ["Meta"]}))
            .resolve(ANY)
            .ignored_inner_classes
            .matches(&qualname("Meta"))
    );
}

#[test]
fn an_override_ignores_inner_classes_for_the_paths_it_matches() {
    let settings = valid(
        json!({"per-path": [{"paths": ["django_app/**"], "ignore_inner_classes": ["Meta"]}]}),
    );
    assert!(
        settings
            .resolve("django_app/a.py")
            .ignored_inner_classes
            .matches(&qualname("Meta"))
    );
    assert!(
        !settings
            .resolve("domain/a.py")
            .ignored_inner_classes
            .matches(&qualname("Meta"))
    );
}

#[test]
fn an_override_can_re_include_a_name_the_top_level_ignored() {
    let settings = valid(json!({
        "ignore_param_names": ["value"],
        "per-path": [{"paths": ["domain/**"], "ignore_param_names": ["!value"]}],
    }));
    assert!(
        !settings
            .resolve("domain/a.py")
            .ignored_parameter_names
            .matches(&qualname("value"))
    );
    assert!(
        settings
            .resolve("django_app/a.py")
            .ignored_parameter_names
            .matches(&qualname("value"))
    );
}

#[test]
fn an_override_can_ignore_a_rule_for_the_paths_it_matches() {
    let settings = valid(json!({"per-path": [{"paths": ["test_*.py"], "ignore": ["NOPRIM002"]}]}));
    assert!(
        !settings
            .resolve("test_a.py")
            .selection
            .contains(&code("NOPRIM002"))
    );
    assert!(
        settings
            .resolve("a.py")
            .selection
            .contains(&code("NOPRIM002"))
    );
}

#[test]
fn every_matching_override_contributes_its_ignores() {
    let settings = valid(json!({"per-path": [
        {"paths": ["domain/**"], "ignore": ["NOPRIM002"]},
        {"paths": ["**/*.py"], "ignore": ["NOPRIM003"]},
    ]}));
    let running = settings.resolve("domain/a.py").selection;
    assert!(!running.contains(&code("NOPRIM002")) && !running.contains(&code("NOPRIM003")));
}

#[test]
fn an_override_may_ignore_a_rule_the_top_level_did_not_select() {
    let settings = valid(
        json!({"select": ["NOPRIM001"], "per-path": [{"paths": ["legacy/**"], "ignore": ["NOPRIM002"]}]}),
    );
    assert!(
        settings
            .resolve("legacy/a.py")
            .selection
            .contains(&code("NOPRIM001"))
    );
}

#[test]
fn per_path_complaints_name_their_patterns() {
    assert!(
        invalid(json!({"per-path": [{"paths": ["legacy/**"], "ignore": ["NOPRIM999"]}]}))
            .contains("no rule matches: NOPRIM999 (per-path entry for legacy/**)")
    );
    assert!(invalid(json!({"per-path": [{"paths": ["legacy/**", "vendor/**"], "allow": ["Enum"]}]}))
        .contains("allow of a name that is not on the deny-list: Enum (per-path entry for legacy/**, vendor/**)"));
    assert!(
        invalid(json!({"per-path": [{"paths": ["legacy/**"], "allow": ["str"], "deny": ["str"]}]}))
            .contains("both allowed and denied: str (per-path")
    );
}

#[test]
fn an_override_may_allow_a_name_the_top_level_denied() {
    let settings =
        valid(json!({"deny": ["Enum"], "per-path": [{"paths": ["legacy/**"], "allow": ["Enum"]}]}));
    assert_eq!(settings.deny, vec!["Enum".to_owned()]);
}

#[test]
fn multi_word_keys_are_spelled_with_a_dash() {
    assert!(!str_denied(
        &valid(json!({"per-path": [{"paths": ["legacy/**"], "allow": ["str"]}]})),
        "legacy/a.py"
    ));
}

#[test]
fn exclude_is_carried_through() {
    assert_eq!(
        valid(json!({"exclude": ["build/**"]})).exclude,
        vec!["build/**".to_owned()]
    );
}

#[test]
fn an_unrecognised_key_is_rejected() {
    assert!(invalid(json!({"denied": ["str"]})).contains("Extra inputs are not permitted"));
    assert!(
        invalid(json!({"per-path": [{"path": ["a/**"]}]}))
            .contains("Extra inputs are not permitted")
    );
}

#[test]
fn name_checks_reject_what_python_rejects() {
    assert!(
        invalid(json!({"allow": ["str"], "deny": ["str"]}))
            .contains("both allowed and denied: str")
    );
    for key in ["allow", "deny"] {
        assert!(
            invalid(json!({key: [""]}))
                .contains("allow and deny need a type name; got an empty one")
        );
    }
    assert!(
        invalid(json!({"allow": ["Enum"]}))
            .contains("allow of a name that is not on the deny-list: Enum")
    );
}

#[test]
fn typer_arguments_and_root_models() {
    assert!(!Settings::default().resolve(ANY).exempt_typer_args);
    assert!(
        valid(json!({"exempt-typer-args": true}))
            .resolve(ANY)
            .exempt_typer_args
    );
    assert!(
        Settings::default()
            .resolve(ANY)
            .extend_root_models
            .is_empty()
    );
    assert_eq!(
        valid(json!({"extend-root-models": ["FrozenRootModel"]}))
            .resolve(ANY)
            .extend_root_models,
        vec!["FrozenRootModel".to_owned()]
    );
}

#[test]
fn dump_round_trips_through_validate() {
    let settings = valid(json!({
        "select": ["NOPRIM001"], "preset": "core", "exempt-typer-args": true,
        "per-path": [{"paths": ["a/**"], "allow": ["int"], "ignore": ["NOPRIM002"]}],
    }));
    assert_eq!(Settings::validate(&settings.dump()).unwrap(), settings);
    assert_eq!(
        Settings::validate(&Settings::default().dump()).unwrap(),
        Settings::default()
    );
}

#[test]
fn fields_follow_declaration_order() {
    let fields = Settings::fields();
    assert_eq!(fields.len(), 14);
    assert_eq!(
        fields[0],
        (
            "ignore_names",
            "Skip parameters and attributes matching these globs.",
            true
        )
    );
    assert_eq!(
        fields[8],
        (
            "preset",
            "The rule set select, extend-select and ignore work on.",
            false
        )
    );
    assert!(fields[9].2);
    assert_eq!(
        fields[11],
        (
            "exempt_typer_args",
            "Skip bool parameters of a Typer command or callback.",
            false
        )
    );
    assert_eq!(fields[13].0, "per_path");
}

// ---------------------------------------------------------------- io

static COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = temp_dir().join(format!("noprim-settings-{}-{n}", process_id()));
        // Left over from an earlier run, if anything.
        remove_dir_all(&path).unwrap_or_default();
        create_dir_all(&path).unwrap();
        Self(canonicalize(&path).unwrap())
    }

    fn repo(self) -> Self {
        create_dir_all(self.0.join(".git")).unwrap();
        self
    }

    fn write(&self, relative: &str, body: &str) {
        write_file(self.0.join(relative), body).unwrap();
    }

    fn under(&self, part: &str) -> PathBuf {
        let nested = self.0.join(part);
        create_dir_all(&nested).unwrap();
        nested
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a leftover temp directory is harmless.
        remove_dir_all(&self.0).unwrap_or_default();
    }
}

const DENY_ENUM: &str = "deny = [\"Enum\"]\n";

fn denied(directory: &Path) -> BTreeSet<String> {
    load_settings(directory)
        .unwrap()
        .settings
        .resolve("a.py")
        .denied
        .0
}

#[test]
fn no_config_anywhere_leaves_the_defaults_alone() {
    let root = TempDir::new().repo();
    assert_eq!(denied(&root.0), default_denied_types().0);
    assert_eq!(load_settings(&root.0).unwrap().anchor, None);
}

#[test]
fn a_noprim_toml_beside_the_code_is_used() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    assert!(denied(&root.0).contains("Enum"));
}

#[test]
fn a_pyproject_tool_table_is_used() {
    let root = TempDir::new().repo();
    root.write("pyproject.toml", "[tool.noprim]\ndeny = [\"Enum\"]\n");
    assert!(denied(&root.0).contains("Enum"));
}

#[test]
fn a_config_in_an_ancestor_is_found() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    assert!(denied(&root.under("packages/app")).contains("Enum"));
}

#[test]
fn the_nearest_config_wins() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    let nested = root.under("app");
    write_file(nested.join("noprim.toml"), "deny = [\"Flag\"]\n").unwrap();
    let names = denied(&nested);
    assert!(names.contains("Flag") && !names.contains("Enum"));
}

#[test]
fn a_pyproject_without_the_table_does_not_stop_the_walk() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    let nested = root.under("app");
    write_file(nested.join("pyproject.toml"), "[project]\nname = \"app\"\n").unwrap();
    assert!(denied(&nested).contains("Enum"));
}

#[test]
fn noprim_toml_wins_over_a_sibling_pyproject() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    root.write("pyproject.toml", "[tool.noprim]\ndeny = [\"Flag\"]\n");
    let names = denied(&root.0);
    assert!(names.contains("Enum") && !names.contains("Flag"));
}

#[test]
fn the_walk_stops_at_the_repo_root() {
    let root = TempDir::new();
    root.write("noprim.toml", DENY_ENUM);
    let inner = root.under("vendored");
    create_dir_all(inner.join(".git")).unwrap();
    assert!(!denied(&inner).contains("Enum"));
}

#[test]
fn without_a_repo_only_the_starting_directory_is_read() {
    let root = TempDir::new();
    root.write("noprim.toml", DENY_ENUM);
    assert!(!denied(&root.under("app")).contains("Enum"));
    assert!(denied(&root.0).contains("Enum"));
}

#[test]
fn globs_are_anchored_at_the_directory_holding_the_config() {
    let root = TempDir::new().repo();
    root.write(
        "noprim.toml",
        "[[per-path]]\npaths = [\"legacy/**\"]\nallow = [\"str\"]\n",
    );
    let nested = root.under("legacy");
    let loaded = load_settings(&nested).unwrap();
    assert_eq!(loaded.anchor.as_deref(), Some(root.0.as_path()));
    let file = SourceFile(nested.join("a.py"));
    assert!(!loaded.for_file(&file).denied.0.contains("str"));
    assert!(
        loaded
            .for_file(&SourceFile(root.0.join("a.py")))
            .denied
            .0
            .contains("str")
    );
    // A file outside the anchor matches no override.
    assert_eq!(
        loaded.relative(&SourceFile(PathBuf::from("/elsewhere/legacy/a.py"))),
        ""
    );
}

#[test]
fn an_override_matches_the_same_file_named_two_ways() {
    let root = TempDir::new().repo();
    root.write(
        "noprim.toml",
        "[[per-path]]\npaths = [\"test_infra/**\"]\nallow = [\"str\"]\n",
    );
    let area = root.under("test_infra");
    write_file(area.join("a.py"), "").unwrap();
    let loaded = load_settings(&root.0).unwrap();
    let dotted = SourceFile(area.join("../test_infra/./a.py"));
    assert_eq!(loaded.relative(&dotted), "test_infra/a.py");
}

#[test]
fn a_broken_sibling_pyproject_is_not_read() {
    let root = TempDir::new().repo();
    root.write("noprim.toml", DENY_ENUM);
    root.write("pyproject.toml", "deny = [\n");
    assert!(denied(&root.0).contains("Enum"));
}

#[test]
fn a_broken_pyproject_is_reported() {
    let root = TempDir::new().repo();
    root.write("pyproject.toml", "deny = [\n");
    assert_eq!(
        load_settings(&root.0).unwrap_err().0,
        "Invalid value (at end of document)"
    );
}

#[test]
fn an_unreadable_config_is_an_os_error() {
    use std::os::unix::fs::PermissionsExt as _;
    let root = TempDir::new().repo();
    root.write("pyproject.toml", "[tool.noprim]\n");
    let file = root.0.join("pyproject.toml");
    set_permissions(&file, Permissions::from_mode(0o000)).unwrap();
    if read_file(&file).is_ok() {
        return; // Running as root: permissions are not enforced.
    }
    assert_eq!(
        load_settings(&root.0).unwrap_err().0,
        format!("[Errno 13] Permission denied: '{}'", file.display())
    );
}

// ---------------------------------------------------------------- oracle corpora

/// The oracle corpus `oracle/<name>.json`.
fn corpus(name: &str) -> Vec<Json> {
    let path = format!(
        "{}/src/settings/oracle/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = read_to_string(path).unwrap();
    let Json::Array(items) = serde_json::from_str(&text).unwrap() else {
        panic!("corpus is a list");
    };
    items
}

fn dump_json(settings: &Settings) -> Json {
    Json::Object(settings.dump())
}

fn report(name: &str, failures: &[String], total: usize) {
    if !failures.is_empty() {
        let shown: Vec<&String> = failures.iter().take(15).collect();
        panic!(
            "{name}: {} of {total} differ:\n{}",
            failures.len(),
            shown
                .iter()
                .map(|failure| failure.as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        );
    }
}

#[test]
fn gitignore_matches_pathspec() {
    let cases = corpus("gitignore");
    let mut failures = Vec::new();
    let mut checked = 0;
    for case in &cases {
        let lines: Vec<String> = case["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap().to_owned())
            .collect();
        let spec = PathSpec::try_from_lines(&lines);
        if case.get("error").is_some() {
            checked += 1;
            if spec.is_ok() {
                failures.push(format!("{lines:?}: expected {}", case["error"]));
            }
            continue;
        }
        let matcher = match spec {
            Ok(matcher) => matcher,
            Err(error) => {
                failures.push(format!("{lines:?}: unexpected {error:?}"));
                continue;
            }
        };
        for pair in case["matches"].as_array().unwrap() {
            checked += 1;
            let path = pair[0].as_str().unwrap();
            let expected = pair[1].as_bool().unwrap();
            if matcher.match_file(path) != expected {
                failures.push(format!("{lines:?} on {path:?}: expected {expected}"));
            }
        }
    }
    report("gitignore", &failures, checked);
}

#[test]
fn toml_and_validation_match_python() {
    let cases = corpus("toml");
    let mut failures = Vec::new();
    for case in &cases {
        let text = case["text"].as_str().unwrap();
        let parsed = toml::loads(text);
        if let Some(expected) = case.get("toml_error") {
            match parsed {
                Err(actual) if Json::String(actual.clone()) == *expected => {}
                other => failures.push(format!("{text:?}\n  expected {expected}\n  got {other:?}")),
            }
            continue;
        }
        let value = match parsed {
            Ok(value) => value,
            Err(error) => {
                failures.push(format!("{text:?}\n  unexpected {error}"));
                continue;
            }
        };
        if value.repr() != case["repr"].as_str().unwrap() {
            failures.push(format!(
                "{text:?}\n  repr {}\n  got  {}",
                case["repr"],
                value.repr()
            ));
            continue;
        }
        match (Settings::validate_py(&value), case.get("error")) {
            (Err(actual), Some(expected)) if expected.as_str() == Some(actual.0.as_str()) => {}
            (Ok(settings), None) if dump_json(&settings) == case["dump"] => {}
            (actual, _) => failures.push(format!(
                "{text:?}\n  expected {}\n  got {}",
                case.get("error").map_or_else(
                    || case["dump"].to_string(),
                    |error| error.as_str().unwrap().to_owned()
                ),
                match actual {
                    Ok(settings) => dump_json(&settings).to_string(),
                    Err(error) => error.0,
                }
            )),
        }
    }
    report("toml", &failures, cases.len());
}

#[test]
fn loading_files_matches_python() {
    let cases = corpus("files");
    let mut failures = Vec::new();
    for case in &cases {
        let root = TempDir::new().repo();
        let name = case["name"].as_str().unwrap();
        let text = case["text"].as_str().unwrap();
        root.write(name, text);
        let actual = load_settings(&root.0);
        let root_text = root.0.display().to_string();
        let matched = match (&actual, case.get("error"), case.get("crash")) {
            (Err(_), _, Some(_)) => true,
            (Err(error), Some(expected), None) => {
                error.0.replace(&root_text, "<ROOT>") == expected.as_str().unwrap()
            }
            (Ok(loaded), None, None) => {
                dump_json(&loaded.settings) == case["dump"]
                    && loaded.anchor.is_some() == case["anchored"].as_bool().unwrap()
            }
            _ => false,
        };
        if !matched {
            failures.push(format!(
                "{name} {text:?}\n  expected {case}\n  got {actual:?}"
            ));
        }
    }
    report("files", &failures, cases.len());
}

#[test]
fn overrides_match_python() {
    let cases = corpus("overrides");
    let mut failures = Vec::new();
    for case in &cases {
        let base_text = case["base"].as_str().unwrap();
        let base = Settings::validate_py(&toml::loads(base_text).unwrap()).unwrap();
        let overrides = doc(case["overrides"].clone());
        let actual = base.overridden(&overrides);
        let matched = match (&actual, case.get("error")) {
            (Err(error), Some(expected)) => expected.as_str() == Some(error.0.as_str()),
            (Ok(settings), None) => dump_json(settings) == case["dump"],
            _ => false,
        };
        if !matched {
            failures.push(format!(
                "{base_text:?} | {overrides:?}\n  expected {case}\n  got {actual:?}"
            ));
        }
    }
    report("overrides", &failures, cases.len());
}
