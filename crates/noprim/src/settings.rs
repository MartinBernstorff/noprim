//! OWNER: agent C. Port of `noprim_core.settings` and `noprim_io.settings`, including
//! pydantic's validation-error text and tomllib's decode-error text.
use crate::model::{CheckConfig, SourceFile};
use std::path::{Path, PathBuf};

/// Validated settings (`noprim_core.settings.Settings`).
#[derive(Clone, Debug)]
pub struct Settings {}

/// `str(error)` of whatever `_settings` in main.py catches (OSError, TOMLDecodeError,
/// ValidationError), byte for byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsError(pub String);

impl Settings {
    /// `Settings.model_validate(document)`: keys may be aliases (`extend-select`) or
    /// field names (`extend_select`), as `populate_by_name=True` allows.
    pub fn validate(document: &serde_json::Map<String, serde_json::Value>) -> Result<Settings, SettingsError> {
        let _ = document;
        todo!("agent C")
    }

    /// `Settings.model_dump()`: keyed by field name, in declaration order.
    pub fn dump(&self) -> serde_json::Map<String, serde_json::Value> {
        todo!("agent C")
    }

    /// Field names in declaration order, with their description and whether repeatable
    /// (what `_help` in main.py computes).
    pub fn fields() -> Vec<(&'static str, &'static str, bool)> {
        todo!("agent C")
    }
}

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub settings: Settings,
    pub anchor: Option<PathBuf>,
}

impl LoadedSettings {
    pub fn empty() -> LoadedSettings {
        todo!("agent C")
    }

    pub fn excludes(&self) -> Vec<String> {
        todo!("agent C")
    }

    pub fn for_file(&self, file: &SourceFile) -> CheckConfig {
        let _ = file;
        todo!("agent C")
    }
}

/// `load_settings(ExistingDirectory(start))`.
pub fn load_settings(start: &Path) -> Result<LoadedSettings, SettingsError> {
    let _ = start;
    todo!("agent C")
}
