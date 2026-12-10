//! Value objects shared across modules.
//!
//! Mirrors the Python value objects in
//! `noprim_core.{site,violation,config,suppression,baseline,rules.code}` and
//! `noprim_io.{check,paths}`. Owned by the integrator: change only by agreement.

use core::cmp::Ordering;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::gitignore::PathSpec;

// ---------------------------------------------------------------- site / violation

/// A file name as reported: the path as the user spelled it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Filename(pub String);

/// A dotted qualified name, such as `Outer.Inner.method`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Qualname(pub String);

impl Qualname {
    /// `name` nested inside this qualname.
    #[must_use]
    pub fn child(&self, name: &Self) -> Self {
        if self.0.is_empty() {
            name.clone()
        } else {
            Self(format!("{}.{}", self.0, name.0))
        }
    }

    /// The last dotted component.
    #[must_use]
    pub fn leaf(&self) -> Self {
        Self(self.0.rsplit('.').next().unwrap_or("").to_owned())
    }
}

/// The classes enclosing a site, outermost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassChain(pub Vec<Qualname>);

impl ClassChain {
    /// This chain with `name` appended as the innermost class.
    #[must_use]
    pub fn child(&self, name: &Qualname) -> Self {
        let mut chain = self.0.clone();
        chain.push(name.clone());
        Self(chain)
    }

    /// The outermost class is the one the module declares; every class below it is inner.
    #[must_use]
    pub fn inner(&self) -> Self {
        Self(self.0.iter().skip(1).cloned().collect())
    }
}

/// Who decides a signature: its author, or a framework that dictates it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Owner {
    /// The code's author.
    #[default]
    Author,
    /// A pytest fixture or test.
    Pytest,
    /// A Typer command.
    Typer,
}

impl Owner {
    /// The `StrEnum` value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Pytest => "pytest",
            Self::Typer => "typer",
        }
    }
}

/// Where an annotation sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Surface {
    /// A function parameter.
    Parameter,
    /// A function return.
    Return,
    /// A class attribute.
    Attribute,
}

impl Surface {
    /// The `StrEnum` value, as written into baselines and JSON.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parameter => "parameter",
            Self::Return => "return",
            Self::Attribute => "attribute",
        }
    }

    /// The surface whose `StrEnum` value is `value`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "parameter" => Some(Self::Parameter),
            "return" => Some(Self::Return),
            "attribute" => Some(Self::Attribute),
            _ => None,
        }
    }
}

impl fmt::Display for Surface {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// `ast.unparse` text of an annotation. Part of the baseline key, so it must match
/// `CPython`'s `ast.unparse` byte for byte.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnnotationText(pub String);

/// The name of a symbol, as written.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolName(pub String);

/// The type names an annotation mentions (see `annotations::names_in`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeNames(pub BTreeSet<String>);

impl TypeNames {
    /// Whether `name` is the only name mentioned.
    #[must_use]
    pub fn are_only(&self, name: &str) -> bool {
        self.0.len() == 1 && self.0.contains(name)
    }
}

/// 1-based line, 1-based column (`CPython` `col_offset + 1`, where `col_offset` is the
/// UTF-8 byte offset within the line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
    /// Where the annotation sits.
    pub surface: Surface,
    /// The annotated name's qualified name.
    pub qualname: Qualname,
    /// The annotation's `ast.unparse` text.
    pub annotation: AnnotationText,
    /// The type names the annotation mentions.
    pub names: TypeNames,
    /// Who decides the signature.
    pub owner: Owner,
    /// The classes enclosing the site.
    pub enclosing_classes: ClassChain,
}

/// A rule code such as `NOPRIM001`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuleCode(pub String);

/// One rule broken at one site.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Violation {
    /// The file it is in.
    pub filename: Filename,
    /// The rule broken.
    pub code: RuleCode,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
    /// Where the annotation sits.
    pub surface: Surface,
    /// The annotated name's qualified name.
    pub qualname: Qualname,
    /// The annotation's `ast.unparse` text.
    pub annotation: AnnotationText,
    /// Who decides the signature.
    pub owner: Owner,
}

// ---------------------------------------------------------------- selection / config

/// A prefix, as in ruff: "NOPRIM" names every rule, "NOPRIM001" one of them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector(pub String);

impl Selector {
    /// Whether `code` starts with this prefix.
    #[must_use]
    pub fn matches(&self, code: &RuleCode) -> bool {
        code.0.starts_with(&self.0)
    }
}

/// The rule codes a run checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(pub BTreeSet<RuleCode>);

impl Selection {
    /// Whether `code` is selected.
    #[must_use]
    pub fn contains(&self, code: &RuleCode) -> bool {
        self.0.contains(code)
    }
}

/// A named starting selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    /// The core rules.
    Core,
    /// Every rule.
    All,
}

impl Preset {
    /// The value as written in configuration.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::All => "all",
        }
    }
}

/// A set of bare type names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameSet(pub BTreeSet<String>);

impl NameSet {
    /// Whether any of `names` is in the set.
    #[must_use]
    pub fn matches(&self, names: &TypeNames) -> bool {
        names.0.iter().any(|name| self.0.contains(name))
    }
}

/// The primitive types denied by default.
#[must_use]
pub fn default_denied_types() -> NameSet {
    NameSet(
        [
            "int",
            "str",
            "float",
            "bool",
            "bytes",
            "bytearray",
            "complex",
            "Path",
            "PurePath",
            "UUID",
            "datetime",
            "date",
            "time",
            "timedelta",
            "Decimal",
            "Fraction",
            "list",
            "dict",
            "set",
            "frozenset",
            "tuple",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
    )
}

/// The top types denied by default.
#[must_use]
pub fn default_top_types() -> NameSet {
    NameSet(["Any", "object"].into_iter().map(String::from).collect())
}

/// Gitignore-syntax globs over qualnames. Compiled once, on first use.
#[derive(Debug, Default)]
pub struct NamePatterns {
    /// The globs, in order.
    patterns: Vec<String>,
    /// The compiled globs.
    compiled: OnceLock<PathSpec>,
}

impl Clone for NamePatterns {
    fn clone(&self) -> Self {
        Self::new(self.patterns.clone())
    }
}

impl PartialEq for NamePatterns {
    fn eq(&self, other: &Self) -> bool {
        self.patterns == other.patterns
    }
}

impl Eq for NamePatterns {}

impl NamePatterns {
    /// Patterns over `patterns`, compiled lazily.
    #[must_use]
    pub const fn new(patterns: Vec<String>) -> Self {
        Self {
            patterns,
            compiled: OnceLock::new(),
        }
    }

    /// The compiled globs.
    fn spec(&self) -> &PathSpec {
        self.compiled
            .get_or_init(|| PathSpec::from_lines(&self.patterns))
    }

    /// Whether there are no patterns.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Whether `name` matches any pattern.
    #[must_use]
    pub fn matches(&self, name: &Qualname) -> bool {
        self.spec().match_file(&name.0)
    }

    /// Whether any of `names` matches any pattern.
    #[must_use]
    pub fn matches_any(&self, names: &ClassChain) -> bool {
        names.0.iter().any(|name| self.matches(name))
    }

    /// These patterns followed by `other`'s.
    #[must_use]
    pub fn joined(&self, other: &Self) -> Self {
        let mut patterns = self.patterns.clone();
        patterns.extend(other.patterns.iter().cloned());
        Self::new(patterns)
    }
}

/// Everything the checker needs to know about one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckConfig {
    /// The rules checked.
    pub selection: Selection,
    /// The denied primitive types.
    pub denied: NameSet,
    /// The denied top types.
    pub top_types: NameSet,
    /// Parameter names never reported.
    pub ignored_parameter_names: NamePatterns,
    /// Attribute names never reported.
    pub ignored_attribute_names: NamePatterns,
    /// Inner classes never reported.
    pub ignored_inner_classes: NamePatterns,
    /// Whether Typer command parameters are exempt.
    pub exempt_typer_args: bool,
    /// Base classes treated like `RootModel`.
    pub extend_root_models: Vec<String>,
}

impl CheckConfig {
    /// The defaults, checking `selection`.
    #[must_use]
    pub fn new(selection: Selection) -> Self {
        Self {
            selection,
            denied: default_denied_types(),
            top_types: default_top_types(),
            ignored_parameter_names: NamePatterns::default(),
            ignored_attribute_names: NamePatterns::default(),
            ignored_inner_classes: NamePatterns::default(),
            exempt_typer_args: false,
            extend_root_models: Vec::new(),
        }
    }
}

// ---------------------------------------------------------------- suppression

/// Why a violation was not reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SuppressionReason {
    /// A suppression comment on the line.
    Comment,
    /// A file-level suppression comment.
    FileComment,
    /// A configured ignored name.
    IgnoredName,
    /// A configured ignored inner class.
    InnerClass,
    /// Pytest owns the signature.
    Pytest,
    /// Typer owns the signature.
    Typer,
    /// The baseline records it.
    Baseline,
}

impl SuppressionReason {
    /// The value as written in output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::FileComment => "file-comment",
            Self::IgnoredName => "ignored-name",
            Self::InnerClass => "inner-class",
            Self::Pytest => "pytest",
            Self::Typer => "typer",
            Self::Baseline => "baseline",
        }
    }

    /// Framework ownership is structural; it is not counted with what the author wrote.
    #[must_use]
    pub const fn requested(self) -> bool {
        !matches!(self, Self::Pytest | Self::Typer)
    }
}

/// A violation and why it was suppressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuppressedViolation {
    /// The violation.
    pub violation: Violation,
    /// Why it was suppressed.
    pub reason: SuppressionReason,
}

/// Violations split into reported and suppressed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuppressionOutcome {
    /// Still reported.
    pub reported: Vec<Violation>,
    /// Suppressed, with reasons.
    pub suppressed: Vec<SuppressedViolation>,
}

// ---------------------------------------------------------------- check report (io)

/// A path as the user spelled it, normalised the way `pathlib.Path` normalises
/// (see `paths::pure_path`). `Display` must equal Python's `str(path)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceFile(pub PathBuf);

/// A file that could not be checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    /// The file.
    pub filename: Filename,
    /// 1-based line.
    pub line: u32,
    /// 1-based column.
    pub column: u32,
    /// Already prefixed: "syntax error: ..." or "decode error: ...".
    pub message: String,
}

/// The result of checking a set of paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// Reported violations.
    pub violations: Vec<Violation>,
    /// Files that could not be checked.
    pub errors: Vec<FileError>,
    /// Every file checked.
    pub checked: Vec<SourceFile>,
    /// Suppressed violations.
    pub suppressed: Vec<SuppressedViolation>,
}

// ---------------------------------------------------------------- baseline (core)

/// Ordered like Python's `BaselineKey.__lt__`: filename, qualname, surface,
/// annotation, code. Keep the field order: the derived `Ord` depends on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BaselineKey {
    /// The file.
    pub filename: Filename,
    /// The annotated name's qualified name.
    pub qualname: Qualname,
    /// Where the annotation sits.
    pub surface: SurfaceKey,
    /// The annotation's `ast.unparse` text.
    pub annotation: AnnotationText,
    /// The rule broken.
    pub code: RuleCode,
}

/// A surface ordered by its string value, as Python's `str(surface)` comparison does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceKey(pub Surface);

impl PartialOrd for SurfaceKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SurfaceKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.as_str().cmp(other.0.as_str())
    }
}

/// A baseline: the violations it accepts.
pub type Baseline = BTreeSet<BaselineKey>;

/// A violation with its baseline key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyedViolation {
    /// Its baseline key.
    pub key: BaselineKey,
    /// The violation.
    pub violation: Violation,
}

/// Violations after applying a baseline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaselineOutcome {
    /// Still reported.
    pub reported: Vec<Violation>,
    /// Accepted by the baseline.
    pub suppressed: Vec<SuppressedViolation>,
    /// Sorted.
    pub stale: Vec<BaselineKey>,
    /// The baseline as it would be written now.
    pub regenerated: Baseline,
    /// The files the run covered.
    pub touched: BTreeSet<Filename>,
}

/// Unused placeholder so `BTreeMap` stays imported for modules that extend this file.
pub type ByFile = BTreeMap<Filename, Baseline>;
