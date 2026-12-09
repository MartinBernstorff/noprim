//! OWNER: agent B. Port of `noprim_core.checker`.
use crate::model::{CheckConfig, Filename, SuppressionOutcome};
use crate::parse::SyntaxFailure;

/// Port of `check_source`. Parses with `crate::parse::parse_module`.
pub fn check_source(
    source: &str,
    filename: &Filename,
    config: &CheckConfig,
) -> Result<SuppressionOutcome, SyntaxFailure> {
    let _ = (source, filename, config);
    todo!("agent B")
}
