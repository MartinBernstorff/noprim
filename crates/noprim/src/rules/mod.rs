//! OWNER: agent B. Port of `noprim_core.rules` (registry, presets, selection, rules).
use crate::model::{Preset, Selection, Selector};

/// Port of `registry.selection`. Err is the `UnknownSelectorError` message,
/// e.g. "no rule matches: NOPRIM999".
pub fn selection(
    preset: Preset,
    select: Option<&[Selector]>,
    extend: &[Selector],
    ignore: &[Selector],
) -> Result<Selection, String> {
    let _ = (preset, select, extend, ignore);
    todo!("agent B")
}

/// Port of `validate_selectors`.
pub fn validate_selectors(selectors: &[Selector]) -> Result<(), String> {
    let _ = selectors;
    todo!("agent B")
}

/// The message a rule words for a violation (`Rule.message`).
pub fn message(violation: &crate::model::Violation) -> String {
    let _ = violation;
    todo!("agent B")
}
