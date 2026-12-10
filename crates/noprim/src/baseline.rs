//! OWNER: agent G. Port of `noprim_core.baseline` and `noprim_io.baseline`.
mod json;

use crate::check::pyos::{
    display, existing_directory, mkdir_parents, os_error, parent, parents, relpath, resolve,
    write_text,
};
use crate::model::{
    Baseline, BaselineKey, BaselineOutcome, CheckReport, Filename, KeyedViolation, SourceFile,
    SuppressedViolation, SuppressionReason, SurfaceKey, Violation,
};
use crate::paths::{pure_path, repo_root};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaselineLayout {
    Split,
    Single,
}

impl BaselineLayout {
    pub fn as_str(self) -> &'static str {
        match self {
            BaselineLayout::Split => "split",
            BaselineLayout::Single => "single",
        }
    }
}

/// `BaselineError` and its subclasses. `message` is `str(error)`. `outdated` mirrors
/// `UnsupportedBaselineVersionError.outdated` (false for every other kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineError {
    pub message: String,
    pub unsupported_version: bool,
    pub outdated: bool,
}

impl BaselineError {
    fn plain(message: String) -> Failure {
        Failure::Baseline(BaselineError {
            message,
            unsupported_version: false,
            outdated: false,
        })
    }

    fn malformed(path: &Path) -> Failure {
        BaselineError::plain(format!("{}: not a valid noprim baseline", display(path)))
    }

    fn unsupported(path: &Path, version: &json::Version) -> Failure {
        let outdated = version.is_outdated();
        let remedy = if outdated {
            "rerun with --write-baseline to regenerate it"
        } else {
            "upgrade noprim"
        };
        Failure::Baseline(BaselineError {
            message: format!(
                "{}: unsupported baseline version {version}; {remedy}",
                display(path)
            ),
            unsupported_version: true,
            outdated,
        })
    }

    fn layout_mismatch(path: &Path, layout: BaselineLayout) -> Failure {
        let split = layout == BaselineLayout::Split;
        let found = if split { "a file" } else { "a directory" };
        let wanted = if split { "a directory" } else { "a file" };
        let other = if split {
            BaselineLayout::Single
        } else {
            BaselineLayout::Split
        };
        BaselineError::plain(format!(
            "{}: is {found}, but --baseline-layout {} writes {wanted}; pass --baseline-layout {}",
            display(path),
            layout.as_str(),
            other.as_str()
        ))
    }

    fn unmirrorable(filename: &Filename) -> Failure {
        BaselineError::plain(format!(
            "{}: lies outside the baseline directory, so it has no file of its own; pass --baseline-layout single",
            filename.0
        ))
    }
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

impl Failure {
    /// What `_fail` prints after `error: `.
    pub fn message(&self) -> &str {
        match self {
            Failure::Baseline(error) => &error.message,
            Failure::Other(message) => message,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::Other(message)
    }
}

// ---------------------------------------------------------------- core

pub fn apply_baseline(
    keyed: &[KeyedViolation],
    baseline: &Baseline,
    prunable: &BTreeSet<Filename>,
) -> BaselineOutcome {
    let found: Baseline = keyed.iter().map(|entry| entry.key.clone()).collect();
    let untouched: Baseline = baseline
        .iter()
        .filter(|key| !prunable.contains(&key.filename))
        .cloned()
        .collect();
    let reported = keyed
        .iter()
        .filter(|entry| !baseline.contains(&entry.key))
        .map(|entry| entry.violation.clone())
        .collect();
    let suppressed = keyed
        .iter()
        .filter(|entry| baseline.contains(&entry.key))
        .map(|entry| SuppressedViolation {
            violation: entry.violation.clone(),
            reason: SuppressionReason::Baseline,
        })
        .collect();
    let stale = baseline
        .iter()
        .filter(|key| !found.contains(key) && !untouched.contains(key))
        .cloned()
        .collect();
    let mut touched = prunable.clone();
    touched.extend(keyed.iter().map(|entry| entry.key.filename.clone()));
    BaselineOutcome {
        reported,
        suppressed,
        stale,
        regenerated: found.union(&untouched).cloned().collect(),
        touched,
    }
}

// ---------------------------------------------------------------- anchoring

/// The directory baseline filenames are relative to: the repo root above the
/// baseline, or the directory holding it.
struct Anchor(PathBuf);

impl Anchor {
    fn of(path: &Path) -> Result<Anchor, Failure> {
        let directory = parent(&resolve(&pure_path(path)));
        existing_directory(&directory)?;
        Ok(Anchor(repo_root(&directory).unwrap_or(directory)))
    }

    fn relative(&self, file: &Path) -> Filename {
        // relpath, not relative_to: a file outside the anchor keys as `../…`.
        Filename(relpath(&resolve(file), &self.0))
    }

    fn absolute(&self, filename: &Filename) -> PathBuf {
        resolve(&self.0.join(&filename.0))
    }
}

pub fn keyed_violations(
    violations: &[Violation],
    path: &Path,
) -> Result<Vec<KeyedViolation>, Failure> {
    let anchor = Anchor::of(path)?;
    Ok(violations
        .iter()
        .map(|violation| KeyedViolation {
            key: BaselineKey {
                filename: anchor.relative(Path::new(&violation.filename.0)),
                qualname: violation.qualname.clone(),
                surface: SurfaceKey(violation.surface),
                annotation: violation.annotation.clone(),
                code: violation.code.clone(),
            },
            violation: violation.clone(),
        })
        .collect())
}

fn within(file: &Path, targets: &[PathBuf]) -> bool {
    targets
        .iter()
        .map(|target| resolve(target))
        .any(|target| file.starts_with(&target))
}

pub fn prunable_files(
    report: &CheckReport,
    targets: &[PathBuf],
    existing: &Baseline,
    path: &Path,
) -> Result<BTreeSet<Filename>, Failure> {
    let anchor = Anchor::of(path)?;
    // A file noprim could not parse yields no evidence that its entries are stale.
    let unreadable: BTreeSet<Filename> = report
        .errors
        .iter()
        .map(|error| anchor.relative(Path::new(&error.filename.0)))
        .collect();
    let analysed = report
        .checked
        .iter()
        .map(|SourceFile(file)| anchor.relative(file))
        .filter(|filename| !unreadable.contains(filename));
    let vanished = existing
        .iter()
        .map(|key| anchor.absolute(&key.filename))
        .filter(|file| within(file, targets))
        .filter(|file| !file.exists())
        .map(|file| anchor.relative(&file));
    Ok(analysed.chain(vanished).collect())
}

// ---------------------------------------------------------------- reading

/// `sorted(path.rglob("*.json"))`: every entry below `path` whose name ends in
/// `.json`, directories included, without descending into symlinked directories.
fn documents(path: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(listing) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in listing.flatten() {
            let child = pure_path(&directory.join(entry.file_name()));
            if entry.file_name().to_string_lossy().ends_with(".json") {
                found.push(child.clone());
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(child);
            }
        }
    }
    found.sort();
    found
}

fn guarded(path: &Path, layout: BaselineLayout) -> Result<PathBuf, Failure> {
    let path = pure_path(path);
    let mismatched = match layout {
        BaselineLayout::Split => path.is_file(),
        BaselineLayout::Single => path.is_dir(),
    };
    if mismatched {
        return Err(BaselineError::layout_mismatch(&path, layout));
    }
    Ok(path)
}

// Guarded, so a path of the wrong kind can never be read as merely absent: that
// would suppress nothing and report everything instead of naming the other layout.
pub fn baseline_exists(path: &Path, layout: BaselineLayout) -> Result<bool, Failure> {
    let guarded = guarded(path, layout)?;
    Ok(match layout {
        BaselineLayout::Single => guarded.is_file(),
        // An empty directory records nothing, so it is not a baseline yet.
        BaselineLayout::Split => !documents(&guarded).is_empty(),
    })
}

fn keys(path: &Path) -> Result<Vec<BaselineKey>, Failure> {
    let bytes = std::fs::read(path).map_err(|error| os_error(&error, path))?;
    let document = json::read_document(&bytes).ok_or_else(|| BaselineError::malformed(path))?;
    if !document.version.is_current() {
        return Err(BaselineError::unsupported(path, &document.version));
    }
    Ok(document.keys)
}

pub fn read_baseline(path: &Path, layout: BaselineLayout) -> Result<Baseline, Failure> {
    let guarded = guarded(path, layout)?;
    match layout {
        BaselineLayout::Single => Ok(keys(&guarded)?.into_iter().collect()),
        BaselineLayout::Split => {
            let mut baseline = Baseline::new();
            for document in documents(&guarded) {
                baseline.extend(keys(&document)?);
            }
            Ok(baseline)
        }
    }
}

// ---------------------------------------------------------------- writing

/// `src/pkg/mod.py` has a file of its own only if it stays inside the directory.
fn mirrorable(filename: &Filename) -> bool {
    !filename.0.starts_with('/') && !filename.0.split('/').any(|part| part == "..")
}

fn target(path: &Path, filename: &Filename) -> PathBuf {
    pure_path(&path.join(format!("{}.json", filename.0)))
}

// Git does not track an empty directory, so one left behind is dirty locally and
// absent for everyone who pulls.
fn prune(directory: PathBuf, root: &Path) -> Result<(), Failure> {
    let mut current = directory;
    while current != root && parents(&current).iter().any(|up| up == root) {
        let listing = std::fs::read_dir(&current).map_err(|error| os_error(&error, &current))?;
        let mut empty = true;
        for entry in listing {
            entry.map_err(|error| os_error(&error, &current))?;
            empty = false;
        }
        if !empty {
            break;
        }
        std::fs::remove_dir(&current).map_err(|error| os_error(&error, &current))?;
        current = parent(&current);
    }
    Ok(())
}

fn write_split(
    path: &Path,
    baseline: &Baseline,
    touched: &BTreeSet<Filename>,
) -> Result<BaselineWrite, Failure> {
    // `touched` is a BTreeSet of Filename, which orders as its string does.
    if let Some(escaping) = touched.iter().find(|filename| !mirrorable(filename)) {
        return Err(BaselineError::unmirrorable(escaping));
    }
    let mut by_file: BTreeMap<&Filename, Vec<&BaselineKey>> = BTreeMap::new();
    for key in baseline {
        by_file.entry(&key.filename).or_default().push(key);
    }
    let recorded: Vec<&Filename> = touched
        .iter()
        .filter(|filename| by_file.contains_key(filename))
        .collect();
    let emptied: Vec<&Filename> = touched
        .iter()
        .filter(|filename| !by_file.contains_key(filename))
        .collect();
    for filename in &recorded {
        let target = target(path, filename);
        mkdir_parents(&parent(&target))?;
        write_text(&target, &json::serialise(by_file[filename].iter().copied()))?;
    }
    let mut deleted = 0;
    for filename in emptied {
        let target = target(path, filename);
        if !target.is_file() {
            continue;
        }
        std::fs::remove_file(&target).map_err(|error| os_error(&error, &target))?;
        prune(parent(&target), path)?;
        deleted += 1;
    }
    Ok(BaselineWrite {
        written: recorded.len(),
        deleted,
    })
}

pub fn write_baseline(
    path: &Path,
    baseline: &Baseline,
    layout: BaselineLayout,
    touched: &BTreeSet<Filename>,
) -> Result<BaselineWrite, Failure> {
    let guarded = guarded(path, layout)?;
    match layout {
        BaselineLayout::Split => write_split(&guarded, baseline, touched),
        BaselineLayout::Single => {
            write_text(&guarded, &json::serialise(baseline))?;
            Ok(BaselineWrite {
                written: 1,
                deleted: 0,
            })
        }
    }
}

#[cfg(test)]
mod tests;
