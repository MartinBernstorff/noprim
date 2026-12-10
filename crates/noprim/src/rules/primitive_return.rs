//! Port of `noprim_core.rules.primitive_return`.
use crate::model::{CheckConfig, Preset, Site, Surface};
use crate::rules::predicate_return::returns_a_bare_bool;
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM002: a return annotated with a denied primitive type.
pub const PRIMITIVE_RETURN: Rule = Rule {
    code: "NOPRIM002",
    name: "primitive-return",
    example: "def total() -> int",
    in_preset: Some(Preset::Core),
    applies,
    message: generic_message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Return
        && config.denied.matches(&site.names)
        // A bare bool return belongs to the predicate rule, which opts in separately.
        && !returns_a_bare_bool(site)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::rule::testing::{config, site};

    fn applies_to(surface: Surface, annotation: &str) -> bool {
        PRIMITIVE_RETURN.applies(&site(surface, "f", annotation), &config())
    }

    #[test]
    fn applies_to_a_denied_type_on_a_return() {
        for annotation in ["int", "list[bool]", "bool | None"] {
            assert!(applies_to(Surface::Return, annotation), "{annotation}");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Return, "Name"),
            (Surface::Return, "bool"),
            (Surface::Return, "'bool'"),
            (Surface::Parameter, "int"),
            (Surface::Attribute, "int"),
        ] {
            assert!(!applies_to(surface, annotation), "{surface} {annotation}");
        }
    }
}
