//! The slice of pydantic-core (2.46, lax mode) that `Settings.model_validate` runs:
//! field lookup by alias then by name, the coercions each field type allows, extra
//! keys, and `str(ValidationError)` byte for byte.
use super::pyrepr::{truncated, PyValue};
use crate::model::{Preset, Selector};

/// `pydantic.VERSION`, as the error URLs carry it (major.minor).
const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

#[derive(Clone, Debug, PartialEq)]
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

/// `str(ValidationError)` for a model titled `title`.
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
        out.push_str(&format!(
            "  {} [type={}, input_value={}, input_type={}]\n    For further information visit {PYDANTIC_DOCS}{}",
            error.msg,
            error.kind,
            truncated(&error.input.repr()),
            error.input.type_name(),
            error.kind,
        ));
    }
    out
}

/// The validator a field's annotation builds.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// `RootModel[tuple[str, ...]]`, and `Selectors` (a tuple of `RootModel[str]`).
    Strings,
    /// `Selectors | None`.
    OptionalStrings,
    Preset,
    /// `Verdict`, a `RootModel[bool]`.
    Bool,
    /// `PathOverrides`, a tuple of `PathOverride` models.
    Overrides,
}

pub struct Field {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
}

impl Field {
    /// `_alias`: the key spelled with dashes.
    pub fn alias(&self) -> String {
        self.name.replace('_', "-")
    }
}

/// A validated field value.
#[derive(Clone, Debug)]
pub enum Value {
    Strings(Vec<String>),
    OptionalStrings(Option<Vec<String>>),
    Preset(Preset),
    Bool(bool),
    Overrides(Vec<Vec<(&'static str, Value)>>),
    /// Not given; the caller applies the default.
    Default,
}

pub const NAME_KEYS: [Field; 4] = [
    Field {
        name: "ignore_names",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "ignore_param_names",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "ignore_attribute_names",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "ignore_inner_classes",
        kind: Kind::Strings,
        required: false,
    },
];

pub const SHARED_KEYS: [Field; 3] = [
    Field {
        name: "allow",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "deny",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "ignore",
        kind: Kind::Strings,
        required: false,
    },
];

pub const OVERRIDE_KEYS: [Field; 1] = [Field {
    name: "paths",
    kind: Kind::Strings,
    required: true,
}];

pub const SETTINGS_KEYS: [Field; 7] = [
    Field {
        name: "exclude",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "preset",
        kind: Kind::Preset,
        required: false,
    },
    Field {
        name: "select",
        kind: Kind::OptionalStrings,
        required: false,
    },
    Field {
        name: "extend_select",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "exempt_typer_args",
        kind: Kind::Bool,
        required: false,
    },
    Field {
        name: "extend_root_models",
        kind: Kind::Strings,
        required: false,
    },
    Field {
        name: "per_path",
        kind: Kind::Overrides,
        required: false,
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

fn at(loc: &[Loc], item: Loc) -> Vec<Loc> {
    let mut out = loc.to_vec();
    out.push(item);
    out
}

/// A model with `extra="forbid"` and `populate_by_name=True`: each field is looked up
/// by alias, then by name; whatever input key no field consumed is an extra.
pub fn model<'a>(
    fields: impl Iterator<Item = &'a Field>,
    input: &PyValue,
    loc: &[Loc],
    errors: &mut Vec<LineError>,
) -> Vec<(&'a str, Value)> {
    let PyValue::Dict(entries) = input else {
        unreachable!("callers check for a dict");
    };
    let mut used = vec![false; entries.len()];
    let mut out = Vec::new();
    for field in fields {
        let alias = field.alias();
        let found = entries
            .iter()
            .position(|(key, _)| *key == alias)
            .or_else(|| entries.iter().position(|(key, _)| key == field.name));
        let Some(index) = found else {
            if field.required {
                errors.push(LineError {
                    loc: at(loc, Loc::Key(alias)),
                    msg: "Field required".into(),
                    kind: "missing",
                    input: input.clone(),
                });
            }
            out.push((field.name, Value::Default));
            continue;
        };
        used[index] = true;
        let (key, value) = &entries[index];
        out.push((
            field.name,
            field_value(field.kind, value, &at(loc, Loc::Key(key.clone())), errors),
        ));
    }
    for (index, (key, value)) in entries.iter().enumerate() {
        if !used[index] {
            errors.push(LineError {
                loc: at(loc, Loc::Key(key.clone())),
                msg: "Extra inputs are not permitted".into(),
                kind: "extra_forbidden",
                input: value.clone(),
            });
        }
    }
    out
}

fn field_value(kind: Kind, value: &PyValue, loc: &[Loc], errors: &mut Vec<LineError>) -> Value {
    match kind {
        Kind::Strings => Value::Strings(strings(value, loc, errors)),
        Kind::OptionalStrings => match value {
            PyValue::None => Value::OptionalStrings(None),
            other => Value::OptionalStrings(Some(strings(other, loc, errors))),
        },
        Kind::Preset => match preset(value) {
            Some(preset) => Value::Preset(preset),
            None => {
                errors.push(LineError {
                    loc: loc.to_vec(),
                    msg: "Input should be 'core' or 'all'".into(),
                    kind: "enum",
                    input: value.clone(),
                });
                Value::Default
            }
        },
        Kind::Bool => match boolean(value) {
            Ok(verdict) => Value::Bool(verdict),
            Err((msg, kind)) => {
                errors.push(LineError {
                    loc: loc.to_vec(),
                    msg: msg.into(),
                    kind,
                    input: value.clone(),
                });
                Value::Default
            }
        },
        Kind::Overrides => {
            let Some(items) = sequence(value, loc, errors) else {
                return Value::Default;
            };
            let mut overrides = Vec::new();
            for (index, item) in items.iter().enumerate() {
                let item_loc = at(loc, Loc::Index(index));
                if matches!(item, PyValue::Dict(_)) {
                    overrides.push(model(override_fields(), item, &item_loc, errors));
                } else {
                    errors.push(LineError {
                        loc: item_loc,
                        msg: "Input should be a valid dictionary or instance of PathOverride"
                            .into(),
                        kind: "model_type",
                        input: item.clone(),
                    });
                }
            }
            Value::Overrides(overrides)
        }
    }
}

/// Lax `tuple`: a list or tuple (TOML and Typer offer nothing else that qualifies).
fn sequence<'v>(
    value: &'v PyValue,
    loc: &[Loc],
    errors: &mut Vec<LineError>,
) -> Option<&'v [PyValue]> {
    match value {
        PyValue::List(items) | PyValue::Tuple(items) => Some(items),
        other => {
            errors.push(LineError {
                loc: loc.to_vec(),
                msg: "Input should be a valid tuple".into(),
                kind: "tuple_type",
                input: other.clone(),
            });
            None
        }
    }
}

fn strings(value: &PyValue, loc: &[Loc], errors: &mut Vec<LineError>) -> Vec<String> {
    let Some(items) = sequence(value, loc, errors) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        match item {
            PyValue::Str(text) => out.push(text.clone()),
            PyValue::Preset(preset) => out.push(preset.as_str().to_string()),
            other => errors.push(LineError {
                loc: at(loc, Loc::Index(index)),
                msg: "Input should be a valid string".into(),
                kind: "string_type",
                input: other.clone(),
            }),
        }
    }
    out
}

fn preset(value: &PyValue) -> Option<Preset> {
    match value {
        PyValue::Preset(preset) => Some(*preset),
        PyValue::Str(text) if text == "core" => Some(Preset::Core),
        PyValue::Str(text) if text == "all" => Some(Preset::All),
        _ => None,
    }
}

const PARSING: (&str, &str) = (
    "Input should be a valid boolean, unable to interpret input",
    "bool_parsing",
);
const NOT_BOOL: (&str, &str) = ("Input should be a valid boolean", "bool_type");

/// Lax `bool`.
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
        PyValue::Float(number) => {
            if *number == 0.0 {
                Ok(false)
            } else if *number == 1.0 {
                Ok(true)
            } else if number.fract() == 0.0 && number.abs() < 9.3e18 {
                Err(PARSING)
            } else {
                Err(NOT_BOOL)
            }
        }
        _ => Err(NOT_BOOL),
    }
}

pub fn selectors(names: &[String]) -> Vec<Selector> {
    names.iter().cloned().map(Selector).collect()
}
