//! `cargo xtask check [crate…]`: the narrow check an agent runs while it works.
//!
//! Clippy over the workspace, then the named crates' tests. It answers in a few lines: a passing step
//! prints one, a failing one prints the end of its output, and the whole output goes to a log. So
//! nobody has to pipe it through `tail`, which would hide the exit status. A crate is named by its
//! package (`ot-store`), its folder (`store`) or its path (`crates/store`); with none, the crates with
//! uncommitted changes are tested, without their dependents. Both steps keep `--workspace`, for the
//! reason `validate_task` gives.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, bail};

use crate::affected::{self, Crate};
use crate::workspace;

/// How much of a failing step's output is printed.
const SHOWN_LINES: usize = 80;

pub(crate) fn run(root: &Path, names: &[String], test: Option<&str>) -> anyhow::Result<()> {
    let started = Instant::now();
    let crates = affected::crates(&workspace::metadata_no_deps(root)?);
    let chosen = if names.is_empty() {
        affected::changed_crates(root, &crates)?
    } else {
        names
            .iter()
            .map(|name| resolve(&crates, name))
            .collect::<anyhow::Result<_>>()?
    };
    let clippy = "clippy --workspace --all-targets --locked -- -D warnings";
    step(root, "clippy", &clippy.split(' ').collect::<Vec<_>>())?;
    let list = chosen.iter().cloned().collect::<Vec<_>>().join(", ");
    if chosen.is_empty() {
        println!("── no crate has uncommitted changes: no tests run");
    } else {
        let filter = filter(&chosen, test);
        let mut args = vec!["nextest", "run", "--workspace", "--locked", "-E", &filter];
        // A crate may have no tests; a `--test` that matches none is a typo, so that still fails.
        if test.is_none() {
            args.push("--no-tests=pass");
        }
        step(root, &format!("tests of {list}"), &args)?;
    }
    println!("── check passed in {:.0?}", started.elapsed());
    Ok(())
}

/// `(package(a)|package(b))&test(name)`.
fn filter(chosen: &BTreeSet<String>, test: Option<&str>) -> String {
    let packages = chosen
        .iter()
        .map(|name| format!("package(={name})"))
        .collect::<Vec<_>>()
        .join("|");
    match test {
        Some(test) => format!("({packages})&test({test})"),
        None => packages,
    }
}

/// The package `name` means: a package name, a crate's folder name or its path.
fn resolve(crates: &[Crate], name: &str) -> anyhow::Result<String> {
    let wanted = name.trim_start_matches("./").trim_end_matches('/');
    let folder = |krate: &&Crate| krate.dir.rsplit('/').next() == Some(wanted);
    let found = crates
        .iter()
        .find(|krate| krate.name == wanted || krate.dir == wanted)
        .or_else(|| crates.iter().find(folder));
    match found {
        Some(krate) => Ok(krate.name.clone()),
        None => bail!(
            "no crate is called `{name}`; the crates are {}",
            crates
                .iter()
                .map(|krate| krate.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Run cargo with `args`, its output into a log; print one line for a pass, the output's end and
/// the log's path for a failure.
fn step(root: &Path, name: &str, args: &[&str]) -> anyhow::Result<()> {
    let started = Instant::now();
    let folder = workspace::metadata_no_deps(root)?.target_directory;
    std::fs::create_dir_all(&folder).with_context(|| format!("could not create {folder}"))?;
    let verb = args.first().copied().unwrap_or("cargo");
    let path = folder.join(format!("xtask-check-{verb}.log"));
    let log = std::fs::File::create(&path).with_context(|| format!("could not write {path}"))?;
    let status = workspace::cargo()
        .current_dir(root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().context("could not share the log")?)
        .stderr(log)
        .status()
        .with_context(|| format!("could not start cargo {verb}"))?;
    let bytes = std::fs::read(&path).with_context(|| format!("could not read {path}"))?;
    let output = String::from_utf8_lossy(&bytes);
    if status.success() {
        let ran = tests_run(&output).map_or_else(String::new, |ran| format!(", {ran}"));
        println!("── {name}: ok in {:.0?}{ran}", started.elapsed());
        return Ok(());
    }
    println!("{}", tail(&output, SHOWN_LINES));
    bail!("{name} failed; the whole output is in {path}")
}

/// `3 tests run: 3 passed, 40 skipped`, from nextest's summary line: a pass that ran nothing shows.
fn tests_run(output: &str) -> Option<&str> {
    let line = output.lines().rfind(|line| line.contains("Summary ["))?;
    Some(line.split_once(']')?.1.trim())
}

/// The last `keep` lines of `text`.
fn tail(text: &str, keep: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(keep)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crates() -> Vec<Crate> {
        [("ot-store", "crates/store"), ("ot", "applications/cli")]
            .map(|(name, dir)| Crate {
                name: name.to_owned(),
                dir: dir.to_owned(),
            })
            .to_vec()
    }

    #[test]
    fn a_crate_is_named_by_package_folder_or_path() {
        for (given, package) in [
            ("ot-store", "ot-store"),
            ("store", "ot-store"),
            ("crates/store/", "ot-store"),
            ("ot", "ot"),
            ("cli", "ot"),
        ] {
            assert_eq!(resolve(&crates(), given).unwrap(), package, "{given}");
        }
        let error = resolve(&crates(), "ot-cli").unwrap_err().to_string();
        assert!(error.contains("the crates are ot-store, ot"), "{error}");
    }

    #[test]
    fn the_filter_keeps_to_the_named_crates() {
        let both = BTreeSet::from(["ot".to_owned(), "ot-store".to_owned()]);
        assert_eq!(filter(&both, None), "package(=ot)|package(=ot-store)");
        assert_eq!(
            filter(&both, Some("migrates")),
            "(package(=ot)|package(=ot-store))&test(migrates)"
        );
    }

    #[test]
    fn a_pass_says_how_many_tests_ran() {
        let output = "   Finished\n     Summary [   0.031s] 3 tests run: 3 passed, 40 skipped\n";
        assert_eq!(tests_run(output), Some("3 tests run: 3 passed, 40 skipped"));
        assert_eq!(tests_run("Finished\n"), None);
    }

    #[test]
    fn a_failure_shows_the_end_of_its_output() {
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(tail("a", 2), "a");
    }
}
