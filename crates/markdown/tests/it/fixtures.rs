//! Each `fixtures/<name>.md` parses to the tree in `fixtures/<name>.json`, and its plain text is
//! `fixtures/<name>.txt`. After a deliberate change, regenerate them with
//! `OT_MARKDOWN_BLESS=1 cargo nextest run -p ot-markdown` and review the diff.

use std::fs;
use std::path::{Path, PathBuf};

use ot_markdown::{Document, parse, to_plain_text};

fn fixtures() -> Vec<PathBuf> {
    // The run-time value first: a test binary cloned from another worktree's target dir (the
    // worktree seed) still carries that worktree's compile-time path.
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR")
        .unwrap_or_else(|_| env!("CARGO_MANIFEST_DIR").to_owned());
    let dir = Path::new(&manifest_dir).join("tests/fixtures");
    let entries = fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    paths.sort();
    assert!(
        paths.len() >= 9,
        "fixtures went missing from {}",
        dir.display()
    );
    paths
}

#[test]
fn fixtures_parse_to_their_expected_trees() {
    let bless = std::env::var_os("OT_MARKDOWN_BLESS").is_some();
    let mut failures = Vec::new();
    for md in fixtures() {
        let source = fs::read_to_string(&md).unwrap();
        let doc = parse(&source);
        let tree = serde_json::to_string_pretty(&doc).unwrap() + "\n";
        let text = to_plain_text(&doc) + "\n";
        for (path, actual) in [
            (md.with_extension("json"), &tree),
            (md.with_extension("txt"), &text),
        ] {
            if bless {
                fs::write(&path, actual).unwrap();
            } else if fs::read_to_string(&path).ok().as_ref() != Some(actual) {
                failures.push(path.display().to_string());
            }
        }
        // The tree round-trips through serde unchanged: it is the wire and FFI contract.
        let back: Document = serde_json::from_str(&tree).unwrap();
        assert_eq!(back, doc, "{} does not round-trip", md.display());
    }
    assert!(
        failures.is_empty(),
        "fixtures differ (rerun with OT_MARKDOWN_BLESS=1 and review): {failures:#?}"
    );
}

#[test]
fn reference_ids_lists_each_referenced_id_once_in_order() {
    let doc = parse(
        "See 9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8 and `01A2335D-C91A-7FD9-AD93-072D7F1FA7B7`.\n\n\
         - again 9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8\n\n\
         ```\n01a2335d-c91c-7776-a644-cd7e001fd605\n```\n",
    );
    assert_eq!(
        doc.reference_ids(),
        [
            "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8",
            "01a2335d-c91a-7fd9-ad93-072d7f1fa7b7"
        ]
    );
}
