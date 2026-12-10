//! OWNER: agent B. Port of `noprim_core.rules` (registry, presets, selection, rules).
//!
//! `Preset`, `RuleCode`, `Selector` and `Selection` live in `model.rs`; this module is
//! the registry (`noprim_core.rules.registry`) and one file per rule.
pub mod predicate_return;
pub mod primitive_attribute;
pub mod primitive_parameter;
pub mod primitive_return;
pub mod rule;
pub mod top_type_attribute;
pub mod top_type_parameter;
pub mod top_type_return;

use crate::model::{Preset, RuleCode, Selection, Selector};
pub use rule::Rule;

/// Registry order is the order rules fire in at one site, so it is output order.
pub static RULES: [Rule; 7] = [
    primitive_parameter::PRIMITIVE_PARAMETER,
    primitive_return::PRIMITIVE_RETURN,
    primitive_attribute::PRIMITIVE_ATTRIBUTE,
    top_type_parameter::TOP_TYPE_PARAMETER,
    top_type_return::TOP_TYPE_RETURN,
    top_type_attribute::TOP_TYPE_ATTRIBUTE,
    predicate_return::PREDICATE_RETURN,
];

/// `UnknownSelectorError` text.
fn unknown_selectors(selectors: &[&Selector]) -> String {
    let spelled: Vec<&str> = selectors
        .iter()
        .map(|selector| selector.0.as_str())
        .collect();
    format!("no rule matches: {}", spelled.join(", "))
}

/// Port of `rule_for`. Err is the `UnknownRuleCodeError` message.
pub fn rule_for(code: &RuleCode) -> Result<&'static Rule, String> {
    RULES
        .iter()
        .find(|rule| rule.code == code.0)
        .ok_or_else(|| format!("no rule with code {}", code.0))
}

fn selection_of<'a>(members: impl Iterator<Item = &'a Rule>) -> Selection {
    Selection(members.map(Rule::code).collect())
}

pub fn core_selection() -> Selection {
    selection_of(
        RULES
            .iter()
            .filter(|rule| rule.in_preset == Some(Preset::Core)),
    )
}

pub fn all_selection() -> Selection {
    selection_of(RULES.iter().filter(|rule| rule.in_preset.is_some()))
}

pub fn preset_selection(preset: Preset) -> Selection {
    match preset {
        Preset::Core => core_selection(),
        Preset::All => all_selection(),
    }
}

fn matches_any(code: &RuleCode, selectors: &[Selector]) -> bool {
    selectors.iter().any(|selector| selector.matches(code))
}

fn selected(selectors: &[Selector]) -> Selection {
    selection_of(
        RULES
            .iter()
            .filter(|rule| matches_any(&rule.code(), selectors)),
    )
}

/// Port of `validate_selectors`.
///
/// A selector that names no rule is a typo, and silently doing nothing is the failure
/// this validation exists to prevent.
pub fn validate_selectors(selectors: &[Selector]) -> Result<(), String> {
    let unknown: Vec<&Selector> = selectors
        .iter()
        .filter(|selector| selected(std::slice::from_ref(*selector)).0.is_empty())
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(unknown_selectors(&unknown))
    }
}

/// Port of `registry.selection`. Err is the `UnknownSelectorError` message,
/// e.g. "no rule matches: NOPRIM999".
pub fn selection(
    preset: Preset,
    select: Option<&[Selector]>,
    extend: &[Selector],
    ignore: &[Selector],
) -> Result<Selection, String> {
    validate_selectors(extend)?;
    validate_selectors(ignore)?;
    if let Some(select) = select {
        validate_selectors(select)?;
    }
    let chosen = match select {
        None => preset_selection(preset),
        Some(select) => selected(select),
    };
    let ignored = selected(ignore);
    Ok(Selection(
        chosen
            .0
            .union(&selected(extend).0)
            .filter(|code| !ignored.contains(code))
            .cloned()
            .collect(),
    ))
}

/// The message a rule words for a violation (`Rule.message`).
///
/// Python raises `UnknownRuleCodeError` for a code no rule owns; every violation is
/// stamped by a registered rule, so that cannot happen, and the generic wording stands in.
pub fn message(violation: &crate::model::Violation) -> String {
    match rule_for(&violation.code) {
        Ok(rule) => rule.message(violation),
        Err(_) => rule::generic_message(violation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn selectors(names: &[&str]) -> Vec<Selector> {
        names
            .iter()
            .map(|name| Selector(name.to_string()))
            .collect()
    }

    fn codes(names: &[&str]) -> Selection {
        Selection(
            names
                .iter()
                .map(|name| RuleCode(name.to_string()))
                .collect(),
        )
    }

    fn every_code() -> Selection {
        selection_of(RULES.iter())
    }

    #[test]
    fn every_code_is_unique() {
        assert_eq!(every_code().0.len(), RULES.len());
    }

    #[test]
    fn every_name_is_unique() {
        let names: BTreeSet<&str> = RULES.iter().map(|rule| rule.name).collect();
        assert_eq!(names.len(), RULES.len());
    }

    #[test]
    fn every_rule_describes_itself() {
        for rule in &RULES {
            assert!(!rule.name.trim().is_empty());
            assert_eq!(
                rule.example.trim().lines().collect::<Vec<_>>(),
                [rule.example]
            );
        }
    }

    #[test]
    fn registry_order_and_metadata_match_python() {
        let rows: Vec<(&str, &str, &str, Option<&str>)> = RULES
            .iter()
            .map(|rule| {
                (
                    rule.code,
                    rule.name,
                    rule.example,
                    rule.in_preset.map(Preset::as_str),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "NOPRIM001",
                    "primitive-parameter",
                    "def send(to: str) -> None",
                    Some("core")
                ),
                (
                    "NOPRIM002",
                    "primitive-return",
                    "def total() -> int",
                    Some("core")
                ),
                (
                    "NOPRIM003",
                    "primitive-attribute",
                    "class Order: id: str",
                    Some("core")
                ),
                (
                    "NOPRIM004",
                    "top-type-parameter",
                    "def send(to: Any) -> None",
                    Some("all")
                ),
                (
                    "NOPRIM005",
                    "top-type-return",
                    "def payload() -> Any",
                    Some("all")
                ),
                (
                    "NOPRIM006",
                    "top-type-attribute",
                    "class Order: meta: Any",
                    Some("all")
                ),
                (
                    "NOPRIM007",
                    "predicate-return",
                    "def is_ready() -> bool",
                    None
                ),
            ]
        );
    }

    #[test]
    fn the_core_preset_is_the_primitive_rules() {
        assert_eq!(
            core_selection(),
            codes(&["NOPRIM001", "NOPRIM002", "NOPRIM003"])
        );
    }

    #[test]
    fn a_preset_is_the_base_selection() {
        assert_eq!(
            selection(Preset::Core, None, &[], &[]),
            Ok(core_selection())
        );
        assert_eq!(selection(Preset::All, None, &[], &[]), Ok(all_selection()));
    }

    #[test]
    fn an_opt_in_rule_is_in_no_preset() {
        assert!(!all_selection().contains(&RuleCode("NOPRIM007".into())));
    }

    #[test]
    fn select_replaces_the_preset() {
        let chosen = selection(Preset::Core, Some(&selectors(&["NOPRIM007"])), &[], &[]);
        assert_eq!(chosen, Ok(codes(&["NOPRIM007"])));
    }

    #[test]
    fn a_selector_is_a_prefix() {
        let chosen = selection(Preset::Core, Some(&selectors(&["NOPRIM"])), &[], &[]);
        assert_eq!(chosen, Ok(every_code()));
    }

    #[test]
    fn ignore_subtracts_from_the_preset() {
        let chosen = selection(Preset::Core, None, &[], &selectors(&["NOPRIM002"]));
        assert_eq!(chosen, Ok(codes(&["NOPRIM001", "NOPRIM003"])));
    }

    #[test]
    fn ignore_wins_over_select() {
        let chosen = selection(
            Preset::Core,
            Some(&selectors(&["NOPRIM"])),
            &[],
            &selectors(&["NOPRIM00"]),
        );
        assert_eq!(chosen, Ok(Selection::default()));
    }

    #[test]
    fn extend_select_adds_to_the_preset() {
        let chosen = selection(Preset::Core, None, &selectors(&["NOPRIM004"]), &[]);
        assert_eq!(
            chosen,
            Ok(codes(&["NOPRIM001", "NOPRIM002", "NOPRIM003", "NOPRIM004"]))
        );
    }

    #[test]
    fn a_selector_that_names_no_rule_is_rejected() {
        let unknown = selectors(&["NOPRIM999"]);
        assert_eq!(
            selection(Preset::Core, Some(&unknown), &[], &[]),
            Err("no rule matches: NOPRIM999".into())
        );
        assert_eq!(
            selection(Preset::Core, None, &unknown, &[]),
            Err("no rule matches: NOPRIM999".into())
        );
        assert_eq!(
            selection(Preset::Core, None, &[], &selectors(&["XYZ"])),
            Err("no rule matches: XYZ".into())
        );
    }

    #[test]
    fn every_unknown_selector_of_the_first_bad_group_is_named() {
        // extend is validated before ignore, and both before select.
        assert_eq!(
            selection(
                Preset::Core,
                Some(&selectors(&["S1"])),
                &selectors(&["NOPRIM001", "E1", "E2"]),
                &selectors(&["I1"]),
            ),
            Err("no rule matches: E1, E2".into())
        );
        assert_eq!(
            selection(
                Preset::Core,
                Some(&selectors(&["S1"])),
                &[],
                &selectors(&["I1"])
            ),
            Err("no rule matches: I1".into())
        );
        assert_eq!(validate_selectors(&selectors(&["", "NOPRIM"])), Ok(()));
    }

    #[test]
    fn rule_for_finds_the_rule_that_owns_a_code() {
        assert_eq!(
            rule_for(&RuleCode("NOPRIM001".into())).unwrap().code,
            "NOPRIM001"
        );
    }

    #[test]
    fn rule_for_rejects_a_code_no_rule_owns() {
        assert_eq!(
            rule_for(&RuleCode("NOPRIM999".into())).unwrap_err(),
            "no rule with code NOPRIM999"
        );
    }
}
