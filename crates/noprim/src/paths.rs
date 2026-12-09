//! OWNER: agent C. Port of `noprim_io.paths`, plus pathlib normalisation.
use std::path::{Path, PathBuf};

/// What `pathlib.Path(spelling)` normalises to, so `Display` equals Python's `str(path)`.
pub fn pure_path(spelling: &Path) -> PathBuf {
    let _ = spelling;
    todo!("agent C")
}

/// `ancestry`: start and all its parents (as pathlib's `.parents` gives them).
pub fn ancestry(start: &Path) -> Vec<PathBuf> {
    let _ = start;
    todo!("agent C")
}

/// `repo_root`: the nearest ancestor containing `.git`.
pub fn repo_root(start: &Path) -> Option<PathBuf> {
    let _ = start;
    todo!("agent C")
}
