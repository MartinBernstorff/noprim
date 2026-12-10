use super::pyrepr::{PyValue, truncated};
use crate::model::{Preset, Selector};
use core::fmt::Write as _;

const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loc {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug)]
pub struct LineError {
    pub loc: Vec<Loc>,
    pub msg: String,
    pub kind: &'static str,
    pub input: PyValue,
}

#[must_use]
pub fn render(title: &str, errors: &[LineError]) -> String {
    let count = errors.len();
    let mut out = format!(
        "{count} validation error{} for {title}",
        if count == 1 { "" } else { "s" }
    );
    for error in errors {
        out.push('\n');
        if !error.loc.is_empty() {
            let loc: Vec<String> = error
                .loc
                .iter()
                .map(|item| match item {
                    Loc::Key(key) => key.clone(),
                    Loc::Index(index) => index.to_string(),
                })
                .collect();
            out.push_str(&loc.join("."));
            out.push('\n');
        }
        write!(
            out,
            "  {} [type={}, input_value={}, input_type={}]\n    For further information visit {PYDANTIC_DOCS}{}",
            error.msg,
            error.kind,
            truncated(&error.input.repr()),
            error.input.type_name(),
            error.kind,
        )
        .unwrap_or_default();
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Strings,
    OptionalStrings,
    Preset,
    Bool,
    Overrides,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    IgnoreNames,
    IgnoreParamNames,
    IgnoreAttributeNames,
    IgnoreInnerClasses,
    Allow,
    Deny,
    Ignore,
    Paths,
    Exclude,
    Preset,
    Select,
    ExtendSelect,
    ExemptTyperArgs,
    ExtendRootModels,
    PerPath,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: Key,
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub description: &'static str,
}

impl Field {
    #[must_use]
    pub fn alias(&self) -> String {
        self.name.replace('_', "-")
    }
}

#[derive(Clone, Debug)]
pub enum Value {
    Strings(Vec<String>),
    OptionalStrings(Option<Vec<String>>),
    Preset(Preset),
    Bool(bool),
    Overrides(Vec<Vec<(Key, Self)>>),
    Default,
}

pub const NAME_KEYS: [Field; 4] = [
    Field {
        key: Key::IgnoreNames,
        name: "ignore_names",
        kind: Kind::Strings,
        required: false,
        description: "Skip parameters and attributes matching these globs.",
    },
    Field {
        key: Key::IgnoreParamNames,
        name: "ignore_param_names",
        kind: Kind::Strings,
        required: false,
        description: "Skip parameters matching these globs.",
    },
    Field {
        key: Key::IgnoreAttributeNames,
        name: "ignore_attribute_names",
        kind: Kind::Strings,
        required: false,
        description: "Skip attributes matching these globs.",
    },
    Field {
        key: Key::IgnoreInnerClasses,
        name: "ignore_inner_classes",
        kind: Kind::Strings,
        required: false,
        description: "Skip the body of a nested class matching these globs.",
    },
];

pub const SHARED_KEYS: [Field; 3] = [
    Field {
        key: Key::Allow,
        name: "allow",
        kind: Kind::Strings,
        required: false,
        description: "Remove these types from the deny-list.",
    },
    Field {
        key: Key::Deny,
        name: "deny",
        kind: Kind::Strings,
        required: false,
        description: "Add these types to the deny-list.",
    },
    Field {
        key: Key::Ignore,
        name: "ignore",
        kind: Kind::Strings,
        required: false,
        description: "Drop these rule codes from the run.",
    },
];

pub const OVERRIDE_KEYS: [Field; 1] = [Field {
    key: Key::Paths,
    name: "paths",
    kind: Kind::Strings,
    required: true,
    description: "Globs the entry applies to. Gitignore syntax.",
}];

pub const SETTINGS_KEYS: [Field; 7] = [
    Field {
        key: Key::Exclude,
        name: "exclude",
        kind: Kind::Strings,
        required: false,
        description: "Globs to skip while walking, anchored at the config.",
    },
    Field {
        key: Key::Preset,
        name: "preset",
        kind: Kind::Preset,
        required: false,
        description: "The rule set select, extend-select and ignore work on.",
    },
    Field {
        key: Key::Select,
        name: "select",
        kind: Kind::OptionalStrings,
        required: false,
        description: "Run these rule codes instead of the preset's. Prefixes count.",
    },
    Field {
        key: Key::ExtendSelect,
        name: "extend_select",
        kind: Kind::Strings,
        required: false,
        description: "Run these rule codes as well as the selected ones.",
    },
    Field {
        key: Key::ExemptTyperArgs,
        name: "exempt_typer_args",
        kind: Kind::Bool,
        required: false,
        description: "Skip bool parameters of a Typer command or callback.",
    },
    Field {
        key: Key::ExtendRootModels,
        name: "extend_root_models",
        kind: Kind::Strings,
        required: false,
        description: "Skip the body of a class subclassing these, as for RootModel.",
    },
    Field {
        key: Key::PerPath,
        name: "per_path",
        kind: Kind::Overrides,
        required: false,
        description: "Overrides applied on top of the keys above, by path.",
    },
];

pub fn settings_fields() -> impl Iterator<Item = &'static Field> {
    NAME_KEYS
        .iter()
        .chain(SHARED_KEYS.iter())
        .chain(SETTINGS_KEYS.iter())
}

pub fn override_fields() -> impl Iterator<Item = &'static Field> {
    NAME_KEYS
        .iter()
        .chain(SHARED_KEYS.iter())
        .chain(OVERRIDE_KEYS.iter())
}

fn child(loc: &[Loc], item: Loc) -> Vec<Loc> {
    let mut out = loc.to_vec();
    out.push(item);
    out
}

pub fn model<'field, Fields>(
    fields: Fields,
    input: &PyValue,
    entries: &[(String, PyValue)],
    loc: &[Loc],
    errors: &mut Vec<LineError>,
) -> Vec<(Key, Value)>
where
    Fields: Iterator<Item = &'field Field>,
{
    let mut used = vec![false; entries.len()];
    let mut out = Vec::new();
    for field in fields {
        let alias = field.alias();
        let found = entries
            .iter()
            .position(|(key, _)| *key == alias)
            .or_else(|| entries.iter().position(|(key, _)| key == field.name));
        let Some((index, (key, value))) =
            found.and_then(|index| Some((index, entries.get(index)?)))
        else {
            if field.required {
                errors.push(LineError {
                    loc: child(loc, Loc::Key(alias)),
                    msg: "Field required".into(),
                    kind: "missing",
                    input: input.clone(),
                });
            }
            out.push((field.key, Value::Default));
            continue;
        };
        if let Some(flag) = used.get_mut(index) {
            *flag = true;
        }
        out.push((
            field.key,
            field_value(
                field.kind,
                value,
                &child(loc, Loc::Key(key.clone())),
                errors,
            ),
        ));
    }
    for ((key, value), was_used) in entries.iter().zip(used) {
        if !was_used {
            errors.push(LineError {
                loc: child(loc, Loc::Key(key.clone())),
                msg: "Extra inputs are not permitted".into(),
                kind: "extra_forbidden",
                input: value.clone(),
            });
        }
    }
    out
}

fn rejected(
    value: &PyValue,
    loc: &[Loc],
    errors: &mut Vec<LineError>,
    (msg, kind): (&str, &'static str),
) -> Value {
    errors.push(LineError {
        loc: loc.to_vec(),
        msg: msg.into(),
        kind,
        input: value.clone(),
    });
    Value::Default
}

fn field_value(kind: Kind, value: &PyValue, loc: &[Loc], errors: &mut Vec<LineError>) -> Value {
    match kind {
        Kind::Strings => Value::Strings(strings(value, loc, errors)),
        Kind::OptionalStrings => {
            if matches!(value, PyValue::None) {
                Value::OptionalStrings(None)
            } else {
                Value::OptionalStrings(Some(strings(value, loc, errors)))
            }
        }
        Kind::Preset => preset(value).map_or_else(
            || {
                rejected(
                    value,
                    loc,
                    errors,
                    ("Input should be 'core' or 'all'", "enum"),
                )
            },
            Value::Preset,
        ),
        Kind::Bool => match boolean(value) {
            Ok(verdict) => Value::Bool(verdict),
            Err(problem) => rejected(value, loc, errors, problem),
        },
        Kind::Overrides => overrides(value, loc, errors),
    }
}

fn overrides(value: &PyValue, loc: &[Loc], errors: &mut Vec<LineError>) -> Value {
    let Some(items) = sequence(value, loc, errors) else {
        return Value::Default;
    };
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let item_loc = child(loc, Loc::Index(index));
        if let PyValue::Dict(entries) = item {
            out.push(model(override_fields(), item, entries, &item_loc, errors));
        } else {
            errors.push(LineError {
                loc: item_loc,
                msg: "Input should be a valid dictionary or instance of PathOverride".into(),
                kind: "model_type",
                input: item.clone(),
            });
        }
    }
    Value::Overrides(out)
}

fn sequence<'value>(
    value: &'value PyValue,
    loc: &[Loc],
    errors: &mut Vec<LineError>,
) -> Option<&'value [PyValue]> {
    if let PyValue::List(items) | PyValue::Tuple(items) = value {
        return Some(items);
    }
    errors.push(LineError {
        loc: loc.to_vec(),
        msg: "Input should be a valid tuple".into(),
        kind: "tuple_type",
        input: value.clone(),
    });
    None
}

fn as_string(value: &PyValue) -> Option<String> {
    match value {
        PyValue::Str(text) => Some(text.clone()),
        PyValue::Preset(preset) => Some(preset.as_str().to_owned()),
        PyValue::None
        | PyValue::Bool(_)
        | PyValue::Int(_)
        | PyValue::Float(_)
        | PyValue::List(_)
        | PyValue::Tuple(_)
        | PyValue::Dict(_)
        | PyValue::Date { .. }
        | PyValue::DateTime { .. }
        | PyValue::Time { .. } => None,
    }
}

fn strings(value: &PyValue, loc: &[Loc], errors: &mut Vec<LineError>) -> Vec<String> {
    let Some(items) = sequence(value, loc, errors) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if let Some(text) = as_string(item) {
            out.push(text);
        } else {
            errors.push(LineError {
                loc: child(loc, Loc::Index(index)),
                msg: "Input should be a valid string".into(),
                kind: "string_type",
                input: item.clone(),
            });
        }
    }
    out
}

fn preset(value: &PyValue) -> Option<Preset> {
    if let PyValue::Preset(preset) = value {
        return Some(*preset);
    }
    match as_string(value)?.as_str() {
        "core" => Some(Preset::Core),
        "all" => Some(Preset::All),
        _ => None,
    }
}

const PARSING: (&str, &str) = (
    "Input should be a valid boolean, unable to interpret input",
    "bool_parsing",
);
const NOT_BOOL: (&str, &str) = ("Input should be a valid boolean", "bool_type");

fn boolean(value: &PyValue) -> Result<bool, (&'static str, &'static str)> {
    match value {
        PyValue::Bool(verdict) => Ok(*verdict),
        PyValue::Str(text) => match text.to_ascii_lowercase().as_str() {
            "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
            "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
            _ => Err(PARSING),
        },
        PyValue::Int(digits) => match digits.parse::<i64>() {
            Ok(0) => Ok(false),
            Ok(1) => Ok(true),
            Ok(_) => Err(PARSING),
            Err(_) => Err(NOT_BOOL),
        },
        PyValue::Float(number) => float_boolean(*number),
        PyValue::None
        | PyValue::List(_)
        | PyValue::Tuple(_)
        | PyValue::Dict(_)
        | PyValue::Date { .. }
        | PyValue::DateTime { .. }
        | PyValue::Time { .. }
        | PyValue::Preset(_) => Err(NOT_BOOL),
    }
}

fn float_boolean(number: f64) -> Result<bool, (&'static str, &'static str)> {
    if number == 0.0 {
        Ok(false)
    } else if number.to_bits() == 1.0_f64.to_bits() {
        Ok(true)
    } else if number.fract() == 0.0 && number.abs() < 9.3e18 {
        Err(PARSING)
    } else {
        Err(NOT_BOOL)
    }
}

#[must_use]
pub fn selectors(names: &[String]) -> Vec<Selector> {
    names.iter().cloned().map(Selector).collect()
}
