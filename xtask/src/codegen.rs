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

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let built = build_ffi(root, &["--bin", "uniffi-bindgen"])?;
    let library = built.library(std::env::consts::DLL_EXTENSION)?;
    let scratch = tempfile::tempdir()?;
    workspace::run(
        Command::new(target_dir(root)?.join("debug").join("uniffi-bindgen"))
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
    let library = build_ffi(root, &[])?.library("a")?;
    let generated = root.join(GENERATED);
    let out_dir = target_dir(root)?.join("swift-smoke");
    fs::create_dir_all(&out_dir)?;
    let bindings = swift_bindings(root, &generated, &out_dir)?;
    let binary = out_dir.join("ot-swift-smoke");
    workspace::run(
        swiftc(root, &generated)
            .args(["-module-name", "OtSwiftSmoke", "-I"])
            .arg(&out_dir)
            .arg(root.join(SMOKE_MAIN))
            .arg(&bindings)
            .arg(&library)
            // ot-file-drop's `decode`, which other crates of the workspace turn on in this build.
            .args(["-framework", "ImageIO", "-framework", "CoreGraphics"])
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

/// The files cargo built the `ot-ffi` library into, one per crate type.
#[derive(Debug)]
struct FfiLibrary(Vec<PathBuf>);

impl FfiLibrary {
    fn library(&self, extension: &str) -> anyhow::Result<PathBuf> {
        self.0
            .iter()
            .find(|file| file.extension().is_some_and(|ext| ext == extension))
            .cloned()
            .with_context(|| format!("cargo built no .{extension} for {FFI_LIB}: {:?}", self.0))
    }
}

/// Build the `ot-ffi` library, and the targets `also` selects, from the test build's units
/// ([`workspace::SHARED_UNITS`]; its example is in `ot-ffi`, so it brings the library). With
/// `--package ot-ffi` instead, app-core and all below it were compiled a second time.
///
/// Cargo puts only a selected target's files in `debug/`, and the library is a dependency here, so
/// its paths come from cargo's messages: a file in `debug/` could be another build's.
fn build_ffi(root: &Path, also: &[&str]) -> anyhow::Result<FfiLibrary> {
    let messages = workspace::output_with_progress(
        workspace::cargo()
            .current_dir(root)
            .args(["build", "--workspace"])
            .args(also)
            .args(workspace::SHARED_UNITS)
            .args(["--message-format", "json-render-diagnostics"]),
    )?;
    ffi_library(&messages)
}

/// The `ot-ffi` library's files in cargo's JSON `messages`.
fn ffi_library(messages: &str) -> anyhow::Result<FfiLibrary> {
    for message in cargo_metadata::Message::parse_stream(messages.as_bytes()) {
        if let cargo_metadata::Message::CompilerArtifact(artifact) = message?
            && artifact.target.name == FFI_LIB
            && !artifact.profile.test
        {
            let files = artifact.filenames.into_iter().map(Into::into).collect();
            return Ok(FfiLibrary(files));
        }
    }
    bail!("cargo did not report the {FFI_LIB} library")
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
    fn the_library_is_the_one_cargo_reports() -> anyhow::Result<()> {
        let artifact = |name: &str, test: bool, files: &str| {
            format!(
                r#"{{"reason":"compiler-artifact","package_id":"path+file:///w#ot-ffi@0.0.0","manifest_path":"/w/Cargo.toml","target":{{"kind":["lib"],"crate_types":["lib"],"name":"{name}","src_path":"/w/lib.rs","edition":"2024","doc":true,"doctest":true,"test":true}},"profile":{{"opt_level":"0","debuginfo":0,"debug_assertions":true,"overflow_checks":true,"test":{test}}},"features":[],"filenames":[{files}],"executable":null,"fresh":true}}"#
            )
        };
        let messages = [
            artifact("ot_api", false, r#""/t/libot_api.a""#),
            artifact("ot_ffi", true, r#""/t/ot_ffi-test""#),
            artifact("ot_ffi", false, r#""/t/libot_ffi.a","/t/libot_ffi.dylib""#),
        ]
        .join("\n");
        let built = ffi_library(&messages)?;
        assert_eq!(built.library("a")?, Path::new("/t/libot_ffi.a"));
        assert_eq!(built.library("dylib")?, Path::new("/t/libot_ffi.dylib"));
        assert!(built.library("so").is_err());
        assert!(ffi_library(&artifact("ot_api", false, "")).is_err());
        Ok(())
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
