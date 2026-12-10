//! OWNER: agent G. Port of `noprim_core.baseline` and `noprim_io.baseline`.
pub mod json;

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
use std::fs::{read as read_bytes, read_dir, remove_dir, remove_file};
use std::path::{Path, PathBuf};

/// How a baseline is stored: `--baseline-layout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// A directory holding one document per source file.
    Split,
    /// One document for every source file.
    Single,
}

impl Layout {
    /// The spelling `--baseline-layout` takes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Single => "single",
        }
    }
}

/// `BaselineError` and its subclasses. `message` is `str(error)`. `outdated` mirrors
/// `UnsupportedBaselineVersionError.outdated` (false for every other kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// `str(error)`.
    pub message: String,
    /// Whether it is an `UnsupportedBaselineVersionError`.
    pub unsupported_version: bool,
    /// Whether the unsupported version is an older one.
    pub outdated: bool,
}

impl Error {
    const fn plain(message: String) -> Failure {
        Failure::Baseline(Self {
            message,
            unsupported_version: false,
            outdated: false,
        })
    }

    fn malformed(path: &Path) -> Failure {
        Self::plain(format!("{}: not a valid noprim baseline", display(path)))
    }

    fn unsupported(path: &Path, version: &json::Version) -> Failure {
        let outdated = version.is_outdated();
        let remedy = if outdated {
            "rerun with --write-baseline to regenerate it"
        } else {
            "upgrade noprim"
        };
        Failure::Baseline(Self {
            message: format!(
                "{}: unsupported baseline version {version}; {remedy}",
                display(path)
            ),
            unsupported_version: true,
            outdated,
        })
    }

    fn layout_mismatch(path: &Path, layout: Layout) -> Failure {
        let split = layout == Layout::Split;
        let found = if split { "a file" } else { "a directory" };
        let wanted = if split { "a directory" } else { "a file" };
        let other = if split { Layout::Single } else { Layout::Split };
        Self::plain(format!(
            "{}: is {found}, but --baseline-layout {} writes {wanted}; pass --baseline-layout {}",
            display(path),
            layout.as_str(),
            other.as_str()
        ))
    }

    fn unmirrorable(filename: &Filename) -> Failure {
        Self::plain(format!(
            "{}: lies outside the baseline directory, so it has no file of its own; pass --baseline-layout single",
            filename.0
        ))
    }
}

/// What writing a baseline did, for the summary line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Written {
    /// Documents written.
    pub written: usize,
    /// Documents deleted because their file no longer has violations.
    pub deleted: usize,
}

/// Anything main.py's `_fail` would print: `BaselineError`, `OSError`, `ValidationError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// A `BaselineError`.
    Baseline(Error),
    /// Anything else, already worded.
    Other(String),
}

impl Failure {
    /// What `_fail` prints after `error: `.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::Baseline(error) => &error.message,
            Self::Other(message) => message,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

// ---------------------------------------------------------------- core

/// Port of `apply_baseline`: splits violations into the new and the recorded, and
/// works out what the baseline should become.
#[must_use]
pub fn apply(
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
    fn of(path: &Path) -> Result<Self, Failure> {
        let directory = parent(&resolve(&pure_path(path)));
        existing_directory(&directory)?;
        Ok(Self(repo_root(&directory).unwrap_or(directory)))
    }

    fn relative(&self, file: &Path) -> Filename {
        // relpath, not relative_to: a file outside the anchor keys as `../…`.
        Filename(relpath(&resolve(file), &self.0))
    }

    fn absolute(&self, filename: &Filename) -> PathBuf {
        resolve(&self.0.join(&filename.0))
    }
}

/// Each violation with the key it is recorded under, relative to the baseline's anchor.
///
/// # Errors
///
/// When the directory holding the baseline does not exist.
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

/// The files whose entries a refresh may drop: every file analysed (and parsed), and
/// every recorded file under the targets that no longer exists.
///
/// # Errors
///
/// When the directory holding the baseline does not exist.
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
        let Ok(listing) = read_dir(&directory) else {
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

fn guarded(path: &Path, layout: Layout) -> Result<PathBuf, Failure> {
    let normalised = pure_path(path);
    let mismatched = match layout {
        Layout::Split => normalised.is_file(),
        Layout::Single => normalised.is_dir(),
    };
    if mismatched {
        return Err(Error::layout_mismatch(&normalised, layout));
    }
    Ok(normalised)
}

/// Whether a baseline is recorded at `path`.
///
/// Guarded, so a path of the wrong kind can never be read as merely absent: that
/// would suppress nothing and report everything instead of naming the other layout.
///
/// # Errors
///
/// When `path` is of the other layout's kind.
pub fn exists(path: &Path, layout: Layout) -> Result<bool, Failure> {
    let guarded = guarded(path, layout)?;
    Ok(match layout {
        Layout::Single => guarded.is_file(),
        // An empty directory records nothing, so it is not a baseline yet.
        Layout::Split => !documents(&guarded).is_empty(),
    })
}

fn keys(path: &Path) -> Result<Vec<BaselineKey>, Failure> {
    let bytes = read_bytes(path).map_err(|error| os_error(&error, path))?;
    let document = json::read_document(&bytes).ok_or_else(|| Error::malformed(path))?;
    if !document.version.is_current() {
        return Err(Error::unsupported(path, &document.version));
    }
    Ok(document.keys)
}

/// Every key the baseline at `path` records.
///
/// # Errors
///
/// When `path` is of the other layout's kind, cannot be read, is not a valid baseline
/// or has an unsupported version.
pub fn read(path: &Path, layout: Layout) -> Result<Baseline, Failure> {
    let guarded = guarded(path, layout)?;
    match layout {
        Layout::Single => Ok(keys(&guarded)?.into_iter().collect()),
        Layout::Split => {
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
    while current != root && parents(&current).iter().any(|ancestor| ancestor == root) {
        let listing = read_dir(&current).map_err(|error| os_error(&error, &current))?;
        let mut empty = true;
        for entry in listing {
            let _entry = entry.map_err(|error| os_error(&error, &current))?;
            empty = false;
        }
        if !empty {
            break;
        }
        remove_dir(&current).map_err(|error| os_error(&error, &current))?;
        current = parent(&current);
    }
    Ok(())
}

fn write_split(
    path: &Path,
    baseline: &Baseline,
    touched: &BTreeSet<Filename>,
) -> Result<Written, Failure> {
    // `touched` is a BTreeSet of Filename, which orders as its string does.
    if let Some(escaping) = touched.iter().find(|filename| !mirrorable(filename)) {
        return Err(Error::unmirrorable(escaping));
    }
    let mut by_file: BTreeMap<&Filename, Vec<&BaselineKey>> = BTreeMap::new();
    for key in baseline {
        by_file.entry(&key.filename).or_default().push(key);
    }
    // In `touched` order, since both order a Filename as its string.
    let recorded = by_file
        .iter()
        .filter(|(filename, _)| touched.contains(**filename));
    let mut written = 0_usize;
    for (filename, keys) in recorded {
        let target = target(path, filename);
        mkdir_parents(&parent(&target))?;
        write_text(&target, &json::serialise(keys.iter().copied()))?;
        written = written.strict_add(1);
    }
    let emptied = touched
        .iter()
        .filter(|filename| !by_file.contains_key(filename));
    let mut deleted = 0_usize;
    for filename in emptied {
        let target = target(path, filename);
        if !target.is_file() {
            continue;
        }
        remove_file(&target).map_err(|error| os_error(&error, &target))?;
        prune(parent(&target), path)?;
        deleted = deleted.strict_add(1);
    }
    Ok(Written { written, deleted })
}

/// Records `baseline` at `path`, rewriting only the documents of `touched` files in the
/// split layout.
///
/// # Errors
///
/// When `path` is of the other layout's kind, a file lies outside a split baseline's
/// directory, or a document cannot be written or removed.
pub fn write(
    path: &Path,
    baseline: &Baseline,
    layout: Layout,
    touched: &BTreeSet<Filename>,
) -> Result<Written, Failure> {
    let guarded = guarded(path, layout)?;
    match layout {
        Layout::Split => write_split(&guarded, baseline, touched),
        Layout::Single => {
            write_text(&guarded, &json::serialise(baseline))?;
            Ok(Written {
                written: 1,
                deleted: 0,
            })
        }
    }
}

#[cfg(test)]
mod tests;
