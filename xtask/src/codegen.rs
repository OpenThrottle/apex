//! `cargo xtask codegen`: the UniFFI Swift bindings for `ot-ffi`, committed under
//! `native/generated/` and drift-gated with `--check`. `cargo xtask swift-smoke` proves the
//! committed bindings compile against the Rust library and run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use crate::{Mode, workspace};

/// Where the generated Swift, header and modulemap are committed.
const GENERATED: &str = "native/generated/OtFfi";

/// The Swift smoke program that calls the bindings.
const SMOKE_MAIN: &str = "native/smoke/main.swift";
/// What the smoke program prints after walking a parsed Markdown tree across the FFI.
const SMOKE_PRINTS: &str = "ot-ffi markdown quote>list>checked>strong>link\not-ffi commander plan\not-ffi dictation please add a test\not-ffi sandbox fetch:blocked image:blocked bridge:blocked frames:blocked parent:blocked height:ok\not-ffi uninstall parse:ok rows:ok live:ok admin:ok\not-ffi daemon rounds:ok paths:ok";
/// The app's SpeechAnalyzer engine, compiled into the smoke program so a binding change that
/// breaks it fails here (it needs a microphone, so the program never runs it).
const SMOKE_DICTATION: &str = "native/apple/Shared/SpeechDictationEngine.swift";
/// The app's sandboxed web view, compiled into the smoke program, which probes the sandbox in it.
const SMOKE_SANDBOX: &str = "native/apple/Shared/SandboxSurface.swift";
/// The Uninstall flow's pure logic (`ot uninstall --json` into a checklist), checked by the smoke program.
const SMOKE_UNINSTALL: &str = "native/apple/Shared/UninstallLogic.swift";
/// What to try, and when, while the daemon does not answer; checked by the smoke program.
const SMOKE_DAEMON_START: &str = "native/apple/Shared/DaemonStartLogic.swift";

const FFI_LIB: &str = "ot_ffi";

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let target = target_dir(root)?;
    workspace::run(workspace::cargo().current_dir(root).args([
        "build",
        "--package",
        "ot-ffi",
        "--features",
        "bindgen",
    ]))?;
    let library = target.join("debug").join(dynamic_library_name());
    let scratch = tempfile::tempdir()?;
    workspace::run(
        Command::new(target.join("debug").join("uniffi-bindgen"))
            .current_dir(root)
            .args(["generate", "--library"])
            .arg(&library)
            .args(["--language", "swift", "--no-format", "--out-dir"])
            .arg(scratch.path()),
    )?;
    let fresh = read_dir_files(scratch.path())?;
    let committed_dir = root.join(GENERATED);
    match mode {
        Mode::Write => {
            if committed_dir.exists() {
                fs::remove_dir_all(&committed_dir)?;
            }
            fs::create_dir_all(&committed_dir)?;
            for (name, contents) in &fresh {
                fs::write(committed_dir.join(name), contents)?;
            }
            println!("codegen: wrote {} file(s) to {GENERATED}", fresh.len());
        }
        Mode::Check => {
            let committed = read_dir_files(&committed_dir).unwrap_or_default();
            let drifted = drift(&committed, &fresh);
            if !drifted.is_empty() {
                for name in &drifted {
                    eprintln!("error: {GENERATED}/{name} is out of date");
                }
                bail!("codegen: bindings drifted; run `cargo xtask codegen` and commit the result");
            }
            println!("codegen: {GENERATED} is up to date");
        }
    }
    Ok(())
}

pub(crate) fn swift_smoke(root: &Path) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("swift-smoke needs macOS (swiftc and the Apple linker)");
    }
    let target = target_dir(root)?;
    workspace::run(
        workspace::cargo()
            .current_dir(root)
            .args(["build", "--package", "ot-ffi"]),
    )?;
    let generated = root.join(GENERATED);
    let out_dir = target.join("swift-smoke");
    fs::create_dir_all(&out_dir)?;
    let binary = out_dir.join("ot-swift-smoke");
    workspace::run(
        Command::new("swiftc")
            .current_dir(root)
            .args(["-module-name", "OtSwiftSmoke", "-Xcc"])
            .arg(format!(
                "-fmodule-map-file={}",
                generated.join(format!("{FFI_LIB}FFI.modulemap")).display()
            ))
            .arg("-I")
            .arg(&generated)
            .arg(generated.join(format!("{FFI_LIB}.swift")))
            .arg(root.join(SMOKE_DICTATION))
            .arg(root.join(SMOKE_SANDBOX))
            .arg(root.join(SMOKE_UNINSTALL))
            .arg(root.join(SMOKE_DAEMON_START))
            .arg(root.join(SMOKE_MAIN))
            .arg(target.join("debug").join(format!("lib{FFI_LIB}.a")))
            .arg("-o")
            .arg(&binary),
    )?;
    let printed = workspace::output(&mut Command::new(&binary))?;
    let expected = env!("CARGO_PKG_VERSION");
    let want = format!("ot-ffi core {expected}\n{SMOKE_PRINTS}");
    if printed.trim() != want {
        bail!("swift-smoke: expected `{want}`, got `{}`", printed.trim());
    }
    println!("swift-smoke: Swift called Rust and got {expected}");
    Ok(())
}

pub(crate) fn target_dir(root: &Path) -> anyhow::Result<PathBuf> {
    Ok(workspace::metadata_no_deps(root)?
        .target_directory
        .into_std_path_buf())
}

fn dynamic_library_name() -> String {
    if cfg!(target_os = "macos") {
        format!("lib{FFI_LIB}.dylib")
    } else if cfg!(target_os = "windows") {
        format!("{FFI_LIB}.dll")
    } else {
        format!("lib{FFI_LIB}.so")
    }
}

pub(crate) fn read_dir_files(dir: &Path) -> anyhow::Result<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.is_file() {
            let name = path
                .file_name()
                .context("file without a name")?
                .to_string_lossy()
                .into_owned();
            files.insert(name, fs::read_to_string(&path)?);
        }
    }
    Ok(files)
}

/// Names of files that differ, are missing from `committed`, or should no longer be there.
pub(crate) fn drift(
    committed: &BTreeMap<String, String>,
    fresh: &BTreeMap<String, String>,
) -> Vec<String> {
    let mut names: Vec<String> = fresh
        .iter()
        .filter(|(name, contents)| committed.get(*name) != Some(*contents))
        .map(|(name, _)| name.clone())
        .collect();
    names.extend(
        committed
            .keys()
            .filter(|name| !fresh.contains_key(*name))
            .cloned(),
    );
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(name, body)| ((*name).to_owned(), (*body).to_owned()))
            .collect()
    }

    #[test]
    fn identical_output_has_no_drift() {
        let same = files(&[("a.swift", "x")]);
        assert!(drift(&same, &same).is_empty());
    }

    #[test]
    fn changed_missing_and_stale_files_all_drift() {
        let committed = files(&[("a.swift", "old"), ("stale.h", "x")]);
        let fresh = files(&[("a.swift", "new"), ("b.h", "y")]);
        assert_eq!(drift(&committed, &fresh), ["a.swift", "b.h", "stale.h"]);
    }
}
