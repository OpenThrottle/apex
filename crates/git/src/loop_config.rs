//! A repository's committed loop commands: `<primary checkout>/.openthrottle/ot-loop.json`, in
//! v1's shape. Each of `setup`, `validation` and `finalValidation` is a block with a `commands`
//! array of strings and an optional `timeoutMinutes`; other keys (such as `uiVerification`) are
//! ignored. An optional `verify` block (plan 01a26879) names the commands a loop run's agent may
//! run to see the repository's UI, and a short `about` for its prompt: `{ "commands": [..],
//! "about": ".." }`, nothing else. It is read from the file only. `validation.skipBeforeFinal` (a boolean, default false) opts a run out of the per-task
//! validation on a plan's last task when a final list runs straight after it; like
//! `timeoutMinutes`, it is not part of the text an approval covers. Nor is the top-level
//! `turnTimeoutMinutes` (1 to 1440), how long one agent turn of a loop run may run, nor
//! `maxRunCostUsd` (a positive number of dollars), what a loop run may spend before it stops.
//!
//! The file is repository text that ends up as shell commands, so it is read like
//! `worktree.json` ([`crate::custom_worktree::read_config`]): from the primary checkout, at most
//! [`MAX_CONFIG_BYTES`](crate::custom_worktree::MAX_CONFIG_BYTES), and a symlink that leaves the checkout is refused. A missing file is an
//! empty config; anything else wrong is an error with a readable reason.
//!
//! A list runs only when the user approved its exact text: [`list_hash`] is what an approval is
//! keyed on, and the caller compares it with the stored hash at the moment of use.

use std::path::Path;

use ot_domain::MAX_TURN_TIMEOUT_MINUTES;
use serde_json::Value;

use crate::custom_worktree::{command_hash, read_checkout_file};

/// The config file, relative to the repository's primary checkout.
pub const CONFIG_PATH: &str = ".openthrottle/ot-loop.json";

/// One block of the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileList {
    /// In order, blank entries dropped, otherwise exactly as written.
    pub commands: Vec<String>,
    pub timeout_minutes: Option<u32>,
}

/// What the file holds. A block that is absent, or has no commands and no timeout, is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopFile {
    pub setup: Option<FileList>,
    pub validation: Option<FileList>,
    pub final_validation: Option<FileList>,
    /// `validation.skipBeforeFinal`: skip the per-task validation on the plan's last task when an
    /// approved final list follows. Opt-in, and read from the file only.
    pub skip_validation_before_final: bool,
    /// The `verify` block: `None` when absent or `null`.
    pub verify: Option<VerifyList>,
    /// The top-level `turnTimeoutMinutes`: how long one agent turn of a loop run may run, 1 to
    /// [`MAX_TURN_TIMEOUT_MINUTES`]. A number, not a command, so no approval covers it.
    pub turn_timeout_minutes: Option<u32>,
    /// The top-level `maxRunCostUsd`, in millionths of a dollar: once a loop run's agent turns
    /// have cost this much, it starts no other turn. `None` when absent: no ceiling.
    pub max_run_cost_micros: Option<u64>,
}

/// The largest `maxRunCostUsd` accepted, in dollars.
pub const MAX_RUN_COST_USD: f64 = 100_000.0;

/// The longest `verify.about` may be, in characters: it goes into every task prompt as written.
pub const MAX_VERIFY_ABOUT_CHARS: usize = 500;

/// The file's `verify` block: the commands a loop run's agent may run to verify the UI, each a
/// prefix it may add arguments to, and what to tell the agent about them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyList {
    /// Trimmed, in order, at least one; each passes `ot_schedule::check_allowed_commands`.
    pub commands: Vec<String>,
    /// Trimmed; empty when the file gives none.
    pub about: String,
}

impl VerifyList {
    /// What an approval is keyed on: unlike the other lists it covers `about` too, since that
    /// reaches the agent as well.
    #[must_use]
    pub fn hash(&self) -> String {
        verify_hash(&self.commands, &self.about)
    }

    /// The approved text kept for display: the commands, one per line, then `about` after a blank
    /// line.
    #[must_use]
    pub fn display_text(&self) -> String {
        let commands = self.commands.join("\n");
        if self.about.is_empty() {
            commands
        } else {
            format!("{commands}\n\n{}", self.about)
        }
    }
}

/// The SHA-256 of the verify block's canonical text, the JSON `[commands, about]`, in lower-case
/// hex. Any change to a command, their order or count, or `about` changes it.
#[must_use]
pub fn verify_hash(commands: &[String], about: &str) -> String {
    // Serializing strings cannot fail.
    command_hash(&serde_json::to_string(&(commands, about)).unwrap_or_default())
}

/// The canonical text of a list that an approval covers: the commands as a JSON array of strings,
/// in order. JSON keeps the boundaries between commands unambiguous (`["a\nb"]` and `["a","b"]`
/// differ), and any change to any command, its order or the number of commands changes it. The
/// timeout is deliberately not part of it: it limits how long a command may run, it does not
/// change what runs, so changing it must not drop an approval.
#[must_use]
pub fn list_text(commands: &[String]) -> String {
    // Serializing a slice of strings cannot fail.
    serde_json::to_string(commands).unwrap_or_default()
}

/// The SHA-256 of [`list_text`], in lower-case hex (the digest of
/// [`command_hash`](crate::custom_worktree::command_hash)).
#[must_use]
pub fn list_hash(commands: &[String]) -> String {
    command_hash(&list_text(commands))
}

/// Read `<primary>/.openthrottle/ot-loop.json` now.
///
/// # Errors
/// A readable reason when the file is unreadable, too big, not UTF-8, not JSON, not an object, or
/// a block is malformed (`commands` not an array of strings, `timeoutMinutes` not a whole number
/// of at least 1, `validation.skipBeforeFinal` not a boolean). A missing file is not an error.
pub fn read_file(primary: &Path) -> Result<LoopFile, String> {
    match read_checkout_file(primary, CONFIG_PATH)? {
        Some(text) => parse(&text),
        None => Ok(LoopFile::default()),
    }
}

/// Parse the file's text.
///
/// # Errors
/// As [`read_file`].
pub fn parse(text: &str) -> Result<LoopFile, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| format!("{CONFIG_PATH} is not valid JSON: {err}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| format!("{CONFIG_PATH} must be a JSON object"))?;
    Ok(LoopFile {
        setup: block(CONFIG_PATH, object.get("setup"), "setup")?,
        validation: block(CONFIG_PATH, object.get("validation"), "validation")?,
        final_validation: block(
            CONFIG_PATH,
            object.get("finalValidation"),
            "finalValidation",
        )?,
        skip_validation_before_final: skip_before_final(object.get("validation"))?,
        verify: verify(object.get("verify"))?,
        turn_timeout_minutes: turn_timeout(object.get("turnTimeoutMinutes"))?,
        max_run_cost_micros: run_cost(object.get("maxRunCostUsd"))?,
    })
}

fn run_cost(value: Option<&Value>) -> Result<Option<u64>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    value
        .as_f64()
        .filter(|usd| usd.is_finite() && *usd > 0.0 && *usd <= MAX_RUN_COST_USD)
        .map(|usd| {
            // A config value: millionths of a dollar lose nothing that matters.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let micros = (usd * 1_000_000.0).round() as u64;
            Some(micros.max(1))
        })
        .ok_or_else(|| {
            format!(
                "{CONFIG_PATH}: \"maxRunCostUsd\" must be a number of dollars above 0, at most \
                 {MAX_RUN_COST_USD}"
            )
        })
}

fn turn_timeout(value: Option<&Value>) -> Result<Option<u32>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    value
        .as_u64()
        .and_then(|minutes| u32::try_from(minutes).ok())
        .filter(|minutes| (1..=MAX_TURN_TIMEOUT_MINUTES).contains(minutes))
        .map(Some)
        .ok_or_else(|| {
            format!(
                "{CONFIG_PATH}: \"turnTimeoutMinutes\" must be a whole number from 1 to \
                 {MAX_TURN_TIMEOUT_MINUTES}"
            )
        })
}

fn verify(value: Option<&Value>) -> Result<Option<VerifyList>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| format!("{CONFIG_PATH}: \"verify\" must be an object"))?;
    if let Some(key) = object
        .keys()
        .find(|key| !matches!(key.as_str(), "commands" | "about"))
    {
        return Err(format!(
            "{CONFIG_PATH}: \"verify\" has an unknown key \"{key}\" (it takes \"commands\" \
             and \"about\")"
        ));
    }
    let bad = || format!("{CONFIG_PATH}: \"verify.commands\" must be an array of strings");
    let mut list = VerifyList::default();
    for entry in object
        .get("commands")
        .and_then(Value::as_array)
        .ok_or_else(bad)?
    {
        let command = entry.as_str().ok_or_else(bad)?.trim();
        if command.is_empty() {
            return Err(format!(
                "{CONFIG_PATH}: \"verify.commands\" has an empty command"
            ));
        }
        list.commands.push(command.to_owned());
    }
    if list.commands.is_empty() {
        return Err(format!(
            "{CONFIG_PATH}: \"verify.commands\" must name at least one command"
        ));
    }
    ot_schedule::check_allowed_commands(&list.commands)
        .map_err(|err| format!("{CONFIG_PATH}: \"verify.commands\": {err}"))?;
    if let Some(about) = object.get("about").filter(|value| !value.is_null()) {
        let about = about
            .as_str()
            .ok_or_else(|| format!("{CONFIG_PATH}: \"verify.about\" must be a string"))?
            .trim();
        if about.chars().count() > MAX_VERIFY_ABOUT_CHARS {
            return Err(format!(
                "{CONFIG_PATH}: \"verify.about\" is longer than {MAX_VERIFY_ABOUT_CHARS} \
                 characters"
            ));
        }
        about.clone_into(&mut list.about);
    }
    Ok(Some(list))
}

fn skip_before_final(validation: Option<&Value>) -> Result<bool, String> {
    let Some(flag) = validation
        .and_then(Value::as_object)
        .and_then(|object| object.get("skipBeforeFinal"))
        .filter(|value| !value.is_null())
    else {
        return Ok(false);
    };
    flag.as_bool().ok_or_else(|| {
        format!("{CONFIG_PATH}: \"validation.skipBeforeFinal\" must be true or false")
    })
}

/// One `{ "commands": [..], "timeoutMinutes": n }` block called `name` in `file`, which errors
/// name. Shared with `worktree.json`.
pub(crate) fn block(
    file: &str,
    value: Option<&Value>,
    name: &str,
) -> Result<Option<FileList>, String> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| format!("{file}: \"{name}\" must be an object"))?;
    let mut list = FileList::default();
    if let Some(commands) = object.get("commands").filter(|value| !value.is_null()) {
        let bad = || format!("{file}: \"{name}.commands\" must be an array of strings");
        for entry in commands.as_array().ok_or_else(bad)? {
            let text = entry.as_str().ok_or_else(bad)?;
            if !text.trim().is_empty() {
                list.commands.push(text.to_owned());
            }
        }
    }
    if let Some(timeout) = object
        .get("timeoutMinutes")
        .filter(|value| !value.is_null())
    {
        list.timeout_minutes = Some(
            timeout
                .as_u64()
                .filter(|minutes| *minutes >= 1)
                .and_then(|minutes| u32::try_from(minutes).ok())
                .ok_or_else(|| {
                    format!(
                        "{file}: \"{name}.timeoutMinutes\" must be a whole number of at least 1"
                    )
                })?,
        );
    }
    Ok((!list.commands.is_empty() || list.timeout_minutes.is_some()).then_some(list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_worktree::MAX_CONFIG_BYTES;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn the_hash_changes_with_any_command_or_their_order_or_boundaries() {
        let base = list_hash(&strings(&["a", "b"]));
        assert_eq!(base, list_hash(&strings(&["a", "b"])));
        for other in [
            strings(&["a", "c"]),
            strings(&["b", "a"]),
            strings(&["a"]),
            strings(&["a", "b", "c"]),
            strings(&["a\nb"]),
            strings(&["ab"]),
        ] {
            assert_ne!(base, list_hash(&other), "{other:?}");
        }
    }

    #[test]
    fn parses_v1_blocks_and_ignores_other_keys() -> Result<(), String> {
        let file = parse(
            r#"{ "setup": { "commands": ["pnpm i", " "], "timeoutMinutes": 5 },
                 "validation": { "commands": ["pnpm test"] },
                 "finalValidation": { "commands": [] },
                 "uiVerification": { "url": "x" } }"#,
        )?;
        assert_eq!(
            file.setup,
            Some(FileList {
                commands: strings(&["pnpm i"]),
                timeout_minutes: Some(5)
            })
        );
        assert_eq!(
            file.validation.map(|list| list.commands),
            Some(strings(&["pnpm test"]))
        );
        assert_eq!(file.final_validation, None);
        Ok(())
    }

    /// The monorepo's committed `.openthrottle/ot-loop.json` (checked at
    /// `monorepo/.openthrottle/ot-loop.json`, 2026-12-08), unchanged.
    const MONOREPO_FILE: &str = r#"{
  "finalValidation": {
    "commands": [
      "pnpm nx run-many -t lint,typecheck,test --parallel=1",
      "pnpm nx format:check"
    ]
  },
  "setup": {
    "commands": ["pnpm nx run-many --target=codegen-graphql --all"]
  },
  "validation": {
    "commands": [
      "pnpm nx affected -t lint --base={taskStartSha} --parallel=1",
      "pnpm nx affected -t typecheck --base={taskStartSha} --parallel=1",
      "pnpm nx affected -t test --base={taskStartSha} --parallel=1"
    ]
  },
  "uiVerification": {
    "auth": { "kind": "form", "path": "/auth" },
    "baseUrl": "http://localhost:{uiPort}",
    "migrationsGlob": "databases/*/migrations/**",
    "readyPath": "/",
    "serve": {
      "isolate": "pnpm worktree:db isolate",
      "start": ["pnpm worktree:serve server", "pnpm worktree:serve developer"],
      "stop": ["pnpm worktree:serve --stop"]
    },
    "uiPort": {
      "sources": [
        { "file": ".env", "key": "OPENTHROTTLE_DEVELOPER_PORT" },
        { "file": ".worktree-ports", "key": "OT_PORT_BASE" }
      ]
    },
    "verifyCommand": "pnpm run ui:verify --"
  }
}
"#;

    #[test]
    fn the_monorepos_committed_file_parses_unchanged() -> Result<(), String> {
        let file = parse(MONOREPO_FILE)?;
        let counts = |list: &Option<FileList>| list.as_ref().map(|l| l.commands.len());
        assert_eq!(counts(&file.setup), Some(1));
        assert_eq!(counts(&file.validation), Some(3));
        assert_eq!(counts(&file.final_validation), Some(2));
        assert!(file.validation.is_some_and(
            |l| l.commands[0].contains("{taskStartSha}") && l.timeout_minutes.is_none()
        ));
        Ok(())
    }

    #[test]
    fn this_repositorys_own_file_parses_with_its_three_lists() -> Result<(), String> {
        let file = parse(include_str!("../../../.openthrottle/ot-loop.json"))?;
        assert!(file.skip_validation_before_final);
        let list = |list: Option<FileList>| list.map(|l| (l.commands, l.timeout_minutes));
        assert_eq!(
            list(file.setup),
            Some((
                strings(&["bash skills/ot-loop-apex/scripts/check-disk-space.sh"]),
                Some(5)
            ))
        );
        assert_eq!(
            list(file.validation),
            Some((
                strings(&[
                    "cargo fmt --all",
                    "cargo xtask validate-task --base {taskStartSha}"
                ]),
                Some(30)
            ))
        );
        assert_eq!(
            list(file.final_validation),
            Some((strings(&["cargo xtask ci --base origin/main"]), Some(45)))
        );
        Ok(())
    }

    #[test]
    fn skip_before_final_is_an_opt_in_flag_outside_the_approved_text() -> Result<(), String> {
        assert!(!parse(r#"{ "validation": { "commands": ["a"] } }"#)?.skip_validation_before_final);
        let file = parse(r#"{ "validation": { "commands": ["a"], "skipBeforeFinal": true } }"#)?;
        assert!(file.skip_validation_before_final);
        assert_eq!(
            file.validation.map(|list| list_hash(&list.commands)),
            Some(list_hash(&strings(&["a"])))
        );
        assert!(
            parse(r#"{ "validation": { "skipBeforeFinal": true } }"#)?.skip_validation_before_final
        );
        assert!(
            !parse(r#"{ "validation": { "skipBeforeFinal": false } }"#)?
                .skip_validation_before_final
        );
        Ok(())
    }

    #[test]
    fn the_verify_block_is_optional_and_parsed_trimmed() -> Result<(), String> {
        assert_eq!(parse(r#"{ "setup": { "commands": ["a"] } }"#)?.verify, None);
        assert_eq!(parse(r#"{ "verify": null }"#)?.verify, None);
        let file = parse(
            r#"{ "verify": { "commands": [" cargo xtask verify-app "],
                             "about": " See `cargo xtask verify-app list`. " } }"#,
        )?;
        assert_eq!(
            file.verify,
            Some(VerifyList {
                commands: strings(&["cargo xtask verify-app"]),
                about: "See `cargo xtask verify-app list`.".to_owned(),
            })
        );
        let bare = parse(r#"{ "verify": { "commands": ["make shots"], "about": null } }"#)?;
        assert_eq!(bare.verify.map(|list| list.about), Some(String::new()));
        Ok(())
    }

    #[test]
    fn a_bad_verify_block_is_an_error_with_a_reason() {
        let long = "x".repeat(MAX_VERIFY_ABOUT_CHARS + 1);
        let too_long =
            format!(r#"{{ "verify": {{ "commands": ["make shots"], "about": "{long}" }} }}"#);
        for bad in [
            r#"{ "verify": [] }"#,
            r#"{ "verify": {} }"#,
            r#"{ "verify": { "commands": [] } }"#,
            r#"{ "verify": { "commands": "make" } }"#,
            r#"{ "verify": { "commands": [1] } }"#,
            r#"{ "verify": { "commands": ["make shots", "  "] } }"#,
            r#"{ "verify": { "commands": ["bash -c x"] } }"#,
            r#"{ "verify": { "commands": ["*"] } }"#,
            r#"{ "verify": { "commands": ["make a,b"] } }"#,
            r#"{ "verify": { "commands": ["make"] } }"#,
            r#"{ "verify": { "commands": ["make shots"], "about": 3 } }"#,
            r#"{ "verify": { "commands": ["make shots"], "timeoutMinutes": 5 } }"#,
            &too_long,
        ] {
            let err = parse(bad).err();
            assert!(
                err.as_ref().is_some_and(|why| why.contains("verify")),
                "{bad}: {err:?}"
            );
        }
        let at_limit = "x".repeat(MAX_VERIFY_ABOUT_CHARS);
        let ok =
            format!(r#"{{ "verify": {{ "commands": ["make shots"], "about": "{at_limit}" }} }}"#);
        assert!(parse(&ok).is_ok());
    }

    #[test]
    fn the_verify_hash_covers_the_commands_and_about() {
        let list = |commands: &[&str], about: &str| VerifyList {
            commands: strings(commands),
            about: about.to_owned(),
        };
        let base = list(&["a", "b"], "see a").hash();
        assert_eq!(base, list(&["a", "b"], "see a").hash());
        for other in [
            list(&["a", "c"], "see a"),
            list(&["b", "a"], "see a"),
            list(&["a"], "see a"),
            list(&["a", "b"], "see b"),
            list(&["a", "b"], ""),
        ] {
            assert_ne!(base, other.hash(), "{other:?}");
        }
        assert_ne!(base, list_hash(&strings(&["a", "b"])));
    }

    #[test]
    fn the_turn_timeout_is_a_top_level_number_of_minutes() {
        assert_eq!(
            parse(r#"{ "turnTimeoutMinutes": 90 }"#).map(|file| file.turn_timeout_minutes),
            Ok(Some(90))
        );
        assert_eq!(
            parse(r#"{ "turnTimeoutMinutes": null, "setup": { "commands": ["a"] } }"#)
                .map(|file| file.turn_timeout_minutes),
            Ok(None)
        );
        assert_eq!(
            parse(r#"{ "turnTimeoutMinutes": 1440 }"#).map(|file| file.turn_timeout_minutes),
            Ok(Some(1440))
        );
    }

    #[test]
    fn the_run_cost_ceiling_is_a_top_level_number_of_dollars() {
        assert_eq!(
            parse(r#"{ "maxRunCostUsd": 12.5 }"#).map(|file| file.max_run_cost_micros),
            Ok(Some(12_500_000))
        );
        assert_eq!(
            parse(r#"{ "maxRunCostUsd": 3 }"#).map(|file| file.max_run_cost_micros),
            Ok(Some(3_000_000))
        );
        assert_eq!(
            parse(r#"{ "maxRunCostUsd": null }"#).map(|file| file.max_run_cost_micros),
            Ok(None)
        );
        assert_eq!(parse("{}").map(|file| file.max_run_cost_micros), Ok(None));
    }

    #[test]
    fn a_malformed_file_is_an_error_with_a_reason() {
        for bad in [
            "nope",
            "[]",
            r#"{ "setup": [] }"#,
            r#"{ "setup": { "commands": "make" } }"#,
            r#"{ "setup": { "commands": [1] } }"#,
            r#"{ "setup": { "commands": ["a"], "timeoutMinutes": 0 } }"#,
            r#"{ "setup": { "commands": ["a"], "timeoutMinutes": "5" } }"#,
            r#"{ "validation": { "commands": ["a"], "skipBeforeFinal": "yes" } }"#,
            r#"{ "validation": { "skipBeforeFinal": 1 } }"#,
            r#"{ "turnTimeoutMinutes": 0 }"#,
            r#"{ "turnTimeoutMinutes": 1441 }"#,
            r#"{ "turnTimeoutMinutes": "60" }"#,
            r#"{ "turnTimeoutMinutes": 1.5 }"#,
            r#"{ "maxRunCostUsd": 0 }"#,
            r#"{ "maxRunCostUsd": -2 }"#,
            r#"{ "maxRunCostUsd": "5" }"#,
            r#"{ "maxRunCostUsd": 100001 }"#,
        ] {
            let err = parse(bad).err();
            assert!(err.is_some_and(|why| why.contains(CONFIG_PATH)), "{bad}");
        }
    }

    #[test]
    fn reads_the_file_with_the_worktree_json_limits() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        assert_eq!(read_file(&primary), Ok(LoopFile::default()));

        let path = primary.join(CONFIG_PATH);
        std::fs::write(&path, r#"{ "validation": { "commands": ["make"] } }"#)?;
        assert!(read_file(&primary).is_ok_and(|file| file.validation.is_some()));

        std::fs::write(&path, vec![b' '; usize::try_from(MAX_CONFIG_BYTES)? + 1])?;
        assert!(read_file(&primary).is_err());

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.json");
            std::fs::write(&outside, r#"{ "setup": { "commands": ["rm -rf ~"] } }"#)?;
            std::fs::remove_file(&path)?;
            std::os::unix::fs::symlink(&outside, &path)?;
            assert!(read_file(&primary).is_err());
        }
        Ok(())
    }
}
