pub mod printable;
pub mod pyrepr;
pub mod toml;
pub mod validate;

use crate::gitignore::PathSpec;
use crate::model::{
    CheckConfig, NamePatterns, NameSet, Preset, Selection, Selector, SourceFile,
    default_denied_types, default_top_types,
};
use crate::paths::{ancestry, pure_path, relative_to, repo_root, resolve};
use crate::rules;
use pyrepr::{PyValue, str_repr};
use serde_json::{Map, Number, Value as Json};
use std::collections::BTreeSet;
use std::fs::read as read_bytes;
use std::io::Error as IoError;
use std::path::{Path, PathBuf};
use std::string::FromUtf8Error;
use validate::{Key, LineError, Value};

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
    pub select: Option<Vec<Selector>>,
    pub extend_select: Vec<Selector>,
    pub exempt_typer_args: bool,
    pub extend_root_models: Vec<String>,
    pub per_path: Vec<PathOverride>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

fn strings(value: Value) -> Vec<String> {
    if let Value::Strings(items) = value {
        items
    } else {
        Vec::new()
    }
}

fn override_from(values: Vec<(Key, Value)>) -> PathOverride {
    let mut entry = PathOverride::default();
    for (key, value) in values {
        match key {
            Key::IgnoreNames => entry.ignore_names = strings(value),
            Key::IgnoreParamNames => entry.ignore_param_names = strings(value),
            Key::IgnoreAttributeNames => entry.ignore_attribute_names = strings(value),
            Key::IgnoreInnerClasses => entry.ignore_inner_classes = strings(value),
            Key::Allow => entry.allow = strings(value),
            Key::Deny => entry.deny = strings(value),
            Key::Ignore => entry.ignore = validate::selectors(&strings(value)),
            Key::Paths => entry.paths = strings(value),
            Key::Exclude
            | Key::Preset
            | Key::Select
            | Key::ExtendSelect
            | Key::ExemptTyperArgs
            | Key::ExtendRootModels
            | Key::PerPath => {}
        }
    }
    entry
}

fn apply(settings: &mut Settings, key: Key, value: Value) {
    match key {
        Key::IgnoreNames => settings.ignore_names = strings(value),
        Key::IgnoreParamNames => settings.ignore_param_names = strings(value),
        Key::IgnoreAttributeNames => settings.ignore_attribute_names = strings(value),
        Key::IgnoreInnerClasses => settings.ignore_inner_classes = strings(value),
        Key::Allow => settings.allow = strings(value),
        Key::Deny => settings.deny = strings(value),
        Key::Ignore => settings.ignore = validate::selectors(&strings(value)),
        Key::Exclude => settings.exclude = strings(value),
        Key::Preset => {
            if let Value::Preset(preset) = value {
                settings.preset = preset;
            }
        }
        Key::Select => {
            if let Value::OptionalStrings(select) = value {
                settings.select = select.map(|names| validate::selectors(&names));
            }
        }
        Key::ExtendSelect => settings.extend_select = validate::selectors(&strings(value)),
        Key::ExemptTyperArgs => {
            if let Value::Bool(verdict) = value {
                settings.exempt_typer_args = verdict;
            }
        }
        Key::ExtendRootModels => settings.extend_root_models = strings(value),
        Key::PerPath => {
            if let Value::Overrides(entries) = value {
                settings.per_path = entries.into_iter().map(override_from).collect();
            }
        }
        Key::Paths => {}
    }
}

fn json_to_py(value: &Json) -> PyValue {
    match value {
        Json::Null => PyValue::None,
        Json::Bool(verdict) => PyValue::Bool(*verdict),
        Json::Number(number) => {
            if number.is_i64() || number.is_u64() {
                PyValue::Int(number.to_string())
            } else {
                PyValue::Float(number.as_f64().unwrap_or(f64::NAN))
            }
        }
        Json::String(text) => PyValue::Str(text.clone()),
        Json::Array(items) => PyValue::List(items.iter().map(json_to_py).collect()),
        Json::Object(map) => PyValue::Dict(
            map.iter()
                .map(|(key, item)| (key.clone(), json_to_py(item)))
                .collect(),
        ),
    }
}

fn py_strings(items: &[String], tuple: bool) -> PyValue {
    let values = items.iter().cloned().map(PyValue::Str).collect();
    if tuple {
        PyValue::Tuple(values)
    } else {
        PyValue::List(values)
    }
}

fn selector_names(selectors: &[Selector]) -> Vec<String> {
    selectors
        .iter()
        .map(|selector| selector.0.clone())
        .collect()
}

fn py_to_json(value: &PyValue) -> Json {
    match value {
        PyValue::None => Json::Null,
        PyValue::Bool(verdict) => Json::Bool(*verdict),
        PyValue::Str(text) => Json::String(text.clone()),
        PyValue::Preset(preset) => Json::String(preset.as_str().to_owned()),
        PyValue::List(items) | PyValue::Tuple(items) => {
            Json::Array(items.iter().map(py_to_json).collect())
        }
        PyValue::Dict(entries) => Json::Object(entries_to_json(entries)),
        PyValue::Int(digits) => digits
            .parse::<Number>()
            .map_or_else(|_| Json::String(digits.clone()), Json::Number),
        PyValue::Float(number) => Number::from_f64(*number).map_or(Json::Null, Json::Number),
        PyValue::Date { .. } | PyValue::DateTime { .. } | PyValue::Time { .. } => {
            Json::String(value.repr())
        }
    }
}

fn entries_to_json(entries: &[(String, PyValue)]) -> Map<String, Json> {
    entries
        .iter()
        .map(|(key, item)| (key.clone(), py_to_json(item)))
        .collect()
}

fn names_message(prefix: &str, names: &[String]) -> String {
    format!("{prefix}{}", names.join(", "))
}

fn validated_names(
    allow: &[String],
    deny: &[String],
    denied: &BTreeSet<String>,
) -> Result<(), String> {
    if allow.iter().chain(deny).any(String::is_empty) {
        return Err("allow and deny need a type name; got an empty one".into());
    }
    let allowed: BTreeSet<&String> = allow.iter().collect();
    let denied_here: BTreeSet<&String> = deny.iter().collect();
    let conflicting: Vec<String> = allowed
        .intersection(&denied_here)
        .map(ToString::to_string)
        .collect();
    if !conflicting.is_empty() {
        return Err(names_message("both allowed and denied: ", &conflicting));
    }
    let top = default_top_types().0;
    let governed: Vec<String> = allowed
        .iter()
        .filter(|name| top.contains(**name))
        .map(ToString::to_string)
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
        .map(ToString::to_string)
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
    #[must_use]
    pub fn matches(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        PathSpec::from_lines(&self.paths).match_file(path)
    }

    fn dump_py(&self, python: bool) -> PyValue {
        let strings = |items: &[String]| py_strings(items, python);
        PyValue::Dict(vec![
            ("ignore_names".into(), strings(&self.ignore_names)),
            (
                "ignore_param_names".into(),
                strings(&self.ignore_param_names),
            ),
            (
                "ignore_attribute_names".into(),
                strings(&self.ignore_attribute_names),
            ),
            (
                "ignore_inner_classes".into(),
                strings(&self.ignore_inner_classes),
            ),
            ("allow".into(), strings(&self.allow)),
            ("deny".into(), strings(&self.deny)),
            ("ignore".into(), strings(&selector_names(&self.ignore))),
            ("paths".into(), strings(&self.paths)),
        ])
    }
}

impl Settings {
    pub fn validate(document: &Map<String, Json>) -> Result<Self, Error> {
        let input = PyValue::Dict(
            document
                .iter()
                .map(|(key, item)| (key.clone(), json_to_py(item)))
                .collect(),
        );
        Self::validate_py(&input)
    }

    pub fn validate_py(input: &PyValue) -> Result<Self, Error> {
        let mut errors = Vec::new();
        let values = if let PyValue::Dict(entries) = input {
            validate::model(
                validate::settings_fields(),
                input,
                entries,
                &[],
                &mut errors,
            )
        } else {
            errors.push(LineError {
                loc: Vec::new(),
                msg: "Input should be a valid dictionary or instance of Settings".into(),
                kind: "model_type",
                input: input.clone(),
            });
            Vec::new()
        };
        if !errors.is_empty() {
            return Err(Error(validate::render("Settings", &errors)));
        }
        let mut settings = Self::default();
        for (key, value) in values {
            if !matches!(value, Value::Default) {
                apply(&mut settings, key, value);
            }
        }
        match settings.coherence() {
            Ok(()) => Ok(settings),
            Err(message) => Err(Error(validate::render(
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

    fn coherence(&self) -> Result<(), String> {
        let _selection: Selection = self.selection(&[])?;
        validated_names(&self.allow, &self.deny, &default_denied_types().0)?;
        let top_level = self.top_level();
        for entry in &self.per_path {
            validated_names(&entry.allow, &entry.deny, &top_level)
                .and_then(|()| rules::validate_selectors(&entry.ignore))
                .map_err(|cause| {
                    format!("{cause} (per-path entry for {})", entry.paths.join(", "))
                })?;
        }
        Ok(())
    }

    fn selection(&self, extra_ignores: &[Selector]) -> Result<Selection, String> {
        let ignore: Vec<Selector> = self.ignore.iter().chain(extra_ignores).cloned().collect();
        rules::selection(
            self.preset,
            self.select.as_deref(),
            &self.extend_select,
            &ignore,
        )
    }

    fn top_level(&self) -> BTreeSet<String> {
        adjusted(&default_denied_types().0, &self.allow, &self.deny)
    }

    #[must_use]
    pub fn dump(&self) -> Map<String, Json> {
        entries_to_json(&self.dump_entries(false))
    }

    fn dump_entries(&self, python: bool) -> Vec<(String, PyValue)> {
        let strings = |items: &[String]| py_strings(items, python);
        let preset = if python {
            PyValue::Preset(self.preset)
        } else {
            PyValue::Str(self.preset.as_str().to_owned())
        };
        let select = self
            .select
            .as_ref()
            .map_or(PyValue::None, |select| strings(&selector_names(select)));
        let per_path: Vec<PyValue> = self
            .per_path
            .iter()
            .map(|entry| entry.dump_py(python))
            .collect();
        vec![
            ("ignore_names".into(), strings(&self.ignore_names)),
            (
                "ignore_param_names".into(),
                strings(&self.ignore_param_names),
            ),
            (
                "ignore_attribute_names".into(),
                strings(&self.ignore_attribute_names),
            ),
            (
                "ignore_inner_classes".into(),
                strings(&self.ignore_inner_classes),
            ),
            ("allow".into(), strings(&self.allow)),
            ("deny".into(), strings(&self.deny)),
            ("ignore".into(), strings(&selector_names(&self.ignore))),
            ("exclude".into(), strings(&self.exclude)),
            ("preset".into(), preset),
            ("select".into(), select),
            (
                "extend_select".into(),
                strings(&selector_names(&self.extend_select)),
            ),
            (
                "exempt_typer_args".into(),
                PyValue::Bool(self.exempt_typer_args),
            ),
            (
                "extend_root_models".into(),
                strings(&self.extend_root_models),
            ),
            (
                "per_path".into(),
                if python {
                    PyValue::Tuple(per_path)
                } else {
                    PyValue::List(per_path)
                },
            ),
        ]
    }

    pub fn overridden(&self, overrides: &Map<String, Json>) -> Result<Self, Error> {
        if overrides.is_empty() {
            return Ok(self.clone());
        }
        let mut entries = self.dump_entries(true);
        for (key, value) in overrides {
            let py_value = match (key.as_str(), value) {
                ("preset", Json::String(text)) if text == "core" => PyValue::Preset(Preset::Core),
                ("preset", Json::String(text)) if text == "all" => PyValue::Preset(Preset::All),
                (_, other) => json_to_py(other),
            };
            match entries.iter_mut().find(|(existing, _)| existing == key) {
                Some(slot) => slot.1 = py_value,
                None => entries.push((key.clone(), py_value)),
            }
        }
        Self::validate_py(&PyValue::Dict(entries))
    }

    #[must_use]
    pub fn fields() -> Vec<(&'static str, &'static str, bool)> {
        validate::settings_fields()
            .map(|field| {
                let repeatable =
                    !matches!(field.kind, validate::Kind::Preset | validate::Kind::Bool);
                (field.name, field.description, repeatable)
            })
            .collect()
    }

    #[must_use]
    pub fn description(name: &str) -> Option<&'static str> {
        validate::settings_fields()
            .chain(validate::OVERRIDE_KEYS.iter())
            .find(|field| field.name == name)
            .map(|field| field.description)
    }

    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "validation rejects every selector that could fail the selection"
    )]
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
            &gather(|entry| entry.allow.clone()),
            &gather(|entry| entry.deny.clone()),
        );
        let mut config = CheckConfig::new(selection);
        config.denied = NameSet(denied);
        config.ignored_parameter_names = NamePatterns::new(joined(
            &joined(&self.ignore_names, &self.ignore_param_names),
            &gather(|entry| joined(&entry.ignore_names, &entry.ignore_param_names)),
        ));
        config.ignored_attribute_names = NamePatterns::new(joined(
            &joined(&self.ignore_names, &self.ignore_attribute_names),
            &gather(|entry| joined(&entry.ignore_names, &entry.ignore_attribute_names)),
        ));
        config.ignored_inner_classes = NamePatterns::new(joined(
            &self.ignore_inner_classes,
            &gather(|entry| entry.ignore_inner_classes.clone()),
        ));
        config.exempt_typer_args = self.exempt_typer_args;
        config
            .extend_root_models
            .clone_from(&self.extend_root_models);
        config
    }
}

#[derive(Clone, Debug)]
#[expect(
    clippy::module_name_repetitions,
    reason = "callers across the crate name it; mirrors Python's `LoadedSettings`"
)]
pub struct LoadedSettings {
    pub settings: Settings,
    pub anchor: Option<PathBuf>,
}

impl LoadedSettings {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            settings: Settings::default(),
            anchor: None,
        }
    }

    #[must_use]
    pub fn excludes(&self) -> Vec<String> {
        self.settings.exclude.clone()
    }

    #[must_use]
    pub fn for_file(&self, file: &SourceFile) -> CheckConfig {
        self.settings.resolve(&self.relative(file))
    }

    #[must_use]
    pub fn relative(&self, file: &SourceFile) -> String {
        let Some(anchor) = &self.anchor else {
            return String::new();
        };
        relative_to(&resolve(&file.0), &resolve(anchor)).unwrap_or_default()
    }
}

fn os_error(error: &IoError, path: &Path) -> Error {
    let shown = error.to_string();
    let strerror = shown
        .rsplit_once(" (os error ")
        .map_or_else(|| shown.clone(), |(head, _)| head.to_owned());
    let code = error.raw_os_error().unwrap_or(0_i32);
    Error(format!(
        "[Errno {code}] {strerror}: {}",
        str_repr(&path.to_string_lossy())
    ))
}

fn decoded(bytes: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|error| decode_error(&error))
}

fn decode_error(error: &FromUtf8Error) -> Error {
    let utf8 = error.utf8_error();
    let position = utf8.valid_up_to();
    let byte = error.as_bytes().get(position).copied().unwrap_or_default();
    let reason = match utf8.error_len() {
        None => "unexpected end of data",
        Some(_) if (0x80..0xc2).contains(&byte) || byte >= 0xf5 => "invalid start byte",
        Some(_) => "invalid continuation byte",
    };
    Error(format!(
        "'utf-8' codec can't decode byte 0x{byte:02x} in position {position}: {reason}"
    ))
}

fn read(path: &Path) -> Result<String, Error> {
    let bytes = read_bytes(path).map_err(|error| os_error(&error, path))?;
    decoded(bytes)
}

fn read_text(path: &Path) -> Result<String, Error> {
    Ok(read(path)?.replace("\r\n", "\n").replace('\r', "\n"))
}

fn is_standalone(file: &Path) -> bool {
    file.file_name().is_some_and(|name| name == "noprim.toml")
}

fn get<'value>(value: &'value PyValue, key: &str) -> Option<&'value PyValue> {
    let PyValue::Dict(entries) = value else {
        return None;
    };
    entries
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, item)| item)
}

fn is_config(file: &Path) -> Result<bool, Error> {
    if !file.is_file() {
        return Ok(false);
    }
    if is_standalone(file) {
        return Ok(true);
    }
    let document = toml::loads(&read_text(file)?).map_err(Error)?;
    Ok(
        matches!(get(&document, "tool"), Some(tools @ PyValue::Dict(_)) if get(tools, "noprim").is_some()),
    )
}

fn config_in(directory: &Path) -> Result<Option<PathBuf>, Error> {
    for name in ["noprim.toml", "pyproject.toml"] {
        let file = directory.join(name);
        if is_config(&file)? {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

fn document(file: &Path) -> Result<PyValue, Error> {
    if is_standalone(file) {
        return toml::loads(&read(file)?).map_err(Error);
    }
    let resolved = resolve(file);
    let parsed = toml::loads(&read(&resolved)?).map_err(Error)?;
    let empty = PyValue::Dict(Vec::new());
    let tools = get(&parsed, "tool").unwrap_or(&empty);
    let table = get(tools, "noprim")
        .cloned()
        .unwrap_or(PyValue::Dict(Vec::new()));
    if matches!(table, PyValue::Dict(_)) {
        Ok(table)
    } else {
        Err(Error(format!(
            "'{}' object has no attribute 'keys'",
            table.type_name()
        )))
    }
}

fn searched(start: &Path) -> Vec<PathBuf> {
    let Some(root) = repo_root(start) else {
        return vec![pure_path(start)];
    };
    let mut lineage = ancestry(start);
    if let Some(end) = lineage.iter().position(|ancestor| *ancestor == root) {
        lineage.truncate(end.strict_add(1));
    }
    lineage
}

#[expect(
    clippy::module_name_repetitions,
    reason = "mirrors Python's `load_settings`, which callers across the crate name"
)]
pub fn load_settings(start: &Path) -> Result<LoadedSettings, Error> {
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
