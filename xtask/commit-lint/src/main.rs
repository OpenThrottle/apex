//! `.githooks/commit-msg` runs this on the message file. `cargo xtask lint-commit` is the same lint
//! with a `--range`.

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(file) = std::env::args_os().nth(1) else {
        eprintln!("usage: xtask-commit-lint <message file>");
        return ExitCode::FAILURE;
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    match xtask_commit_lint::run(&root, Some(Path::new(&file)), None) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}
