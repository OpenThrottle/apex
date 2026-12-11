//! A repository's committed loop commands: `<primary checkout>/.openthrottle/ot-loop.json`, in
//! v1's shape. Each of `setup`, `validation` and `finalValidation` is a block with a `commands`
//! array of strings and an optional `timeoutMinutes`; other keys (such as `uiVerification`) are
//! ignored. `validation.skipBeforeFinal` (a boolean, default false) opts a run out of the per-task
//! validation on a plan's last task when a final list runs straight after it; like
//! `timeoutMinutes`, it is not part of the text an approval covers.
//!
//! The file is repository text that ends up as shell commands, so it is read like
//! `worktree.json` ([`crate::custom_worktree::read_config`]): from the primary checkout, at most
//! [`MAX_CONFIG_BYTES`](crate::custom_worktree::MAX_CONFIG_BYTES), and a symlink that leaves the checkout is refused. A missing file is an
//! empty config; anything else wrong is an error with a readable reason.
//!
//! A list runs only when the user approved its exact text: [`list_hash`] is what an approval is
//! keyed on, and the caller compares it with the stored hash at the moment of use.

use std::path::Path;

use serde_json::Value;

use crate::custom_worktree::{command_hash, read_bounded};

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
    let path = primary.join(CONFIG_PATH);
    // Resolve every link first: the file must really live inside the checkout.
    let Ok(resolved) = std::fs::canonicalize(&path) else {
        return Ok(LoopFile::default());
    };
    let root = std::fs::canonicalize(primary)
        .map_err(|err| format!("{CONFIG_PATH}: the checkout cannot be read: {err}"))?;
    if !resolved.starts_with(&root) {
        return Err(format!(
            "{CONFIG_PATH} points outside the repository's checkout"
        ));
    }
    let text = read_bounded(&resolved).map_err(|why| format!("{CONFIG_PATH}: {why}"))?;
    parse(&text)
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
    })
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
        assert!(!file.skip_validation_before_final);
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
            Some((strings(&["cargo fmt --all --check"]), Some(5)))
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
