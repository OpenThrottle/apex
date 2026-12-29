//! `cargo xtask codegen`: the UniFFI Swift bindings for `ot-ffi`, committed under
//! `native/generated/` and drift-gated with `--check`. `cargo xtask swift-smoke` proves the
//! committed bindings compile against the Rust library and run.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};
use sha2::{Digest, Sha256};

use crate::{Mode, workspace};

/// Where the generated Swift, header and modulemap are committed.
const GENERATED: &str = "native/generated/OtFfi";

/// The Swift smoke program that calls the bindings.
const SMOKE_MAIN: &str = "native/smoke/main.swift";
/// What the smoke program prints after walking a parsed Markdown tree across the FFI.
const SMOKE_PRINTS: &str = "ot-ffi markdown quote>list>checked>strong>link\not-ffi commander plan\not-ffi dictation please add a test";

const FFI_LIB: &str = "ot_ffi";

/// The Swift module the generated bindings are compiled into for the smoke program.
const SWIFT_MODULE: &str = "OtFfi";

/// The one way xtask builds `ot-ffi`. `codegen` needs the `bindgen` feature for its generator, and
/// `swift-smoke` asks for the same so both use one build: without the feature cargo resolves
/// another feature set and compiles `ot-ffi`, and every crate below it, a second time. The
/// library's own code does not change with it.
const BUILD_FFI: [&str; 5] = ["build", "--package", "ot-ffi", "--features", "bindgen"];

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let target = target_dir(root)?;
    workspace::run(workspace::cargo().current_dir(root).args(BUILD_FFI))?;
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
    workspace::run(workspace::cargo().current_dir(root).args(BUILD_FFI))?;
    let generated = root.join(GENERATED);
    let out_dir = target.join("swift-smoke");
    fs::create_dir_all(&out_dir)?;
    let bindings = swift_bindings(root, &generated, &out_dir)?;
    let binary = out_dir.join("ot-swift-smoke");
    workspace::run(
        swiftc(root, &generated)
            .args(["-module-name", "OtSwiftSmoke", "-I"])
            .arg(&out_dir)
            .arg(root.join(SMOKE_MAIN))
            .arg(&bindings)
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

/// `swiftc` from `root`, able to import the bindings' C module.
fn swiftc(root: &Path, generated: &Path) -> Command {
    let mut command = Command::new("swiftc");
    command
        .current_dir(root)
        .arg("-Xcc")
        .arg(format!(
            "-fmodule-map-file={}",
            generated.join(format!("{FFI_LIB}FFI.modulemap")).display()
        ))
        .arg("-I")
        .arg(generated);
    command
}

/// The generated bindings compiled as the module [`SWIFT_MODULE`] in `out_dir`; returns the object
/// to link. They are some 120,000 lines, minutes of `swiftc` on a busy machine, and most changes
/// leave them alone, so the object is kept with a digest of everything it is built from and
/// compiled again only when that digest changes. The smoke program itself is compiled, linked
/// against the current library and run every time.
fn swift_bindings(root: &Path, generated: &Path, out_dir: &Path) -> anyhow::Result<PathBuf> {
    let object = out_dir.join(format!("{SWIFT_MODULE}.o"));
    let module = out_dir.join(format!("{SWIFT_MODULE}.swiftmodule"));
    let stamp = out_dir.join(format!("{SWIFT_MODULE}.digest"));
    let compiler = workspace::output(Command::new("swiftc").arg("--version"))?;
    let sdk = workspace::output(Command::new("xcrun").args(["--show-sdk-build-version"]))?;
    let digest = bindings_digest(&read_dir_files(generated)?, &[&compiler, &sdk]);
    let kept = fs::read_to_string(&stamp).is_ok_and(|kept| kept == digest);
    if kept && object.is_file() && module.is_file() {
        println!("swift-smoke: the bindings are unchanged, using their compiled module");
        return Ok(object);
    }
    // Gone first, so an interrupted compile is never taken for a finished one.
    if stamp.exists() {
        fs::remove_file(&stamp)?;
    }
    workspace::run(
        swiftc(root, generated)
            .args(["-module-name", SWIFT_MODULE])
            .args(["-parse-as-library", "-wmo", "-emit-module", "-c"])
            .arg("-emit-module-path")
            .arg(&module)
            .arg(generated.join(format!("{FFI_LIB}.swift")))
            .arg("-o")
            .arg(&object),
    )?;
    fs::write(&stamp, digest)?;
    Ok(object)
}

/// A digest of the generated files, by name and content, and of the tools that compile them.
fn bindings_digest(files: &BTreeMap<String, String>, tools: &[&str]) -> String {
    let mut hasher = Sha256::new();
    let parts = files
        .iter()
        .flat_map(|(name, contents)| [name.as_str(), contents.as_str()])
        .chain(tools.iter().copied());
    for part in parts {
        // The length keeps two neighbours from running together.
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    format!("{:x}", hasher.finalize())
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
    fn the_digest_follows_the_bindings_and_the_tools() {
        let digest =
            |entries: &[(&str, &str)], tools: &[&str]| bindings_digest(&files(entries), tools);
        let base = digest(&[("a.swift", "x"), ("b.h", "y")], &["swift 7"]);
        assert_eq!(
            base,
            digest(&[("b.h", "y"), ("a.swift", "x")], &["swift 7"])
        );
        for other in [
            digest(&[("a.swift", "z"), ("b.h", "y")], &["swift 7"]),
            digest(&[("a.swift", "x"), ("c.h", "y")], &["swift 7"]),
            digest(&[("a.swift", "x")], &["swift 7"]),
            digest(&[("a.swift", "xb.h"), ("", "y")], &["swift 7"]),
            digest(&[("a.swift", "x"), ("b.h", "y")], &["swift 8"]),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn changed_missing_and_stale_files_all_drift() {
        let committed = files(&[("a.swift", "old"), ("stale.h", "x")]);
        let fresh = files(&[("a.swift", "new"), ("b.h", "y")]);
        assert_eq!(drift(&committed, &fresh), ["a.swift", "b.h", "stale.h"]);
    }
}
