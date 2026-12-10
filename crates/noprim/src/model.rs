//! Value objects shared across modules. Mirrors the Python value objects in
//! `noprim_core.{site,violation,config,suppression,baseline,rules.code}` and
//! `noprim_io.{check,paths}`. Owned by the integrator: change only by agreement.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::OnceLock;

// ---------------------------------------------------------------- site / violation

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Filename(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Qualname(pub String);

impl Qualname {
    pub fn child(&self, name: &Qualname) -> Qualname {
        if self.0.is_empty() {
            name.clone()
        } else {
            Qualname(format!("{}.{}", self.0, name.0))
        }
    }

    pub fn leaf(&self) -> Qualname {
        Qualname(self.0.rsplit('.').next().unwrap_or("").to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassChain(pub Vec<Qualname>);

impl ClassChain {
    pub fn child(&self, name: &Qualname) -> ClassChain {
        let mut chain = self.0.clone();
        chain.push(name.clone());
        ClassChain(chain)
    }

    /// The outermost class is the one the module declares; every class below it is inner.
    pub fn inner(&self) -> ClassChain {
        ClassChain(self.0.iter().skip(1).cloned().collect())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Owner {
    #[default]
    Author,
    Pytest,
    Typer,
}

impl Owner {
    pub fn as_str(self) -> &'static str {
        match self {
            Owner::Author => "author",
            Owner::Pytest => "pytest",
            Owner::Typer => "typer",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Surface {
    Parameter,
    Return,
    Attribute,
}

impl Surface {
    /// The StrEnum value, as written into baselines and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Parameter => "parameter",
            Surface::Return => "return",
            Surface::Attribute => "attribute",
        }
    }

    pub fn parse(value: &str) -> Option<Surface> {
        match value {
            "parameter" => Some(Surface::Parameter),
            "return" => Some(Surface::Return),
            "attribute" => Some(Surface::Attribute),
            _ => None,
        }
    }
}

impl fmt::Display for Surface {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `ast.unparse` text of an annotation. Part of the baseline key, so it must match
/// CPython's `ast.unparse` byte for byte.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnnotationText(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolName(pub String);

/// The type names an annotation mentions (see `annotations::names_in`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeNames(pub BTreeSet<String>);

impl TypeNames {
    pub fn are_only(&self, name: &str) -> bool {
        self.0.len() == 1 && self.0.contains(name)
    }
}

/// 1-based line, 1-based column (CPython `col_offset + 1`, where `col_offset` is the
/// UTF-8 byte offset within the line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub line: u32,
    pub column: u32,
    pub surface: Surface,
    pub qualname: Qualname,
    pub annotation: AnnotationText,
    pub names: TypeNames,
    pub owner: Owner,
    pub enclosing_classes: ClassChain,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RuleCode(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Violation {
    pub filename: Filename,
    pub code: RuleCode,
    pub line: u32,
    pub column: u32,
    pub surface: Surface,
    pub qualname: Qualname,
    pub annotation: AnnotationText,
    pub owner: Owner,
}

// ---------------------------------------------------------------- selection / config

/// A prefix, as in ruff: "NOPRIM" names every rule, "NOPRIM001" one of them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector(pub String);

impl Selector {
    pub fn matches(&self, code: &RuleCode) -> bool {
        code.0.starts_with(&self.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(pub BTreeSet<RuleCode>);

impl Selection {
    pub fn contains(&self, code: &RuleCode) -> bool {
        self.0.contains(code)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Preset {
    Core,
    All,
}

impl Preset {
    pub fn as_str(self) -> &'static str {
        match self {
            Preset::Core => "core",
            Preset::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameSet(pub BTreeSet<String>);

impl NameSet {
    pub fn matches(&self, names: &TypeNames) -> bool {
        names.0.iter().any(|name| self.0.contains(name))
    }
}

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

pub fn default_top_types() -> NameSet {
    NameSet(["Any", "object"].into_iter().map(String::from).collect())
}

/// Gitignore-syntax globs over qualnames. Compiled once, on first use.
#[derive(Debug, Default)]
pub struct NamePatterns {
    pub patterns: Vec<String>,
    compiled: OnceLock<crate::gitignore::PathSpec>,
}

impl Clone for NamePatterns {
    fn clone(&self) -> Self {
        NamePatterns::new(self.patterns.clone())
    }
}

impl PartialEq for NamePatterns {
    fn eq(&self, other: &Self) -> bool {
        self.patterns == other.patterns
    }
}

impl Eq for NamePatterns {}

impl NamePatterns {
    pub fn new(patterns: Vec<String>) -> Self {
        NamePatterns {
            patterns,
            compiled: OnceLock::new(),
        }
    }

    fn spec(&self) -> &crate::gitignore::PathSpec {
        self.compiled
            .get_or_init(|| crate::gitignore::PathSpec::from_lines(&self.patterns))
    }

    pub fn matches(&self, name: &Qualname) -> bool {
        self.spec().match_file(&name.0)
    }

    pub fn matches_any(&self, names: &ClassChain) -> bool {
        names.0.iter().any(|name| self.matches(name))
    }

    pub fn joined(&self, other: &NamePatterns) -> NamePatterns {
        let mut patterns = self.patterns.clone();
        patterns.extend(other.patterns.iter().cloned());
        NamePatterns::new(patterns)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckConfig {
    pub selection: Selection,
    pub denied: NameSet,
    pub top_types: NameSet,
    pub ignored_parameter_names: NamePatterns,
    pub ignored_attribute_names: NamePatterns,
    pub ignored_inner_classes: NamePatterns,
    pub exempt_typer_args: bool,
    pub extend_root_models: Vec<String>,
}

impl CheckConfig {
    pub fn new(selection: Selection) -> Self {
        CheckConfig {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SuppressionReason {
    Comment,
    FileComment,
    IgnoredName,
    InnerClass,
    Pytest,
    Typer,
    Baseline,
}

impl SuppressionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SuppressionReason::Comment => "comment",
            SuppressionReason::FileComment => "file-comment",
            SuppressionReason::IgnoredName => "ignored-name",
            SuppressionReason::InnerClass => "inner-class",
            SuppressionReason::Pytest => "pytest",
            SuppressionReason::Typer => "typer",
            SuppressionReason::Baseline => "baseline",
        }
    }

    /// Framework ownership is structural; it is not counted with what the author wrote.
    pub fn requested(self) -> bool {
        !matches!(self, SuppressionReason::Pytest | SuppressionReason::Typer)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuppressedViolation {
    pub violation: Violation,
    pub reason: SuppressionReason,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SuppressionOutcome {
    pub reported: Vec<Violation>,
    pub suppressed: Vec<SuppressedViolation>,
}

// ---------------------------------------------------------------- check report (io)

/// A path as the user spelled it, normalised the way `pathlib.Path` normalises
/// (see `paths::pure_path`). `Display` must equal Python's `str(path)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceFile(pub PathBuf);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub filename: Filename,
    pub line: u32,
    pub column: u32,
    /// Already prefixed: "syntax error: ..." or "decode error: ...".
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub violations: Vec<Violation>,
    pub errors: Vec<FileError>,
    pub checked: Vec<SourceFile>,
    pub suppressed: Vec<SuppressedViolation>,
}

// ---------------------------------------------------------------- baseline (core)

/// Ordered like Python's `BaselineKey.__lt__`: filename, qualname, surface,
/// annotation, code. Keep the field order: the derived `Ord` depends on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BaselineKey {
    pub filename: Filename,
    pub qualname: Qualname,
    pub surface: SurfaceKey,
    pub annotation: AnnotationText,
    pub code: RuleCode,
}

/// A surface ordered by its string value, as Python's `str(surface)` comparison does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceKey(pub Surface);

impl PartialOrd for SurfaceKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SurfaceKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.as_str().cmp(other.0.as_str())
    }
}

pub type Baseline = BTreeSet<BaselineKey>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyedViolation {
    pub key: BaselineKey,
    pub violation: Violation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BaselineOutcome {
    pub reported: Vec<Violation>,
    pub suppressed: Vec<SuppressedViolation>,
    /// Sorted.
    pub stale: Vec<BaselineKey>,
    pub regenerated: Baseline,
    pub touched: BTreeSet<Filename>,
}

/// Unused placeholder so `BTreeMap` stays imported for modules that extend this file.
pub type ByFile = BTreeMap<Filename, Baseline>;
