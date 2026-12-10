use core::cmp::Ordering;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::gitignore::PathSpec;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Filename(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Qualname(pub String);

impl Qualname {
    #[must_use]
    pub fn child(&self, name: &Self) -> Self {
        if self.0.is_empty() {
            name.clone()
        } else {
            Self(format!("{}.{}", self.0, name.0))
        }
    }

    #[must_use]
    pub fn leaf(&self) -> Self {
        Self(self.0.rsplit('.').next().unwrap_or("").to_owned())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassChain(pub Vec<Qualname>);

impl ClassChain {
    #[must_use]
    pub fn child(&self, name: &Qualname) -> Self {
        let mut chain = self.0.clone();
        chain.push(name.clone());
        Self(chain)
    }

    #[must_use]
    pub fn inner(&self) -> Self {
        Self(self.0.iter().skip(1).cloned().collect())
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
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Author => "author",
            Self::Pytest => "pytest",
            Self::Typer => "typer",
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
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parameter => "parameter",
            Self::Return => "return",
            Self::Attribute => "attribute",
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnnotationText(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolName(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeNames(pub BTreeSet<String>);

impl TypeNames {
    #[must_use]
    pub fn are_only(&self, name: &str) -> bool {
        self.0.len() == 1 && self.0.contains(name)
    }
}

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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Selector(pub String);

impl Selector {
    #[must_use]
    pub fn matches(&self, code: &RuleCode) -> bool {
        code.0.starts_with(&self.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection(pub BTreeSet<RuleCode>);

impl Selection {
    #[must_use]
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
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameSet(pub BTreeSet<String>);

impl NameSet {
    #[must_use]
    pub fn matches(&self, names: &TypeNames) -> bool {
        names.0.iter().any(|name| self.0.contains(name))
    }
}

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

#[must_use]
pub fn default_top_types() -> NameSet {
    NameSet(["Any", "object"].into_iter().map(String::from).collect())
}

#[derive(Debug, Default)]
pub struct NamePatterns {
    patterns: Vec<String>,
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
    #[must_use]
    pub const fn new(patterns: Vec<String>) -> Self {
        Self {
            patterns,
            compiled: OnceLock::new(),
        }
    }

    fn spec(&self) -> &PathSpec {
        self.compiled
            .get_or_init(|| PathSpec::from_lines(&self.patterns))
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    #[must_use]
    pub fn matches(&self, name: &Qualname) -> bool {
        self.spec().match_file(&name.0)
    }

    #[must_use]
    pub fn matches_any(&self, names: &ClassChain) -> bool {
        names.0.iter().any(|name| self.matches(name))
    }

    #[must_use]
    pub fn joined(&self, other: &Self) -> Self {
        let mut patterns = self.patterns.clone();
        patterns.extend(other.patterns.iter().cloned());
        Self::new(patterns)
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

    #[must_use]
    pub const fn requested(self) -> bool {
        !matches!(self, Self::Pytest | Self::Typer)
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

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceFile(pub PathBuf);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub filename: Filename,
    pub line: u32,
    pub column: u32,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub violations: Vec<Violation>,
    pub errors: Vec<FileError>,
    pub checked: Vec<SourceFile>,
    pub suppressed: Vec<SuppressedViolation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BaselineKey {
    pub filename: Filename,
    pub qualname: Qualname,
    pub surface: SurfaceKey,
    pub annotation: AnnotationText,
    pub code: RuleCode,
}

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
    pub stale: Vec<BaselineKey>,
    pub regenerated: Baseline,
    pub touched: BTreeSet<Filename>,
}

pub type ByFile = BTreeMap<Filename, Baseline>;
