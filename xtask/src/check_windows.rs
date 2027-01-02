//! `cargo xtask check-windows`: clippy over the workspace for Windows, from macOS or Linux
//! (plan 01a291c5). While CI is paused it is what finds a Unix-only line before Windows does.
//!
//! Only Rust is checked. A check never links, so the C of ring, SQLite and the like is not
//! compiled: a stand-in compiler writes an empty object for each file. A target dir of its own keeps
//! those objects away from any other build. What this cannot find is a C or link error: for those
//! there is the `Windows` job in `.github/workflows/ci.yml`, which runs the same check on Windows.

use std::path::Path;

use anyhow::bail;

use crate::codegen::target_dir;
use crate::workspace;

const TARGET: &str = "x86_64-pc-windows-msvc";

/// Stands in for `cl.exe` and `lib.exe`: makes the file it is told to write, empty.
const STAND_IN: &str = r#"#!/bin/sh
for arg in "$@"; do
  case "$arg" in
    [-/]Fo*) : > "${arg#?Fo}" ;;
    [-/]out:*|[-/]OUT:*) : > "${arg#?????}" ;;
  esac
done
"#;

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let clippy = "clippy --workspace --all-targets --locked";
    let mut cargo = workspace::cargo();
    cargo.current_dir(root).args(clippy.split(' '));
    if !cfg!(windows) {
        let targets = workspace::output(
            std::process::Command::new("rustup")
                .current_dir(root)
                .args(["target", "list", "--installed"]),
        )?;
        if !targets.lines().any(|line| line.trim() == TARGET) {
            bail!("the Windows target is not installed: run `rustup target add {TARGET}`");
        }
        let dir = target_dir(root)?.join("check-windows");
        std::fs::create_dir_all(&dir)?;
        let stand_in = dir.join("stand-in-compiler");
        std::fs::write(&stand_in, STAND_IN)?;
        ot_platform::files::set_mode(&stand_in, 0o755)?;
        cargo
            .args(["--target", TARGET, "--target-dir"])
            .arg(&dir)
            // sccache asks a compiler what it is, which the stand-in cannot answer.
            .env("RUSTC_WRAPPER", "");
        for tool in ["CC", "CXX", "AR"] {
            cargo.env(format!("{tool}_{}", TARGET.replace('-', "_")), &stand_in);
        }
    }
    workspace::run(cargo.args(["--", "-D", "warnings"]))
}
