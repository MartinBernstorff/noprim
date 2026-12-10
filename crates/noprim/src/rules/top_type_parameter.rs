//! Port of `noprim_core.rules.top_type_parameter`.
use crate::model::{CheckConfig, Preset, Site, Surface};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM004: a parameter annotated with a top type such as `Any`.
pub const TOP_TYPE_PARAMETER: Rule = Rule {
    code: "NOPRIM004",
    name: "top-type-parameter",
    example: "def send(to: Any) -> None",
    in_preset: Some(Preset::All),
    applies,
    message: generic_message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Parameter && config.top_types.matches(&site.names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;
    use crate::rules::rule::testing::{config, denying, site};

    fn applies_to(surface: Surface, annotation: &str, config: &CheckConfig) -> bool {
        TOP_TYPE_PARAMETER.applies(&site(surface, "f.x", annotation), config)
    }

    #[test]
    fn applies_to_a_top_type() {
        for annotation in ["Any", "object", "dict[str, Any]"] {
            assert!(
                applies_to(Surface::Parameter, annotation, &config()),
                "{annotation}"
            );
        }
    }

    #[test]
    fn leaves_everything_else_alone() {
        for (surface, annotation) in [
            (Surface::Parameter, "Name"),
            (Surface::Parameter, "str"),
            (Surface::Return, "Any"),
            (Surface::Attribute, "Any"),
        ] {
            assert!(
                !applies_to(surface, annotation, &config()),
                "{surface} {annotation}"
            );
        }
    }

    #[test]
    fn the_deny_list_does_not_reach_it() {
        let config = denying(&["Name"]);
        assert!(applies_to(Surface::Parameter, "Any", &config));
        assert!(!applies_to(Surface::Parameter, "Name", &config));
    }

    #[test]
    fn is_outside_the_core_preset() {
        assert!(!rules::core_selection().contains(&TOP_TYPE_PARAMETER.code()));
    }
}
