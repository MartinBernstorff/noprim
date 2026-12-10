use std::env::args_os;
use std::process::ExitCode;

use noprim::cli::run;

fn main() -> ExitCode {
    run(args_os().collect())
}
