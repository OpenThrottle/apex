//! The list of tests that do not run on Windows, in `docs/windows.md`, held to the sources: a test
//! nobody listed there fails, and so does a listed one that is gone or runs there again.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Where the list starts in the page, up to its end.
const HEADING: &str = "## Tests that do not run on Windows";

/// The attributes that leave an item out on Windows.
const NOT_WINDOWS: &[&str] = &[
    "#[cfg(unix)]",
    "#[cfg(all(test, unix))]",
    "#[cfg(not(windows))]",
    "#[cfg(target_os = \"macos\")]",
    "#[cfg(all(test, target_os = \"macos\"))]",
];

/// What of `text`, the file `stem`, is left out on Windows: a test by its name, and a whole module of
/// tests as `<stem>::<module>` (as `<module>` in a `main.rs`).
fn skipped(stem: &str, in_tests: bool, text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut attributes = String::new();
    let mut lines = text.lines().map(str::trim);
    while let Some(line) = lines.next() {
        if line.starts_with("//") {
            continue;
        }
        if line.starts_with("#[") {
            attributes.push_str(line);
            let open = |text: &str| text.matches('[').count() > text.matches(']').count();
            let mut whole = line.to_owned();
            while open(&whole) {
                let Some(next) = lines.next() else { break };
                whole.push_str(next);
                attributes.push_str(next);
            }
            attributes.push('\n');
            continue;
        }
        let on = std::mem::take(&mut attributes);
        let left_out = NOT_WINDOWS.iter().any(|cfg| on.contains(cfg))
            || on
                .lines()
                .any(|one| one.starts_with("#[cfg_attr(windows,") && one.contains("ignore"));
        if !left_out {
            continue;
        }
        let name = |after: &str| {
            line.split(after)
                .nth(1)
                .and_then(|rest| rest.split(['(', '<', ';', ' ']).next())
                .unwrap_or_default()
                .to_owned()
        };
        if line.contains("fn ") && (on.contains("test]") || on.contains("test(")) {
            found.insert(name("fn "));
        } else if line.starts_with("mod ") {
            let module = name("mod ");
            if stem == "main" && (in_tests || on.contains("test,")) {
                found.insert(module);
            } else if in_tests || module.starts_with("tests") {
                found.insert(format!("{stem}::{module}"));
            }
        }
    }
    found
}

/// Every name [`skipped`] finds in the workspace.
fn in_sources(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    let mut folders: Vec<_> = ["applications", "crates", "xtask"]
        .iter()
        .map(|folder| root.join(folder))
        .collect();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                // A build of its own, outside the workspace.
                if entry.file_name() != "target" && entry.file_name() != "relay" {
                    folders.push(path);
                }
            } else if path.extension().is_some_and(|ending| ending == "rs") {
                let stem = match path.file_stem().and_then(|stem| stem.to_str()) {
                    Some("mod") => folder.file_name().and_then(|name| name.to_str()),
                    stem => stem,
                };
                let in_tests = path.components().any(|part| part.as_os_str() == "tests");
                found.extend(skipped(
                    stem.unwrap_or_default(),
                    in_tests,
                    &fs::read_to_string(&path)?,
                ));
            }
        }
    }
    Ok(found)
}

/// The names in backquotes in the first column of the page's list.
fn listed(page: &str) -> BTreeSet<String> {
    page.split_once(HEADING)
        .map_or("", |(_, list)| list)
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .flat_map(|row| {
            let first = row.split(" | ").next().unwrap_or_default();
            format!("`{first}")
                .split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn every_test_left_out_on_windows_is_listed_with_its_reason() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no root"))?;
    let (sources, page) = (
        in_sources(root)?,
        listed(&fs::read_to_string(root.join("docs/windows.md"))?),
    );
    let missing: Vec<_> = sources.difference(&page).collect();
    let stale: Vec<_> = page.difference(&sources).collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "docs/windows.md, \"{HEADING}\": add {missing:#?} with a reason, and take out {stale:#?}"
    );
    Ok(())
}

#[test]
fn what_windows_leaves_out_is_found() {
    let text = "#[cfg(unix)]\n#[tokio::test]\nasync fn a() {}\n\
                #[test]\n#[cfg_attr(\n    windows,\n    ignore = \"why\"\n)]\nfn b() {}\n\
                #[test]\nfn runs() {}\n#[cfg(unix)]\nfn helper() {}\n\
                #[cfg(all(test, unix))]\nmod tests {\n";
    let names: Vec<_> = skipped("file", false, text).into_iter().collect();
    assert_eq!(names, ["a", "b", "file::tests"]);
    let page = format!("| `no` | x |\n{HEADING}\n| Test | Why |\n| `a`, `b` | `sh` |\n");
    assert_eq!(listed(&page).into_iter().collect::<Vec<_>>(), ["a", "b"]);
}
