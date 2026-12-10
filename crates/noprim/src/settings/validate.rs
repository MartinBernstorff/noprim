//! The slice of pydantic-core (2.46, lax mode) that `Settings.model_validate` runs.
//!
//! That is field lookup by alias then by name, the coercions each field type allows,
//! extra keys, and `str(ValidationError)` byte for byte.
use super::pyrepr::{PyValue, truncated};
use crate::model::{Preset, Selector};
use core::fmt::Write as _;

/// `pydantic.VERSION`, as the error URLs carry it (major.minor).
const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

/// One step of a validation error's location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loc {
    /// A dict key.
    Key(String),
    /// A sequence index.
    Index(usize),
}

/// One line of a `ValidationError`.
#[derive(Clone, Debug)]
pub struct LineError {
    /// Where the bad input sits, outermost first.
    pub loc: Vec<Loc>,
    /// The human-readable message.
    pub msg: String,
    /// pydantic's error type, which also names the docs page.
    pub kind: &'static str,
    /// The offending input.
    pub input: PyValue,
}

/// `str(ValidationError)` for a model titled `title`.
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

/// The validator a field's annotation builds.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// `RootModel[tuple[str, ...]]`, and `Selectors` (a tuple of `RootModel[str]`).
    Strings,
    /// `Selectors | None`.
    OptionalStrings,
    /// `Preset`, an enum of `core` and `all`.
    Preset,
    /// `Verdict`, a `RootModel[bool]`.
    Bool,
    /// `PathOverrides`, a tuple of `PathOverride` models.
    Overrides,
}

/// Which field of `Settings` or `PathOverride` a value belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// `ignore_names`.
    IgnoreNames,
    /// `ignore_param_names`.
    IgnoreParamNames,
    /// `ignore_attribute_names`.
    IgnoreAttributeNames,
    /// `ignore_inner_classes`.
    IgnoreInnerClasses,
    /// `allow`.
    Allow,
    /// `deny`.
    Deny,
    /// `ignore`.
    Ignore,
    /// `paths`, `PathOverride`'s own field.
    Paths,
    /// `exclude`.
    Exclude,
    /// `preset`.
    Preset,
    /// `select`.
    Select,
    /// `extend_select`.
    ExtendSelect,
    /// `exempt_typer_args`.
    ExemptTyperArgs,
    /// `extend_root_models`.
    ExtendRootModels,
    /// `per_path`.
    PerPath,
}

/// A model field: its name, validator and description.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// Which field this is.
    pub key: Key,
    /// The field name, spelled with underscores.
    pub name: &'static str,
    /// The validator its annotation builds.
    pub kind: Kind,
    /// Whether the input must carry it.
    pub required: bool,
    /// Its `Field(description=...)`.
    pub description: &'static str,
}

impl Field {
    /// `_alias`: the key spelled with dashes.
    #[must_use]
    pub fn alias(&self) -> String {
        self.name.replace('_', "-")
    }
}

/// A validated field value.
#[derive(Clone, Debug)]
pub enum Value {
    /// A tuple of strings.
    Strings(Vec<String>),
    /// A tuple of strings, or `None`.
    OptionalStrings(Option<Vec<String>>),
    /// A `Preset` member.
    Preset(Preset),
    /// A boolean.
    Bool(bool),
    /// The validated fields of each `PathOverride`.
    Overrides(Vec<Vec<(Key, Self)>>),
    /// Not given; the caller applies the default.
    Default,
}

/// The name globs `Settings` and `PathOverride` share.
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

/// The deny-list and rule adjustments `Settings` and `PathOverride` share.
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

/// `PathOverride`'s own fields.
pub const OVERRIDE_KEYS: [Field; 1] = [Field {
    key: Key::Paths,
    name: "paths",
    kind: Kind::Strings,
    required: true,
    description: "Globs the entry applies to. Gitignore syntax.",
}];

/// `Settings`' own fields.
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

/// `Settings`' fields in declaration order.
pub fn settings_fields() -> impl Iterator<Item = &'static Field> {
    NAME_KEYS
        .iter()
        .chain(SHARED_KEYS.iter())
        .chain(SETTINGS_KEYS.iter())
}

/// `PathOverride`'s fields in declaration order.
pub fn override_fields() -> impl Iterator<Item = &'static Field> {
    NAME_KEYS
        .iter()
        .chain(SHARED_KEYS.iter())
        .chain(OVERRIDE_KEYS.iter())
}

/// `loc` extended by one more step.
fn child(loc: &[Loc], item: Loc) -> Vec<Loc> {
    let mut out = loc.to_vec();
    out.push(item);
    out
}

/// A model with `extra="forbid"` and `populate_by_name=True`: each field is looked up
/// by alias, then by name; whatever input key no field consumed is an extra.
///
/// `entries` are the items of `input`, the dict being validated.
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

/// Records an error at `loc` and stands in the default.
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

/// `PathOverrides`: a tuple of `PathOverride` models.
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

/// Lax `tuple`: a list or tuple (TOML and Typer offer nothing else that qualifies).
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

/// A string as `str` validation accepts it: a `str`, or a `Preset` (a `str` enum).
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

/// Lax `bool` of a `float`: exactly 0 or 1, else a parsing error for an integral value
/// that fits an `i64`, else a type error.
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

/// Each name as a `Selector`.
#[must_use]
pub fn selectors(names: &[String]) -> Vec<Selector> {
    names.iter().cloned().map(Selector).collect()
}
