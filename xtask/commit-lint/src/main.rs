//! `.githooks/commit-msg` runs this on the message file. `cargo xtask lint-commit` is the same lint
//! with a `--range`.

use std::process::ExitCode;

fn main() -> ExitCode {
    match xtask_commit_lint::hook(std::env::args_os().skip(1)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
