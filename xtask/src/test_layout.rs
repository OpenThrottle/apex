//! `cargo xtask check-tests`: a workspace crate has at most one top-level `tests/*.rs` file.
//!
//! Cargo builds each such file as its own test binary, linked against the whole dependency graph,
//! which costs build time and `target/` space. Integration tests are modules of one binary instead
//! (`tests/it/main.rs`); files in subfolders are modules and do not count.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use crate::workspace;

pub(crate) fn run(root: &Path) -> anyhow::Result<()> {
    let metadata = workspace::metadata_no_deps(root)?;
    let mut problems = Vec::new();
    for package in metadata.workspace_packages() {
        let dir = package
            .manifest_path
            .parent()
            .with_context(|| format!("{} has no manifest directory", package.name))?;
        let files = top_level_tests(dir.as_std_path())?;
        if files.len() > 1 {
            let names: Vec<_> = files
                .iter()
                .filter_map(|file| file.file_name())
                .map(|name| name.to_string_lossy())
                .collect();
            problems.push(format!(
                "{} has {} test binaries in {}/tests: {}",
                package.name,
                names.len(),
                dir.strip_prefix(&metadata.workspace_root).unwrap_or(dir),
                names.join(", ")
            ));
        }
    }
    if !problems.is_empty() {
        problems.sort();
        for problem in &problems {
            eprintln!("error: {problem}");
        }
        bail!(
            "check-tests: {} crate(s) with more than one top-level tests/*.rs; make each file a \
             module of tests/it/main.rs",
            problems.len()
        );
    }
    println!("check-tests: no crate has more than one top-level test file");
    Ok(())
}

/// The `.rs` files directly in `<crate_dir>/tests`, sorted; none when there is no such folder.
fn top_level_tests(crate_dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let tests = crate_dir.join("tests");
    let entries = match fs::read_dir(&tests) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", tests.display()));
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "rs") && path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_top_level_rust_files() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let tests = dir.path().join("tests");
        fs::create_dir_all(tests.join("it"))?;
        fs::create_dir_all(tests.join("folder.rs"))?;
        for file in ["b.rs", "a.rs", "notes.md", "it/main.rs", "it/other.rs"] {
            fs::write(tests.join(file), "")?;
        }
        assert_eq!(
            top_level_tests(dir.path())?,
            vec![tests.join("a.rs"), tests.join("b.rs")]
        );
        Ok(())
    }

    #[test]
    fn a_crate_without_tests_has_none() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(top_level_tests(dir.path())?, Vec::<PathBuf>::new());
        Ok(())
    }
}
