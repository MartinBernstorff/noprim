//! OWNER: agent G. Port of `noprim_io.check`.
//!
//! Python deduplicates the walked files with a `set`, so its report order follows
//! string hashing and changes from run to run; this port keeps the first occurrence
//! in walk order instead, which is one of the orders Python can produce. The text
//! output sorts its diagnostics, so only `--output-format json` can tell.
pub mod pyos;

use crate::checker::check_source;
use crate::gitignore::PathSpec;
use crate::model::{CheckReport, FileError, Filename, SourceFile};
use crate::parse::{
    SyntaxWarning, TOKENIZE_FILENAME, decode_source, print_warnings, syntax_warnings,
    tokenize_warnings, with_filename,
};
use crate::paths::{ancestry, pure_path, repo_root};
use crate::settings::LoadedSettings;
use core::iter;
use core::num::NonZero;
use core::sync::atomic::{AtomicUsize, Ordering};
use pyos::{
    absolute, as_posix, display, existing_directory, is_python_source, os_error, splitlines,
};
use std::collections::BTreeSet;
use std::fs::{metadata, read, read_dir};
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

/// `check_paths(CheckPaths(paths), DiscoveryConfig(settings=settings))`.
///
/// # Errors
///
/// `str(error)` of the `OSError`/`ValidationError` main.py catches.
pub fn run(paths: &[PathBuf], settings: &LoadedSettings) -> Result<CheckReport, String> {
    let files = files_to_check(paths, settings)?;
    let reports = in_parallel(&files, |file| check_one(file, settings));
    let mut report = CheckReport::default();
    // The first failure in walk order is the one raised; later files never ran.
    for outcome in reports {
        let (one, warned) = outcome?;
        // Python prints SyntaxWarnings as `ast.parse` raises them, file by file, before
        // anything the CLI itself prints.
        for (filename, warnings) in warned {
            print_warnings(&filename, &warnings);
        }
        report.violations.extend(one.violations);
        report.errors.extend(one.errors);
        report.checked.extend(one.checked);
        report.suppressed.extend(one.suppressed);
    }
    Ok(report)
}

/// `map`, over threads, keeping the input order.
fn in_parallel<T, R, W>(items: &[T], work: W) -> Vec<R>
where
    T: Sync,
    R: Send,
    W: Fn(&T) -> R + Sync,
{
    let workers = thread::available_parallelism()
        .map_or(1, NonZero::get)
        .min(items.len());
    if workers <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = thread::scope(|scope| {
        let handles: Vec<_> = iter::repeat_with(|| scope.spawn(|| claim_all(items, &next, &work)))
            .take(workers)
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| panic::resume_unwind(payload))
            })
            .collect()
    });
    done.sort_by_key(|&(index, _)| index);
    done.into_iter().map(|(_, result)| result).collect()
}

/// One worker's share of `in_parallel`: claims items until none are left.
fn claim_all<T, R, W>(items: &[T], next: &AtomicUsize, work: &W) -> Vec<(usize, R)>
where
    W: Fn(&T) -> R,
{
    let mut mine = Vec::new();
    loop {
        let index = next.fetch_add(1, Ordering::Relaxed);
        let Some(item) = items.get(index) else {
            return mine;
        };
        mine.push((index, work(item)));
    }
}

/// The `SyntaxWarnings` a file raised, per the filename they were raised under.
type Warned = Vec<(String, Vec<SyntaxWarning>)>;

/// Checks one file: its report, and the warnings parsing it raised.
fn check_one(
    file: &SourceFile,
    settings: &LoadedSettings,
) -> Result<(CheckReport, Warned), String> {
    let config = settings.for_file(file);
    let filename = Filename(display(&file.0));
    let bytes = read(&file.0).map_err(|error| os_error(&error, &file.0))?;
    let failed = |line: u32, column: u32, message: String| CheckReport {
        errors: vec![FileError {
            filename: filename.clone(),
            line,
            column,
            message,
        }],
        checked: vec![file.clone()],
        ..CheckReport::default()
    };
    let source = match decode_source(&bytes) {
        Ok(source) => source,
        Err(reason) => return Ok((failed(1, 1, format!("decode error: {reason}")), Vec::new())),
    };
    let (warnings, checked) = with_filename(&filename.0, || {
        (
            syntax_warnings(&source),
            check_source(&source, &filename, &config),
        )
    });
    let mut warned = vec![(filename.0.clone(), warnings)];
    if checked.is_ok() {
        // Python then tokenizes the source again to read its suppression comments.
        warned.push((TOKENIZE_FILENAME.to_owned(), tokenize_warnings(&source)));
    }
    let report = match checked {
        Ok(outcome) => CheckReport {
            violations: outcome.reported,
            errors: Vec::new(),
            checked: vec![file.clone()],
            suppressed: outcome.suppressed,
        },
        Err(failure) => failed(
            failure.line,
            failure.column,
            format!("syntax error: {}", failure.msg),
        ),
    };
    Ok((report, warned))
}

/// Every Python source under `paths`, deduplicated, in walk order.
fn files_to_check(paths: &[PathBuf], settings: &LoadedSettings) -> Result<Vec<SourceFile>, String> {
    let mut found = Vec::new();
    for spelled in paths {
        let path = pure_path(spelled);
        if path.is_dir() {
            existing_directory(&path)?;
            found.extend(walk(&path, settings)?);
        } else {
            found.push(path);
        }
    }
    let mut seen = BTreeSet::new();
    Ok(found
        .into_iter()
        .filter(|file| is_python_source(file))
        .filter(|file| seen.insert(file.clone()))
        .map(SourceFile)
        .collect())
}

/// A gitignore-syntax spec, matched against paths relative to its anchor.
struct AnchoredSpec {
    /// The directory the patterns are relative to.
    anchor: PathBuf,
    /// The compiled patterns.
    spec: PathSpec,
}

impl AnchoredSpec {
    /// Whether `entry` is ignored by this spec.
    fn matches(&self, entry: &Path) -> bool {
        // Entries keep the spelling the caller typed, so both sides need the same
        // form before one can be expressed relative to the other.
        let target = absolute(entry);
        let anchor = absolute(&self.anchor);
        let Ok(relative) = target.strip_prefix(&anchor) else {
            return false;
        };
        let suffix = if entry.is_dir() { "/" } else { "" };
        self.spec
            .match_file(&format!("{}{suffix}", as_posix(relative)))
    }
}

/// The specs in force in a directory.
type Specs = Vec<Arc<AnchoredSpec>>;

/// `patterns` anchored at `anchor`; nothing when there are none.
fn spec_anchored_at(anchor: &Path, patterns: &[String]) -> Specs {
    if patterns.is_empty() {
        return Vec::new();
    }
    vec![Arc::new(AnchoredSpec {
        anchor: anchor.to_path_buf(),
        spec: PathSpec::from_lines(patterns),
    })]
}

/// The `.gitignore` in `directory`, if it has one.
fn gitignore_at(directory: &Path) -> Result<Specs, String> {
    let gitignore = pure_path(&directory.join(".gitignore"));
    // `Path.is_file()` only swallows ENOENT, ENOTDIR, EBADF and ELOOP; anything else,
    // such as EACCES inside an unreadable directory, propagates as an OSError.
    match metadata(&gitignore) {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOENT | libc::ENOTDIR | libc::EBADF | libc::ELOOP)
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(error) => return Err(os_error(&error, &gitignore)),
    }
    let bytes = read(&gitignore).map_err(|error| os_error(&error, &gitignore))?;
    // Python lets this UnicodeDecodeError escape main.py as a traceback.
    let text = decode_source(&bytes).map_err(|reason| {
        format!(
            "'utf-8' codec can't decode {}: {reason}",
            display(&gitignore)
        )
    })?;
    Ok(spec_anchored_at(directory, &splitlines(&text)))
}

/// The directories from `root` down to `start`'s parent, `start` itself excluded.
fn ancestors_below(root: &Path, start: &Path) -> Vec<PathBuf> {
    let lineage = ancestry(start);
    let Some(index) = lineage.iter().position(|ancestor| ancestor == root) else {
        return Vec::new();
    };
    // `lineage` starts at `start`, so its entries 1 through `index` are the ones wanted.
    lineage.into_iter().skip(1).take(index).rev().collect()
}

/// Every Python source under `directory`, honouring every applicable ignore.
fn walk(directory: &Path, settings: &LoadedSettings) -> Result<Vec<PathBuf>, String> {
    let root = repo_root(directory).unwrap_or_else(|| directory.to_path_buf());
    let mut inherited = Vec::new();
    for ancestor in ancestors_below(&root, directory) {
        existing_directory(&ancestor)?;
        inherited.extend(gitignore_at(&ancestor)?);
    }
    let anchor = settings.anchor.clone().unwrap_or(root);
    inherited.extend(spec_anchored_at(&anchor, &settings.excludes()));
    files_under(directory, &inherited)
}

/// `sorted(directory.iterdir())`.
fn entries_of(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let listing = read_dir(directory).map_err(|error| os_error(&error, directory))?;
    let mut names = Vec::new();
    for entry in listing {
        names.push(
            entry
                .map_err(|error| os_error(&error, directory))?
                .file_name(),
        );
    }
    names.sort();
    Ok(names
        .into_iter()
        .map(|name| pure_path(&directory.join(name)))
        .collect())
}

/// The Python sources directly in `directory`, then those in its subdirectories.
fn files_under(directory: &Path, inherited: &Specs) -> Result<Vec<PathBuf>, String> {
    let mut specs = inherited.clone();
    specs.extend(gitignore_at(directory)?);
    let entries: Vec<PathBuf> = entries_of(directory)?
        .into_iter()
        .filter(|entry| !specs.iter().any(|spec| spec.matches(entry)))
        .collect();
    // Symlinked directories are listed but never descended: they can loop, and what
    // they point at is walked (or deliberately not) where it lives.
    let children: Vec<&PathBuf> = entries
        .iter()
        .filter(|entry| entry.is_dir() && !entry.is_symlink())
        .collect();
    let mut nested = Vec::new();
    for child in children {
        // A directory can vanish between being listed and being walked.
        existing_directory(child)?;
        nested.extend(files_under(child, &specs)?);
    }
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .filter(|entry| is_python_source(entry) && entry.is_file())
        .collect();
    files.extend(nested);
    Ok(files)
}

#[cfg(test)]
pub mod tests;
