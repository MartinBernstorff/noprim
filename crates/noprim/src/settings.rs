//! OWNER: agent C. Port of `noprim_core.settings` and `noprim_io.settings`, including
//! pydantic's validation-error text and tomllib's decode-error text.
mod printable;
pub mod pyrepr;
pub mod toml;
mod validate;

use crate::gitignore::PathSpec;
use crate::model::{
    default_denied_types, default_top_types, CheckConfig, NamePatterns, NameSet, Preset, Selector,
    SourceFile,
};
use crate::paths::{ancestry, relative_to, repo_root, resolve};
use pyrepr::{str_repr, PyValue};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use validate::{LineError, Value};

/// One `[[per-path]]` entry (`PathOverride`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PathOverride {
    pub ignore_names: Vec<String>,
    pub ignore_param_names: Vec<String>,
    pub ignore_attribute_names: Vec<String>,
    pub ignore_inner_classes: Vec<String>,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub ignore: Vec<Selector>,
    pub paths: Vec<String>,
}

/// Validated settings (`noprim_core.settings.Settings`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub ignore_names: Vec<String>,
    pub ignore_param_names: Vec<String>,
    pub ignore_attribute_names: Vec<String>,
    pub ignore_inner_classes: Vec<String>,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub ignore: Vec<Selector>,
    pub exclude: Vec<String>,
    pub preset: Preset,
    /// None, not empty: unset means the preset's rules.
    pub select: Option<Vec<Selector>>,
    pub extend_select: Vec<Selector>,
    pub exempt_typer_args: bool,
    pub extend_root_models: Vec<String>,
    pub per_path: Vec<PathOverride>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            ignore_names: Vec::new(),
            ignore_param_names: Vec::new(),
            ignore_attribute_names: Vec::new(),
            ignore_inner_classes: Vec::new(),
            allow: Vec::new(),
            deny: Vec::new(),
            ignore: Vec::new(),
            exclude: Vec::new(),
            preset: Preset::All,
            select: None,
            extend_select: Vec::new(),
            exempt_typer_args: false,
            extend_root_models: Vec::new(),
            per_path: Vec::new(),
        }
    }
}

/// `str(error)` of whatever `_settings` in main.py catches (OSError, TOMLDecodeError,
/// ValidationError), byte for byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsError(pub String);

const DESCRIPTIONS: [(&str, &str); 15] = [
    (
        "ignore_names",
        "Skip parameters and attributes matching these globs.",
    ),
    (
        "ignore_param_names",
        "Skip parameters matching these globs.",
    ),
    (
        "ignore_attribute_names",
        "Skip attributes matching these globs.",
    ),
    (
        "ignore_inner_classes",
        "Skip the body of a nested class matching these globs.",
    ),
    ("allow", "Remove these types from the deny-list."),
    ("deny", "Add these types to the deny-list."),
    ("ignore", "Drop these rule codes from the run."),
    (
        "exclude",
        "Globs to skip while walking, anchored at the config.",
    ),
    (
        "preset",
        "The rule set select, extend-select and ignore work on.",
    ),
    (
        "select",
        "Run these rule codes instead of the preset's. Prefixes count.",
    ),
    (
        "extend_select",
        "Run these rule codes as well as the selected ones.",
    ),
    (
        "exempt_typer_args",
        "Skip bool parameters of a Typer command or callback.",
    ),
    (
        "extend_root_models",
        "Skip the body of a class subclassing these, as for RootModel.",
    ),
    (
        "per_path",
        "Overrides applied on top of the keys above, by path.",
    ),
    // PathOverride's own field.
    ("paths", "Globs the entry applies to. Gitignore syntax."),
];

fn strings(value: Value) -> Vec<String> {
    match value {
        Value::Strings(items) => items,
        _ => Vec::new(),
    }
}

fn override_from(values: Vec<(&'static str, Value)>) -> PathOverride {
    let mut entry = PathOverride::default();
    for (name, value) in values {
        match name {
            "ignore_names" => entry.ignore_names = strings(value),
            "ignore_param_names" => entry.ignore_param_names = strings(value),
            "ignore_attribute_names" => entry.ignore_attribute_names = strings(value),
            "ignore_inner_classes" => entry.ignore_inner_classes = strings(value),
            "allow" => entry.allow = strings(value),
            "deny" => entry.deny = strings(value),
            "ignore" => entry.ignore = validate::selectors(&strings(value)),
            "paths" => entry.paths = strings(value),
            other => unreachable!("no PathOverride field {other}"),
        }
    }
    entry
}

fn json_to_py(value: &serde_json::Value) -> PyValue {
    match value {
        serde_json::Value::Null => PyValue::None,
        serde_json::Value::Bool(verdict) => PyValue::Bool(*verdict),
        serde_json::Value::Number(number) => {
            if number.is_i64() || number.is_u64() {
                PyValue::Int(number.to_string())
            } else {
                PyValue::Float(number.as_f64().unwrap_or(f64::NAN))
            }
        }
        serde_json::Value::String(text) => PyValue::Str(text.clone()),
        serde_json::Value::Array(items) => PyValue::List(items.iter().map(json_to_py).collect()),
        serde_json::Value::Object(map) => PyValue::Dict(
            map.iter()
                .map(|(k, v)| (k.clone(), json_to_py(v)))
                .collect(),
        ),
    }
}

fn py_strings(items: &[String], tuple: bool) -> PyValue {
    let items = items.iter().cloned().map(PyValue::Str).collect();
    if tuple {
        PyValue::Tuple(items)
    } else {
        PyValue::List(items)
    }
}

fn selector_names(selectors: &[Selector]) -> Vec<String> {
    selectors
        .iter()
        .map(|selector| selector.0.clone())
        .collect()
}

fn py_to_json(value: &PyValue) -> serde_json::Value {
    match value {
        PyValue::None => serde_json::Value::Null,
        PyValue::Bool(verdict) => serde_json::Value::Bool(*verdict),
        PyValue::Str(text) => serde_json::Value::String(text.clone()),
        PyValue::Preset(preset) => serde_json::Value::String(preset.as_str().to_string()),
        PyValue::List(items) | PyValue::Tuple(items) => {
            serde_json::Value::Array(items.iter().map(py_to_json).collect())
        }
        PyValue::Dict(entries) => serde_json::Value::Object(
            entries
                .iter()
                .map(|(k, v)| (k.clone(), py_to_json(v)))
                .collect(),
        ),
        other => unreachable!("a dump holds no {}", other.type_name()),
    }
}

fn names_message(prefix: &str, names: &[String]) -> String {
    format!("{prefix}{}", names.join(", "))
}

/// `_validated`: the checks on one allow/deny pair, against the deny-list they adjust.
fn validated_names(
    allow: &[String],
    deny: &[String],
    denied: &BTreeSet<String>,
) -> Result<(), String> {
    if allow.iter().chain(deny).any(|name| name.is_empty()) {
        return Err("allow and deny need a type name; got an empty one".into());
    }
    let allowed: BTreeSet<&String> = allow.iter().collect();
    let denied_here: BTreeSet<&String> = deny.iter().collect();
    let conflicting: Vec<String> = allowed
        .intersection(&denied_here)
        .map(|s| s.to_string())
        .collect();
    if !conflicting.is_empty() {
        return Err(names_message("both allowed and denied: ", &conflicting));
    }
    let top = default_top_types().0;
    let governed: Vec<String> = allowed
        .iter()
        .filter(|name| top.contains(**name))
        .map(|s| s.to_string())
        .collect();
    if !governed.is_empty() {
        return Err(format!(
            "allow of a type governed by the top-type rules: {}. Deselect them instead; those rules are all or nothing.",
            governed.join(", ")
        ));
    }
    let unknown: Vec<String> = allowed
        .iter()
        .filter(|name| !denied.contains(**name))
        .map(|s| s.to_string())
        .collect();
    if !unknown.is_empty() {
        return Err(names_message(
            "allow of a name that is not on the deny-list: ",
            &unknown,
        ));
    }
    Ok(())
}

fn adjusted(denied: &BTreeSet<String>, allow: &[String], deny: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = denied
        .iter()
        .filter(|name| !allow.contains(name))
        .cloned()
        .collect();
    out.extend(deny.iter().cloned());
    out
}

fn joined(first: &[String], second: &[String]) -> Vec<String> {
    first.iter().chain(second).cloned().collect()
}

impl PathOverride {
    /// `PathOverride.matches`: an empty path lies outside the anchored tree.
    pub fn matches(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        PathSpec::from_lines(&self.paths).match_file(path)
    }

    fn dump_py(&self, python: bool) -> PyValue {
        PyValue::Dict(vec![
            (
                "ignore_names".into(),
                py_strings(&self.ignore_names, python),
            ),
            (
                "ignore_param_names".into(),
                py_strings(&self.ignore_param_names, python),
            ),
            (
                "ignore_attribute_names".into(),
                py_strings(&self.ignore_attribute_names, python),
            ),
            (
                "ignore_inner_classes".into(),
                py_strings(&self.ignore_inner_classes, python),
            ),
            ("allow".into(), py_strings(&self.allow, python)),
            ("deny".into(), py_strings(&self.deny, python)),
            (
                "ignore".into(),
                py_strings(&selector_names(&self.ignore), python),
            ),
            ("paths".into(), py_strings(&self.paths, python)),
        ])
    }
}

impl Settings {
    /// `Settings.model_validate(document)`: keys may be aliases (`extend-select`) or
    /// field names (`extend_select`), as `populate_by_name=True` allows.
    pub fn validate(
        document: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Settings, SettingsError> {
        let input = PyValue::Dict(
            document
                .iter()
                .map(|(k, v)| (k.clone(), json_to_py(v)))
                .collect(),
        );
        Settings::validate_py(&input)
    }

    /// `Settings.model_validate` over a Python value; the input must be a dict.
    pub fn validate_py(input: &PyValue) -> Result<Settings, SettingsError> {
        let mut errors = Vec::new();
        let values = validate::model(validate::settings_fields(), input, &[], &mut errors);
        if !errors.is_empty() {
            return Err(SettingsError(validate::render("Settings", &errors)));
        }
        let mut settings = Settings::default();
        for (name, value) in values {
            if matches!(value, Value::Default) {
                continue;
            }
            match name {
                "ignore_names" => settings.ignore_names = strings(value),
                "ignore_param_names" => settings.ignore_param_names = strings(value),
                "ignore_attribute_names" => settings.ignore_attribute_names = strings(value),
                "ignore_inner_classes" => settings.ignore_inner_classes = strings(value),
                "allow" => settings.allow = strings(value),
                "deny" => settings.deny = strings(value),
                "ignore" => settings.ignore = validate::selectors(&strings(value)),
                "exclude" => settings.exclude = strings(value),
                "preset" => {
                    if let Value::Preset(preset) = value {
                        settings.preset = preset;
                    }
                }
                "select" => {
                    if let Value::OptionalStrings(select) = value {
                        settings.select = select.map(|names| validate::selectors(&names));
                    }
                }
                "extend_select" => settings.extend_select = validate::selectors(&strings(value)),
                "exempt_typer_args" => {
                    if let Value::Bool(verdict) = value {
                        settings.exempt_typer_args = verdict;
                    }
                }
                "extend_root_models" => settings.extend_root_models = strings(value),
                "per_path" => {
                    if let Value::Overrides(entries) = value {
                        settings.per_path = entries.into_iter().map(override_from).collect();
                    }
                }
                other => unreachable!("no Settings field {other}"),
            }
        }
        match settings.coherence() {
            Ok(()) => Ok(settings),
            Err(message) => Err(SettingsError(validate::render(
                "Settings",
                &[LineError {
                    loc: Vec::new(),
                    msg: format!("Value error, {message}"),
                    kind: "value_error",
                    input: input.clone(),
                }],
            ))),
        }
    }

    /// `_names_are_coherent`, the after-validator.
    fn coherence(&self) -> Result<(), String> {
        self.selection(&[])?;
        validated_names(&self.allow, &self.deny, &default_denied_types().0)?;
        let top_level = self.top_level();
        for entry in &self.per_path {
            validated_names(&entry.allow, &entry.deny, &top_level)
                .and_then(|()| crate::rules::validate_selectors(&entry.ignore))
                .map_err(|cause| {
                    format!("{cause} (per-path entry for {})", entry.paths.join(", "))
                })?;
        }
        Ok(())
    }

    fn selection(&self, extra_ignores: &[Selector]) -> Result<crate::model::Selection, String> {
        let ignore: Vec<Selector> = self.ignore.iter().chain(extra_ignores).cloned().collect();
        crate::rules::selection(
            self.preset,
            self.select.as_deref(),
            &self.extend_select,
            &ignore,
        )
    }

    fn top_level(&self) -> BTreeSet<String> {
        adjusted(&default_denied_types().0, &self.allow, &self.deny)
    }

    /// `Settings.model_dump()`: keyed by field name, in declaration order.
    pub fn dump(&self) -> serde_json::Map<String, serde_json::Value> {
        match py_to_json(&self.dump_py(false)) {
            serde_json::Value::Object(map) => map,
            _ => unreachable!("a dump is a dict"),
        }
    }

    /// `model_dump()` as Python holds it (`python = true`: tuples and a `Preset`
    /// member), or JSON-shaped (lists and a string).
    fn dump_py(&self, python: bool) -> PyValue {
        let preset = if python {
            PyValue::Preset(self.preset)
        } else {
            PyValue::Str(self.preset.as_str().to_string())
        };
        let select = match &self.select {
            None => PyValue::None,
            Some(select) => py_strings(&selector_names(select), python),
        };
        let per_path: Vec<PyValue> = self
            .per_path
            .iter()
            .map(|entry| entry.dump_py(python))
            .collect();
        PyValue::Dict(vec![
            (
                "ignore_names".into(),
                py_strings(&self.ignore_names, python),
            ),
            (
                "ignore_param_names".into(),
                py_strings(&self.ignore_param_names, python),
            ),
            (
                "ignore_attribute_names".into(),
                py_strings(&self.ignore_attribute_names, python),
            ),
            (
                "ignore_inner_classes".into(),
                py_strings(&self.ignore_inner_classes, python),
            ),
            ("allow".into(), py_strings(&self.allow, python)),
            ("deny".into(), py_strings(&self.deny, python)),
            (
                "ignore".into(),
                py_strings(&selector_names(&self.ignore), python),
            ),
            ("exclude".into(), py_strings(&self.exclude, python)),
            ("preset".into(), preset),
            ("select".into(), select),
            (
                "extend_select".into(),
                py_strings(&selector_names(&self.extend_select), python),
            ),
            (
                "exempt_typer_args".into(),
                PyValue::Bool(self.exempt_typer_args),
            ),
            (
                "extend_root_models".into(),
                py_strings(&self.extend_root_models, python),
            ),
            (
                "per_path".into(),
                if python {
                    PyValue::Tuple(per_path)
                } else {
                    PyValue::List(per_path)
                },
            ),
        ])
    }

    /// main.py's `_overridden`: `Settings.model_validate(settings.model_dump() |
    /// overrides)`, with the overrides as Typer hands them over (lists of str, a bool,
    /// a `Preset` member for "preset"). Prefer this over `dump()` + `validate()`: an
    /// error quotes the merged dict, and only this reproduces Python's repr of it
    /// (tuples, `<Preset.ALL: 'all'>`).
    pub fn overridden(
        &self,
        overrides: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Settings, SettingsError> {
        if overrides.is_empty() {
            return Ok(self.clone());
        }
        let PyValue::Dict(mut entries) = self.dump_py(true) else {
            unreachable!("a dump is a dict");
        };
        for (key, value) in overrides {
            let value = match (key.as_str(), value) {
                ("preset", serde_json::Value::String(text)) if text == "core" => {
                    PyValue::Preset(Preset::Core)
                }
                ("preset", serde_json::Value::String(text)) if text == "all" => {
                    PyValue::Preset(Preset::All)
                }
                (_, other) => json_to_py(other),
            };
            match entries.iter_mut().find(|(existing, _)| existing == key) {
                Some(slot) => slot.1 = value,
                None => entries.push((key.clone(), value)),
            }
        }
        Settings::validate_py(&PyValue::Dict(entries))
    }

    /// Field names in declaration order, with their description and whether repeatable
    /// (what `_help` in main.py computes).
    pub fn fields() -> Vec<(&'static str, &'static str, bool)> {
        validate::settings_fields()
            .map(|field| {
                let repeatable =
                    !matches!(field.kind, validate::Kind::Preset | validate::Kind::Bool);
                (
                    field.name,
                    Settings::description(field.name).expect("every key is described"),
                    repeatable,
                )
            })
            .collect()
    }

    /// `description(Settings, name)` (and `PathOverride`'s `paths`).
    pub fn description(name: &str) -> Option<&'static str> {
        DESCRIPTIONS
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, text)| *text)
    }

    /// `Settings.resolve(RelativePath(path))`.
    pub fn resolve(&self, path: &str) -> CheckConfig {
        let matching: Vec<&PathOverride> = self
            .per_path
            .iter()
            .filter(|entry| entry.matches(path))
            .collect();
        let gather = |key: fn(&PathOverride) -> Vec<String>| -> Vec<String> {
            matching.iter().flat_map(|entry| key(entry)).collect()
        };
        let ignored: Vec<Selector> = matching
            .iter()
            .flat_map(|entry| entry.ignore.iter().cloned())
            .collect();
        let selection = self
            .selection(&ignored)
            .expect("validated selectors select");
        let denied = adjusted(
            &self.top_level(),
            &gather(|e| e.allow.clone()),
            &gather(|e| e.deny.clone()),
        );
        let mut config = CheckConfig::new(selection);
        config.denied = NameSet(denied);
        config.ignored_parameter_names = NamePatterns::new(joined(
            &joined(&self.ignore_names, &self.ignore_param_names),
            &gather(|e| joined(&e.ignore_names, &e.ignore_param_names)),
        ));
        config.ignored_attribute_names = NamePatterns::new(joined(
            &joined(&self.ignore_names, &self.ignore_attribute_names),
            &gather(|e| joined(&e.ignore_names, &e.ignore_attribute_names)),
        ));
        config.ignored_inner_classes = NamePatterns::new(joined(
            &self.ignore_inner_classes,
            &gather(|e| e.ignore_inner_classes.clone()),
        ));
        config.exempt_typer_args = self.exempt_typer_args;
        config.extend_root_models = self.extend_root_models.clone();
        config
    }
}

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub settings: Settings,
    pub anchor: Option<PathBuf>,
}

impl LoadedSettings {
    pub fn empty() -> LoadedSettings {
        LoadedSettings {
            settings: Settings::default(),
            anchor: None,
        }
    }

    pub fn excludes(&self) -> Vec<String> {
        self.settings.exclude.clone()
    }

    pub fn for_file(&self, file: &SourceFile) -> CheckConfig {
        self.settings.resolve(&self.relative(file))
    }

    /// `_relative`: posix path from the anchor, both resolved; "" outside it.
    pub fn relative(&self, file: &SourceFile) -> String {
        let Some(anchor) = &self.anchor else {
            return String::new();
        };
        relative_to(&resolve(&file.0), &resolve(anchor)).unwrap_or_default()
    }
}

/// `[Errno N] strerror: 'path'`, as Python words an OSError carrying a filename.
fn os_error(error: &std::io::Error, path: &Path) -> SettingsError {
    let shown = error.to_string();
    let strerror = match shown.rfind(" (os error ") {
        Some(index) => shown[..index].to_string(),
        None => shown.clone(),
    };
    let code = error.raw_os_error().unwrap_or(0);
    SettingsError(format!(
        "[Errno {code}] {strerror}: {}",
        str_repr(&path.to_string_lossy())
    ))
}

/// `bytes.decode()`'s UnicodeDecodeError text. Python does not catch it (a traceback),
/// so this is a best effort at saying the same thing.
fn decoded(bytes: Vec<u8>) -> Result<String, SettingsError> {
    String::from_utf8(bytes).map_err(|error| {
        let utf8 = error.utf8_error();
        let position = utf8.valid_up_to();
        let byte = error.as_bytes()[position];
        let reason = match utf8.error_len() {
            None => "unexpected end of data",
            Some(_) if (0x80..0xc2).contains(&byte) || byte >= 0xf5 => "invalid start byte",
            Some(_) => "invalid continuation byte",
        };
        SettingsError(format!(
            "'utf-8' codec can't decode byte 0x{byte:02x} in position {position}: {reason}"
        ))
    })
}

fn read(path: &Path) -> Result<String, SettingsError> {
    let bytes = std::fs::read(path).map_err(|error| os_error(&error, path))?;
    decoded(bytes)
}

/// `Path.read_text()`: universal newlines turn "\r\n" and a lone "\r" into "\n".
fn read_text(path: &Path) -> Result<String, SettingsError> {
    Ok(read(path)?.replace("\r\n", "\n").replace('\r', "\n"))
}

fn is_standalone(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name == "noprim.toml")
}

fn get<'a>(value: &'a PyValue, key: &str) -> Option<&'a PyValue> {
    match value {
        PyValue::Dict(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// `_is_config`; reads a pyproject.toml to see whether it declares `[tool.noprim]`.
fn is_config(file: &Path) -> Result<bool, SettingsError> {
    if !file.is_file() {
        return Ok(false);
    }
    if is_standalone(file) {
        return Ok(true);
    }
    let document = toml::loads(&read_text(file)?).map_err(SettingsError)?;
    Ok(
        matches!(get(&document, "tool"), Some(tools @ PyValue::Dict(_)) if get(tools, "noprim").is_some()),
    )
}

/// `_config_in`: lazily, so a pyproject.toml beside a noprim.toml is never read.
fn config_in(directory: &Path) -> Result<Option<PathBuf>, SettingsError> {
    for name in ["noprim.toml", "pyproject.toml"] {
        let file = directory.join(name);
        if is_config(&file)? {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

/// `_document`: what pydantic-settings' TOML sources hand to `model_validate`.
fn document(file: &Path) -> Result<PyValue, SettingsError> {
    if is_standalone(file) {
        return toml::loads(&read(file)?).map_err(SettingsError);
    }
    let resolved = resolve(file);
    let parsed = toml::loads(&read(&resolved)?).map_err(SettingsError)?;
    let empty = PyValue::Dict(Vec::new());
    let tools = get(&parsed, "tool").unwrap_or(&empty);
    let table = get(tools, "noprim")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    match table {
        PyValue::Dict(_) => Ok(table),
        // pydantic-settings calls `.keys()` on it: an AttributeError Python does not
        // catch.
        other => Err(SettingsError(format!(
            "'{}' object has no attribute 'keys'",
            other.type_name()
        ))),
    }
}

/// `_searched`: up to and including the repo root, or only `start` outside a repo.
fn searched(start: &Path) -> Vec<PathBuf> {
    let Some(root) = repo_root(start) else {
        return vec![crate::paths::pure_path(start)];
    };
    let lineage = ancestry(start);
    let end = lineage
        .iter()
        .position(|ancestor| *ancestor == root)
        .expect("root is an ancestor");
    lineage[..=end].to_vec()
}

/// `load_settings(ExistingDirectory(start))`.
pub fn load_settings(start: &Path) -> Result<LoadedSettings, SettingsError> {
    for directory in searched(start) {
        if let Some(file) = config_in(&directory)? {
            let settings = Settings::validate_py(&document(&file)?)?;
            return Ok(LoadedSettings {
                settings,
                anchor: Some(directory),
            });
        }
    }
    Ok(LoadedSettings::empty())
}

#[cfg(test)]
mod tests;
