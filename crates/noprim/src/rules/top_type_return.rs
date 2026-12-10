//! Port of `noprim_core.rules.top_type_return`.
use crate::model::{CheckConfig, Preset, Site, Surface};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM005: a return annotated with a top type such as `Any`.
pub const TOP_TYPE_RETURN: Rule = Rule {
    code: "NOPRIM005",
    name: "top-type-return",
    example: "def payload() -> Any",
    in_preset: Some(Preset::All),
    applies,
    message: generic_message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Return && config.top_types.matches(&site.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;
    use crate::rules::rule::testing::{config, site};

    fn applies_to(surface: Surface, annotation: &str) -> bool {
        TOP_TYPE_RETURN.applies(&site(surface, "f", annotation), &config())
    }

    #[test]
    fn applies_to_a_top_type() {
        for annotation in ["Any", "object", "dict[str, Any]"] {
            assert!(applies_to(Surface::Return, annotation), "{annotation}");
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Return, "Name"),
            (Surface::Return, "str"),
            (Surface::Parameter, "Any"),
            (Surface::Attribute, "Any"),
        ] {
            assert!(!applies_to(surface, annotation), "{surface} {annotation}");
        }
    }

    #[test]
    fn is_outside_the_core_preset() {
        assert!(!rules::core_selection().contains(&TOP_TYPE_RETURN.code()));
    }
}
