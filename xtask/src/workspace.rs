//! Shared helpers: the workspace root, `cargo metadata`, and running commands.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use cargo_metadata::{Metadata, MetadataCommand};

/// The workspace root: the directory of the root `Cargo.toml`, one level above this crate.
pub(crate) fn root() -> anyhow::Result<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .map(Path::to_path_buf)
        .context("xtask has no parent directory")
}

/// `cargo metadata` with the resolved dependency graph.
pub(crate) fn metadata(root: &Path) -> anyhow::Result<Metadata> {
    MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .exec()
        .context("cargo metadata failed")
}

/// `cargo metadata --no-deps`: workspace packages only, without resolving.
pub(crate) fn metadata_no_deps(root: &Path) -> anyhow::Result<Metadata> {
    MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .no_deps()
        .exec()
        .context("cargo metadata --no-deps failed")
}

/// Run a command to completion, failing with its rendering when it exits non-zero.
pub(crate) fn run(command: &mut Command) -> anyhow::Result<()> {
    let status = command
        .status()
        .with_context(|| format!("could not start {command:?}"))?;
    if !status.success() {
        bail!("{command:?} exited with {status}");
    }
    Ok(())
}

/// Run a command and return its stdout as UTF-8.
pub(crate) fn output(command: &mut Command) -> anyhow::Result<String> {
    let out = command
        .output()
        .with_context(|| format!("could not start {command:?}"))?;
    if !out.status.success() {
        bail!(
            "{command:?} exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    String::from_utf8(out.stdout).context("command output was not UTF-8")
}

/// `cargo`, as the one running this xtask (respects `CARGO` from the toolchain).
pub(crate) fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

pub(crate) fn install_hooks(root: &Path) -> anyhow::Result<()> {
    run(Command::new("git")
        .current_dir(root)
        .args(["config", "core.hooksPath", ".githooks"]))?;
    println!("git hooks now run from .githooks/");
    Ok(())
}
