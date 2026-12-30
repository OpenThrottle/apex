//! The sites a repository's loop runs may open in the signed-in browser:
//! `<primary checkout>/.openthrottle/browser.json`, `{ "sites": ["claude.ai"] }`. `sites` is the
//! only key, besides a `$schema` for editors, which is ignored. An entry allows the host and its subdomains, as one of `browser.allowedSites` does,
//! and is normalized the same way ([`normalize_site`]).
//!
//! The file widens what an agent may reach, so it is read like the other committed config files:
//! from the primary checkout (never a run's worktree, where the agent could edit it), at most
//! [`MAX_CONFIG_BYTES`](crate::custom_worktree::MAX_CONFIG_BYTES), and a symlink that leaves the
//! checkout is refused. The list counts only when the user approved exactly it: an approval is
//! keyed on [`list_hash`](crate::loop_config::list_hash) of the normalized sites, in order.

use std::path::Path;

use ot_domain::normalize_site;
use serde_json::Value;

use crate::config_object::{ConfigObject, SCHEMA_KEY};
use crate::custom_worktree::read_checkout_file;

/// The config file, relative to the repository's primary checkout.
pub const CONFIG_PATH: &str = ".openthrottle/browser.json";

/// Read `<primary>/.openthrottle/browser.json` now: its sites, normalized, without duplicates, in
/// the file's order. Empty when there is no file or it names no site.
///
/// # Errors
/// A readable reason when the file is unreadable, too big, not UTF-8, not JSON, not an object, has
/// a key other than `sites` and `$schema`, or `sites` is not an array of host names.
pub fn read_sites(primary: &Path) -> Result<Vec<String>, String> {
    match read_checkout_file(primary, CONFIG_PATH)? {
        Some(text) => parse(&text),
        None => Ok(Vec::new()),
    }
}

/// Parse the file's text.
///
/// # Errors
/// As [`read_sites`].
pub fn parse(text: &str) -> Result<Vec<String>, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| format!("{CONFIG_PATH} is not valid JSON: {err}"))?;
    let object = ConfigObject::new(&value, "")
        .ok_or_else(|| format!("{CONFIG_PATH} must be a JSON object"))?;
    if let Some(key) = object.unknown_keys(&[SCHEMA_KEY, "sites"]).next() {
        return Err(format!(
            "{CONFIG_PATH}: unknown key {key:?} (the only key is \"sites\")"
        ));
    }
    let Some(entries) = object.get("sites") else {
        return Ok(Vec::new());
    };
    let bad = || format!("{CONFIG_PATH}: \"sites\" must be an array of strings");
    let mut sites: Vec<String> = Vec::new();
    for entry in entries.as_array().ok_or_else(bad)? {
        let entry = entry.as_str().ok_or_else(bad)?;
        let site = normalize_site(entry)
            .map_err(|why| format!("{CONFIG_PATH}: the site {entry:?} {why}"))?;
        if !sites.contains(&site) {
            sites.push(site);
        }
    }
    Ok(sites)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_worktree::MAX_CONFIG_BYTES;
    use crate::loop_config::list_hash;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn a_valid_list_is_normalized_in_the_files_order() {
        assert_eq!(
            parse(r#"{ "sites": ["https://Claude.ai/artifact/x", "example.com:443"] }"#),
            Ok(strings(&["claude.ai", "example.com"]))
        );
        assert_eq!(parse(r#"{ "sites": [] }"#), Ok(Vec::new()));
        assert_eq!(parse("{}"), Ok(Vec::new()));
    }

    #[test]
    fn duplicates_are_dropped() {
        assert_eq!(
            parse(r#"{ "sites": ["b.com", "a.com", "B.com", "*.a.com"] }"#),
            Ok(strings(&["b.com", "a.com"]))
        );
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        let err = parse(r#"{ "sites": ["a.com"], "profile": "/tmp/p" }"#).err();
        assert!(err.is_some_and(|why| why.contains("\"profile\"")));
    }

    #[test]
    fn an_entry_that_is_not_a_host_is_an_error_naming_it() {
        for entry in ["not a host", "", "a..com", "host:port"] {
            let text = serde_json::json!({ "sites": ["a.com", entry] }).to_string();
            let err = parse(&text).err();
            assert!(
                err.is_some_and(|why| why.contains(&format!("{entry:?}"))),
                "{entry:?}"
            );
        }
        for bad in [
            "nope",
            "[]",
            r#"{ "sites": "a.com" }"#,
            r#"{ "sites": [1] }"#,
        ] {
            let err = parse(bad).err();
            assert!(err.is_some_and(|why| why.contains(CONFIG_PATH)), "{bad}");
        }
    }

    #[test]
    fn the_hash_follows_the_sites_and_their_order_not_the_files_spelling() -> Result<(), String> {
        let hash = |text: &str| parse(text).map(|sites| list_hash(&sites));
        let base = hash(r#"{"sites":["a.com","b.com"]}"#)?;
        assert_eq!(
            base,
            hash("{\n  \"sites\": [ \" A.com \",\n \"B.COM\" ]\n}\n")?
        );
        for other in [
            r#"{"sites":["b.com","a.com"]}"#,
            r#"{"sites":["a.com"]}"#,
            r#"{"sites":["a.com","b.com","c.com"]}"#,
            r#"{"sites":["a.com","c.com"]}"#,
        ] {
            assert_ne!(base, hash(other)?, "{other}");
        }
        Ok(())
    }

    /// Which sites it names is up to whoever edits it: only that every entry is usable is checked.
    #[test]
    fn this_repositorys_own_file_is_valid() {
        let sites = parse(include_str!("../../../.openthrottle/browser.json"));
        assert!(sites.as_ref().is_ok_and(|s| !s.is_empty()), "{sites:?}");
    }

    #[test]
    fn reads_the_file_with_the_shared_limits() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        assert_eq!(read_sites(&primary), Ok(Vec::new()));

        let path = primary.join(CONFIG_PATH);
        std::fs::write(&path, r#"{ "sites": ["claude.ai"] }"#)?;
        assert_eq!(read_sites(&primary), Ok(strings(&["claude.ai"])));

        std::fs::write(&path, vec![b' '; usize::try_from(MAX_CONFIG_BYTES)? + 1])?;
        assert!(read_sites(&primary).is_err_and(|why| why.contains("larger than")));

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.json");
            std::fs::write(&outside, r#"{ "sites": ["evil.example"] }"#)?;
            std::fs::remove_file(&path)?;
            std::os::unix::fs::symlink(&outside, &path)?;
            assert!(read_sites(&primary).is_err_and(|why| why.contains("outside")));
        }
        Ok(())
    }
}
