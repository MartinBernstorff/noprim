pub mod predicate_return;
pub mod primitive_attribute;
pub mod primitive_parameter;
pub mod primitive_return;
pub mod rule;
pub mod top_type_attribute;
pub mod top_type_parameter;
pub mod top_type_return;

use crate::model::{Preset, RuleCode, Selection, Selector, Violation};
use core::slice;
pub use rule::Rule;

pub static RULES: [Rule; 7] = [
    primitive_parameter::PRIMITIVE_PARAMETER,
    primitive_return::PRIMITIVE_RETURN,
    primitive_attribute::PRIMITIVE_ATTRIBUTE,
    top_type_parameter::TOP_TYPE_PARAMETER,
    top_type_return::TOP_TYPE_RETURN,
    top_type_attribute::TOP_TYPE_ATTRIBUTE,
    predicate_return::PREDICATE_RETURN,
];

fn unknown_selectors(selectors: &[&Selector]) -> String {
    let spelled: Vec<&str> = selectors
        .iter()
        .map(|selector| selector.0.as_str())
        .collect();
    format!("no rule matches: {}", spelled.join(", "))
}

pub fn rule_for(code: &RuleCode) -> Result<&'static Rule, String> {
    RULES
        .iter()
        .find(|rule| rule.code == code.0)
        .ok_or_else(|| format!("no rule with code {}", code.0))
}

fn selection_of(members: impl Iterator<Item = &'static Rule>) -> Selection {
    Selection(members.map(Rule::code).collect())
}

#[must_use]
pub fn core_selection() -> Selection {
    selection_of(
        RULES
            .iter()
            .filter(|rule| rule.in_preset == Some(Preset::Core)),
    )
}

#[must_use]
pub fn all_selection() -> Selection {
    selection_of(RULES.iter().filter(|rule| rule.in_preset.is_some()))
}

#[must_use]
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

pub fn validate_selectors(selectors: &[Selector]) -> Result<(), String> {
    let unknown: Vec<&Selector> = selectors
        .iter()
        .filter(|selector| selected(slice::from_ref(*selector)).0.is_empty())
        .collect();
    if unknown.is_empty() {
        Ok(())
    } else {
        Err(unknown_selectors(&unknown))
    }
}

pub fn selection(
    preset: Preset,
    select: Option<&[Selector]>,
    extend: &[Selector],
    ignore: &[Selector],
) -> Result<Selection, String> {
    validate_selectors(extend)?;
    validate_selectors(ignore)?;
    if let Some(selectors) = select {
        validate_selectors(selectors)?;
    }
    let chosen = select.map_or_else(|| preset_selection(preset), selected);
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

#[must_use]
pub fn message(violation: &Violation) -> String {
    rule_for(&violation.code).map_or_else(
        |_| rule::generic_message(violation),
        |rule| rule.message(violation),
    )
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
        let column = |field: fn(&Rule) -> &'static str| RULES.iter().map(field).collect::<Vec<_>>();
        assert_eq!(
            column(|rule| rule.code),
            [
                "NOPRIM001",
                "NOPRIM002",
                "NOPRIM003",
                "NOPRIM004",
                "NOPRIM005",
                "NOPRIM006",
                "NOPRIM007"
            ]
        );
        assert_eq!(
            column(|rule| rule.name),
            [
                "primitive-parameter",
                "primitive-return",
                "primitive-attribute",
                "top-type-parameter",
                "top-type-return",
                "top-type-attribute",
                "predicate-return",
            ]
        );
        assert_eq!(
            column(|rule| rule.example),
            [
                "def send(to: str) -> None",
                "def total() -> int",
                "class Order: id: str",
                "def send(to: Any) -> None",
                "def payload() -> Any",
                "class Order: meta: Any",
                "def is_ready() -> bool",
            ]
        );
        assert_eq!(
            RULES
                .iter()
                .map(|rule| rule.in_preset.map(Preset::as_str))
                .collect::<Vec<_>>(),
            [
                Some("core"),
                Some("core"),
                Some("core"),
                Some("all"),
                Some("all"),
                Some("all"),
                None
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
