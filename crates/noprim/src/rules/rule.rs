//! Port of `noprim_core.rules.rule`.
use crate::model::{CheckConfig, Preset, RuleCode, Site, Surface, Violation};

/// A rule: its identity, the signature it flags (rendered into the README's table), the
/// preset that turns it on, and when it fires.
pub struct Rule {
    pub code: &'static str,
    pub name: &'static str,
    /// One line: the rendered table gives it one row.
    pub example: &'static str,
    /// `None` is a rule no preset turns on; only `select` or `extend-select` reach it.
    pub in_preset: Option<Preset>,
    pub(crate) applies: fn(&Site, &CheckConfig) -> bool,
    pub(crate) message: fn(&Violation) -> String,
}

impl Rule {
    pub fn code(&self) -> RuleCode {
        RuleCode(self.code.to_string())
    }

    pub fn applies(&self, site: &Site, config: &CheckConfig) -> bool {
        (self.applies)(site, config)
    }

    /// `Rule.message(violation).root`.
    pub fn message(&self, violation: &Violation) -> String {
        (self.message)(violation)
    }
}

impl std::fmt::Debug for Rule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rule")
            .field("code", &self.code)
            .field("name", &self.name)
            .finish()
    }
}

/// The `Rule` protocol's default `message`.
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
pub(crate) mod testing {
    use crate::annotations::names_in_text;
    use crate::model::{
        AnnotationText, CheckConfig, ClassChain, NameSet, Owner, Qualname, Site, Surface,
    };

    pub fn site(surface: Surface, qualname: &str, annotation: &str) -> Site {
        let annotation = AnnotationText(annotation.to_string());
        Site {
            line: 1,
            column: 1,
            surface,
            qualname: Qualname(qualname.to_string()),
            names: names_in_text(&annotation),
            annotation,
            owner: Owner::Author,
            enclosing_classes: ClassChain::default(),
        }
    }

    pub fn config() -> CheckConfig {
        CheckConfig::new(crate::rules::core_selection())
    }

    pub fn denying(names: &[&str]) -> CheckConfig {
        CheckConfig {
            denied: NameSet(names.iter().map(|s| s.to_string()).collect()),
            ..config()
        }
    }

    pub fn default_denied_without(name: &str) -> CheckConfig {
        let mut denied = crate::model::default_denied_types();
        denied.0.remove(name);
        CheckConfig { denied, ..config() }
    }
}
