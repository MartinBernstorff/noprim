//! Port of `noprim_core.rules.primitive_attribute`.
use crate::model::{CheckConfig, Preset, Site, Surface};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM003: a class attribute annotated with a denied primitive type.
pub const PRIMITIVE_ATTRIBUTE: Rule = Rule {
    code: "NOPRIM003",
    name: "primitive-attribute",
    example: "class Order: id: str",
    in_preset: Some(Preset::Core),
    applies,
    message: generic_message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Attribute && config.denied.matches(&site.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::rule::testing::{config, site};

    fn applies_to(surface: Surface, annotation: &str) -> bool {
        PRIMITIVE_ATTRIBUTE.applies(&site(surface, "Thing.count", annotation), &config())
    }

    #[test]
    fn applies_to_a_denied_type_on_an_attribute() {
        for annotation in ["int", "ClassVar[int]", "bool"] {
            assert!(applies_to(Surface::Attribute, annotation), "{annotation}");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Attribute, "Name"),
            (Surface::Parameter, "int"),
            (Surface::Return, "int"),
        ] {
            assert!(!applies_to(surface, annotation), "{surface} {annotation}");
        }
    }
}
