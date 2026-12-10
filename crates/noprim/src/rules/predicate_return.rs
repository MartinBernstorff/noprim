//! Port of `noprim_core.rules.predicate_return`.
use crate::annotations::text_is_exactly;
use crate::model::{CheckConfig, Site, Surface, SymbolName};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM007: a function returning a bare `bool`.
pub const PREDICATE_RETURN: Rule = Rule {
    code: "NOPRIM007",
    name: "predicate-return",
    example: "def is_ready() -> bool",
    in_preset: None,
    applies,
    message: generic_message,
};

/// Whether a site is a return annotated with exactly `bool`.
#[must_use]
pub fn returns_a_bare_bool(site: &Site) -> bool {
    site.surface == Surface::Return
        && text_is_exactly(&site.annotation, &SymbolName("bool".to_owned()))
}

fn applies(site: &Site, config: &CheckConfig) -> bool {
    returns_a_bare_bool(site) && config.denied.matches(&site.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;
    use crate::rules::rule::testing::{config, default_denied_without, site};

    fn applies_to(surface: Surface, annotation: &str, config: &CheckConfig) -> bool {
        PREDICATE_RETURN.applies(&site(surface, "is_ready", annotation), config)
    }

    #[test]
    fn applies_to_a_bare_bool_return() {
        for annotation in ["bool", "'bool'"] {
            assert!(
                applies_to(Surface::Return, annotation, &config()),
                "{annotation}"
            );
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Return, "bool | None"),
            (Surface::Return, "list[bool]"),
            (Surface::Parameter, "bool"),
            (Surface::Attribute, "bool"),
        ] {
            assert!(
                !applies_to(surface, annotation, &config()),
                "{surface} {annotation}"
            );
        }
    }

    #[test]
    fn allowing_bool_takes_predicates_off_the_table() {
        assert!(!applies_to(
            Surface::Return,
            "bool",
            &default_denied_without("bool")
        ));
    }

    #[test]
    fn is_outside_the_core_preset() {
        assert!(!rules::core_selection().contains(&PREDICATE_RETURN.code()));
    }
}
