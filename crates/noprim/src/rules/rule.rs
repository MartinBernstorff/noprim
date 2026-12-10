use crate::model::{CheckConfig, Preset, RuleCode, Site, Surface, Violation};
use core::fmt;

#[derive(Clone, Copy)]
pub struct Rule {
    pub code: &'static str,
    pub name: &'static str,
    pub example: &'static str,
    pub in_preset: Option<Preset>,
    pub applies: fn(&Site, &CheckConfig) -> bool,
    pub message: fn(&Violation) -> String,
}

impl Rule {
    #[must_use]
    pub fn code(&self) -> RuleCode {
        RuleCode(self.code.to_owned())
    }

    #[must_use]
    pub fn applies(&self, site: &Site, config: &CheckConfig) -> bool {
        (self.applies)(site, config)
    }

    #[must_use]
    pub fn message(&self, violation: &Violation) -> String {
        (self.message)(violation)
    }
}

impl fmt::Debug for Rule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Rule")
            .field("code", &self.code)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[must_use]
pub fn generic_message(violation: &Violation) -> String {
    let name = violation.qualname.leaf().0;
    let annotation = &violation.annotation.0;
    match violation.surface {
        Surface::Parameter => format!("parameter \"{name}\" is annotated \"{annotation}\""),
        Surface::Return => format!("return type is annotated \"{annotation}\""),
        Surface::Attribute => format!("attribute \"{name}\" is annotated \"{annotation}\""),
    }
}

#[cfg(test)]
pub mod testing {
    use crate::annotations::names_in_text;
    use crate::model::{
        AnnotationText, CheckConfig, ClassChain, NameSet, Owner, Qualname, Site, Surface,
        default_denied_types,
    };

    use crate::rules::core_selection;

    #[must_use]
    pub fn site(surface: Surface, qualname: &str, annotation: &str) -> Site {
        let text = AnnotationText(annotation.to_owned());
        Site {
            line: 1,
            column: 1,
            surface,
            qualname: Qualname(qualname.to_owned()),
            names: names_in_text(&text),
            annotation: text,
            owner: Owner::Author,
            enclosing_classes: ClassChain::default(),
        }
    }

    #[must_use]
    pub fn config() -> CheckConfig {
        CheckConfig::new(core_selection())
    }

    #[must_use]
    pub fn denying(names: &[&str]) -> CheckConfig {
        CheckConfig {
            denied: NameSet(names.iter().map(ToString::to_string).collect()),
            ..config()
        }
    }

    #[must_use]
    pub fn default_denied_without(name: &str) -> CheckConfig {
        let mut denied = default_denied_types();
        let _was_denied: bool = denied.0.remove(name);
        CheckConfig { denied, ..config() }
    }
}
