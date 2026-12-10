//! Port of `noprim_core.rules.primitive_parameter`.
use crate::annotations::names_in_text;
use crate::model::{CheckConfig, Owner, Preset, Site, Surface, Violation};
use crate::rules::rule::{Rule, generic_message};

/// NOPRIM001: a parameter annotated with a denied primitive type.
pub const PRIMITIVE_PARAMETER: Rule = Rule {
    code: "NOPRIM001",
    name: "primitive-parameter",
    example: "def send(to: str) -> None",
    in_preset: Some(Preset::Core),
    applies,
    message,
};

fn applies(site: &Site, config: &CheckConfig) -> bool {
    site.surface == Surface::Parameter && config.denied.matches(&site.names)
}

// A bare bool flag has no other spelling, so it is the one case with nothing to
// recommend — and the one the typer exemption covers.
fn has_an_alternative(violation: &Violation) -> bool {
    violation.owner == Owner::Typer && !names_in_text(&violation.annotation).are_only("bool")
}

fn message(violation: &Violation) -> String {
    let generic = generic_message(violation);
    if has_an_alternative(violation) {
        return format!(
            "{generic}; Typer renders an enum.Enum natively, \
             and typer.Option(parser=...) takes any type"
        );
    }
    generic
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AnnotationText, Filename, Qualname};
    use crate::rules::rule::testing::{config, denying, site};

    fn applies_to(surface: Surface, annotation: &str, config: &CheckConfig) -> bool {
        PRIMITIVE_PARAMETER.applies(&site(surface, "f.x", annotation), config)
    }

    #[test]
    fn applies_to_a_denied_type_on_a_parameter() {
        for annotation in ["str", "list[str]", "str | None"] {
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
            (Surface::Parameter, "Any"),
            (Surface::Return, "str"),
            (Surface::Attribute, "str"),
        ] {
            assert!(
                !applies_to(surface, annotation, &config()),
                "{surface} {annotation}"
            );
        }
    }

    #[test]
    fn follows_the_configured_deny_list() {
        let config = denying(&["Name"]);
        assert!(applies_to(Surface::Parameter, "Name", &config));
        assert!(!applies_to(Surface::Parameter, "str", &config));
    }

    fn message_for(annotation: &str, owner: Owner) -> String {
        PRIMITIVE_PARAMETER.message(&Violation {
            filename: Filename("cli.py".into()),
            code: PRIMITIVE_PARAMETER.code(),
            line: 1,
            column: 1,
            surface: Surface::Parameter,
            qualname: Qualname("ship.env".into()),
            annotation: AnnotationText(annotation.into()),
            owner,
        })
    }

    #[test]
    fn a_typer_parameter_is_told_what_to_use_instead() {
        assert_eq!(
            message_for("str", Owner::Typer),
            "parameter \"env\" is annotated \"str\"; Typer renders an enum.Enum natively, \
             and typer.Option(parser=...) takes any type"
        );
    }

    #[test]
    fn everything_else_keeps_the_generic_message() {
        for (annotation, owner) in [
            ("bool", Owner::Typer),
            ("Annotated[bool, typer.Option()]", Owner::Typer),
            ("str", Owner::Author),
        ] {
            assert_eq!(
                message_for(annotation, owner),
                format!("parameter \"env\" is annotated \"{annotation}\"")
            );
        }
    }
}
