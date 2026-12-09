//! OWNER: agent E. Port of `noprim_cli.main` (Typer app, including rich-formatted
//! help and errors as Typer prints them when not attached to a terminal).
use std::ffi::OsString;

/// Runs the CLI and returns the exit code.
pub fn run(args: Vec<OsString>) -> i32 {
    let _ = args;
    todo!("agent E")
}
