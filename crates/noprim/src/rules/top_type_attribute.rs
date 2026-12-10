//! Port of `noprim_core.rules.top_type_attribute`.
use crate::model::{CheckConfig, Preset, Site, Surface};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM006: a class attribute annotated with a top type such as `Any`.
pub const TOP_TYPE_ATTRIBUTE: Rule = Rule {
    code: "NOPRIM006",
    name: "top-type-attribute",
    example: "class Order: meta: Any",
    in_preset: Some(Preset::All),
    applies,
    message: generic_message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Attribute && config.top_types.matches(&site.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;
    use crate::rules::rule::testing::{config, site};

    fn applies_to(surface: Surface, annotation: &str) -> bool {
        TOP_TYPE_ATTRIBUTE.applies(&site(surface, "Thing.payload", annotation), &config())
    }

    #[test]
    fn applies_to_a_top_type() {
        for annotation in ["Any", "object", "dict[str, Any]"] {
            assert!(applies_to(Surface::Attribute, annotation), "{annotation}");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Attribute, "Name"),
            (Surface::Attribute, "str"),
            (Surface::Parameter, "Any"),
            (Surface::Return, "Any"),
        ] {
            assert!(!applies_to(surface, annotation), "{surface} {annotation}");
        }
    }

    #[test]
    fn is_outside_the_core_preset() {
        assert!(!rules::core_selection().contains(&TOP_TYPE_ATTRIBUTE.code()));
    }
}
