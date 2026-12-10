//! Port of `noprim_core.rules.rule`.
use crate::model::{CheckConfig, Preset, RuleCode, Site, Surface, Violation};
use core::fmt;

/// A rule: its identity, the signature it flags (rendered into the README's table), the
/// preset that turns it on, and when it fires.
#[derive(Clone, Copy)]
pub struct Rule {
    /// The code a violation carries, e.g. `NOPRIM001`.
    pub code: &'static str,
    /// The kebab-case name, e.g. `primitive-parameter`.
    pub name: &'static str,
    /// One line: the rendered table gives it one row.
    pub example: &'static str,
    /// `None` is a rule no preset turns on; only `select` or `extend-select` reach it.
    pub in_preset: Option<Preset>,
    /// Whether the rule fires at a site under a configuration.
    pub applies: fn(&Site, &CheckConfig) -> bool,
    /// The wording of a violation the rule found.
    pub message: fn(&Violation) -> String,
}

impl Rule {
    /// The rule's code as a `RuleCode`.
    #[must_use]
    pub fn code(&self) -> RuleCode {
        RuleCode(self.code.to_owned())
    }

    /// Whether the rule fires at `site` under `config`.
    #[must_use]
    pub fn applies(&self, site: &Site, config: &CheckConfig) -> bool {
        (self.applies)(site, config)
    }

    /// `Rule.message(violation).root`.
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

/// The `Rule` protocol's default `message`.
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

/// Builders the rule tests share.
#[cfg(test)]
pub mod testing {
    use crate::annotations::names_in_text;
    use crate::model::{
        AnnotationText, CheckConfig, ClassChain, NameSet, Owner, Qualname, Site, Surface,
        default_denied_types,
    };

    use crate::rules::core_selection;

    /// A site at 1:1 written by the author.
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

    /// The default configuration under the core preset.
    #[must_use]
    pub fn config() -> CheckConfig {
        CheckConfig::new(core_selection())
    }

    /// The default configuration denying exactly `names`.
    #[must_use]
    pub fn denying(names: &[&str]) -> CheckConfig {
        CheckConfig {
            denied: NameSet(names.iter().map(ToString::to_string).collect()),
            ..config()
        }
    }

    /// The default configuration with `name` no longer denied.
    #[must_use]
    pub fn default_denied_without(name: &str) -> CheckConfig {
        let mut denied = default_denied_types();
        let _was_denied: bool = denied.0.remove(name);
        CheckConfig { denied, ..config() }
    }
}
