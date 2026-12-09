//! OWNER: agent G. Port of `noprim_core.baseline` and `noprim_io.baseline`.
use crate::model::{Baseline, BaselineOutcome, CheckReport, Filename, KeyedViolation, Violation};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineLayout {
    Split,
    Single,
}

/// `BaselineError` and its subclasses. `message` is `str(error)`. `outdated` mirrors
/// `UnsupportedBaselineVersionError.outdated` (false for every other kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineError {
    pub message: String,
    pub unsupported_version: bool,
    pub outdated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineWrite {
    pub written: usize,
    pub deleted: usize,
}

/// Anything main.py's `_fail` would print: BaselineError, OSError, ValidationError.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Baseline(BaselineError),
    Other(String),
}

pub fn apply_baseline(keyed: &[KeyedViolation], baseline: &Baseline, prunable: &BTreeSet<Filename>) -> BaselineOutcome {
    let _ = (keyed, baseline, prunable);
    todo!("agent G")
}

pub fn keyed_violations(violations: &[Violation], path: &Path) -> Result<Vec<KeyedViolation>, Failure> {
    let _ = (violations, path);
    todo!("agent G")
}

pub fn prunable_files(report: &CheckReport, targets: &[PathBuf], existing: &Baseline, path: &Path) -> Result<BTreeSet<Filename>, Failure> {
    let _ = (report, targets, existing, path);
    todo!("agent G")
}

pub fn baseline_exists(path: &Path, layout: BaselineLayout) -> Result<bool, Failure> {
    let _ = (path, layout);
    todo!("agent G")
}

pub fn read_baseline(path: &Path, layout: BaselineLayout) -> Result<Baseline, Failure> {
    let _ = (path, layout);
    todo!("agent G")
}

pub fn write_baseline(path: &Path, baseline: &Baseline, layout: BaselineLayout, touched: &BTreeSet<Filename>) -> Result<BaselineWrite, Failure> {
    let _ = (path, baseline, layout, touched);
    todo!("agent G")
}
