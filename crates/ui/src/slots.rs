//! The `data-slot` attributes: the parts of the app a theme's CSS can count on (`docs/themes.md`).
//! Class names are not promised. This holds only the check that the page and the list agree.

use std::collections::BTreeSet;
use std::path::Path;

const DOC: &str = include_str!("../../../docs/themes.md");

/// Every file of this crate but this one, as (name, text).
fn sources(folder: &Path, found: &mut Vec<(String, String)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            sources(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("slots.rs") {
            found.push((path.display().to_string(), std::fs::read_to_string(&path)?));
        }
    }
    Ok(())
}

fn ui() -> Vec<(String, String)> {
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    )
    .unwrap_or_else(|err| panic!("cannot read the sources: {err}"));
    found
}

/// The slots of the table: the rows that start with a name in code marks.
fn documented() -> BTreeSet<&'static str> {
    DOC.lines()
        .filter_map(|line| line.strip_prefix("| `")?.split_once("` |"))
        .map(|(name, _)| name)
        .collect()
}

#[test]
fn the_documented_slots_are_the_ones_in_the_ui() {
    let mut used = BTreeSet::new();
    let ui = ui();
    for (_, text) in &ui {
        for rest in text.split("\"data-slot\": \"").skip(1) {
            used.insert(rest.split('"').next().unwrap_or_default());
        }
    }
    assert!(documented().contains("permission-card"));
    assert_eq!(documented(), used);
}

/// `button` is on many elements, so a new one is easily left without it.
#[test]
fn every_btn_has_the_button_slot() {
    for (name, text) in ui() {
        let mut lines = text.lines().peekable();
        while let Some(line) = lines.next() {
            let is_btn = line
                .split_once("class: ")
                .is_some_and(|(_, class)| class.starts_with("\"btn\"") || class.contains("\"btn "));
            if is_btn {
                let slot = "\"data-slot\": \"button\"";
                let next = lines.peek().copied().unwrap_or_default();
                assert!(line.contains(slot) || next.contains(slot), "{name}: {line}");
            }
        }
    }
}
