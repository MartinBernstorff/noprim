//! OWNER: agent G. Port of `noprim_io.check`.
use crate::model::CheckReport;
use crate::settings::LoadedSettings;
use std::path::PathBuf;

/// `check_paths(CheckPaths(paths), DiscoveryConfig(settings=settings))`.
/// Err is `str(error)` of the OSError/ValidationError main.py catches.
pub fn check_paths(paths: &[PathBuf], settings: &LoadedSettings) -> Result<CheckReport, String> {
    let _ = (paths, settings);
    todo!("agent G")
}
