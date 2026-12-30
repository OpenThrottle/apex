//! What a repository shares with everyone who clones it (plan 01a2bf50):
//! `<primary checkout>/.openthrottle/project.json`, with an `icon`, a `defaultThreadMode`, defaults
//! for two `worktree` settings and a list of `actions`. Every key is optional; the published schema
//! is `schemas/project.schema.json`.
//!
//! It is read like the other committed config files: from the primary checkout (never a thread's
//! worktree, where an agent could edit it), at most
//! [`MAX_CONFIG_BYTES`](crate::custom_worktree::MAX_CONFIG_BYTES), and a symlink that leaves the
//! checkout is refused. Unlike them, one bad value costs only itself: it is left out with a warning
//! and the rest loads. A key this version does not know is a warning too, so an older apex can read
//! a newer file.
//!
//! An action is repository text that ends up as a shell command, so it runs only when the user
//! approved exactly it: an approval is keyed on [`action_hash`], which the caller compares with the
//! stored one at the moment of use. The other values run nothing and need no approval.

use std::path::{Component, Path};

use ot_domain::{
    MAX_ACTIONS_PER_REPOSITORY, ProjectConfig, ProjectWorktreeDefaults, SharedAction, Submodules,
    ThreadMode, clean_action_command, clean_action_name, clean_preview_url,
};
use serde_json::Value;

use crate::config_object::{ConfigObject, SCHEMA_KEY};
use crate::custom_worktree::{command_hash, read_checkout_file};

/// The config file, relative to the repository's primary checkout.
pub const CONFIG_PATH: &str = ".openthrottle/project.json";

/// How much of a value a warning quotes, in characters.
const QUOTE_MAX: usize = 80;

/// Read `<primary>/.openthrottle/project.json` now. A missing file is an empty config without a
/// warning; one that cannot be used at all is an empty config with one warning.
#[must_use]
pub fn read_project_config(primary: &Path) -> ProjectConfig {
    match read_checkout_file(primary, CONFIG_PATH) {
        Ok(Some(text)) => parse(&text),
        Ok(None) => ProjectConfig::default(),
        Err(why) => unusable(why),
    }
}

/// What the file gives for a new worktree, read now. It never stops one from being made: a file or
/// value that cannot be used gives nothing, so the next source decides, and is logged.
#[must_use]
pub fn read_worktree_defaults(primary: &Path) -> ProjectWorktreeDefaults {
    let config = read_project_config(primary);
    for warning in &config.warnings {
        tracing::warn!(repository = %primary.display(), "{warning}");
    }
    config.worktree
}

/// Parse the file's text. What is wrong is in [`ProjectConfig::warnings`].
#[must_use]
pub fn parse(text: &str) -> ProjectConfig {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => return unusable(format!("{CONFIG_PATH} is not valid JSON: {err}")),
    };
    let Some(object) = ConfigObject::new(&value, "") else {
        return unusable(format!("{CONFIG_PATH} must be a JSON object"));
    };
    let mut warnings = Warnings::default();
    warnings.unknown_keys(
        &object,
        &[
            SCHEMA_KEY,
            "icon",
            "defaultThreadMode",
            "worktree",
            "actions",
        ],
        "",
    );
    let icon = icon(&object, &mut warnings);
    let default_thread_mode = choice(
        &object,
        "defaultThreadMode",
        "\"defaultThreadMode\"",
        ThreadMode::parse,
        "\"checkout\" or \"worktree\"",
        &mut warnings,
    );
    let worktree = worktree(&object, &mut warnings);
    let actions = actions(&object, &mut warnings);
    ProjectConfig {
        icon,
        default_thread_mode,
        worktree,
        actions,
        warnings: warnings.0,
    }
}

/// What an approval of `action` is keyed on: the SHA-256, in lower-case hex, of everything that
/// decides what runs, when, and what the signed-in browser opens. The name is not part of it, and
/// neither is how the file spells the values (key order, whitespace, a `false` left out).
#[must_use]
pub fn action_hash(action: &SharedAction) -> String {
    // Every field is named, so that a new one cannot be left out by accident.
    let SharedAction {
        name: _,
        command,
        run_on_settle,
        stop_on_settle,
        preview_url,
        open_preview,
    } = action;
    let canonical = serde_json::json!([
        command,
        run_on_settle,
        stop_on_settle,
        preview_url,
        open_preview
    ]);
    command_hash(&canonical.to_string())
}

fn unusable(why: String) -> ProjectConfig {
    ProjectConfig {
        warnings: vec![why],
        ..ProjectConfig::default()
    }
}

#[derive(Default)]
struct Warnings(Vec<String>);

impl Warnings {
    /// `what` is wrong and was left out.
    fn ignored(&mut self, what: &str) {
        self.0
            .push(format!("{CONFIG_PATH}: {what} and was ignored"));
    }

    /// `place` says where the object is, such as ` in "worktree"`; empty at the top level.
    fn unknown_keys(&mut self, object: &ConfigObject<'_>, known: &[&str], place: &str) {
        for key in object.unknown_keys(known) {
            self.ignored(&format!(
                "the key {}{place} is not known to this version",
                quoted(key)
            ));
        }
    }
}

/// `text` in quotes, cut when it is long.
fn quoted(text: &str) -> String {
    if text.chars().count() <= QUOTE_MAX {
        return format!("{text:?}");
    }
    let start: String = text.chars().take(QUOTE_MAX).collect();
    format!("{:?}", format!("{start}…"))
}

/// A value of the file; `null` reads as absent, as in the other config files.
fn present<'a>(object: &ConfigObject<'a>, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|value| !value.is_null())
}

fn icon(object: &ConfigObject<'_>, warnings: &mut Warnings) -> Option<String> {
    let value = present(object, "icon")?;
    let Some(path) = value
        .as_str()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    else {
        warnings.ignored("\"icon\" must be the path of an image in the repository");
        return None;
    };
    let inside = !path.contains("://")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !inside {
        warnings.ignored(&format!(
            "\"icon\" must be a path inside the repository, relative to its root, not {},",
            quoted(path)
        ));
        return None;
    }
    Some(path.to_owned())
}

/// The value of `key` when `parse` knows it; `label` and `expected` are for the warning.
fn choice<T>(
    object: &ConfigObject<'_>,
    key: &str,
    label: &str,
    parse: fn(&str) -> Option<T>,
    expected: &str,
    warnings: &mut Warnings,
) -> Option<T> {
    let value = present(object, key)?;
    let found = value.as_str().and_then(parse);
    if found.is_none() {
        warnings.ignored(&format!("{label} must be {expected}"));
    }
    found
}

fn flag(
    object: &ConfigObject<'_>,
    key: &str,
    label: &str,
    warnings: &mut Warnings,
) -> Option<bool> {
    let value = present(object, key)?;
    let found = value.as_bool();
    if found.is_none() {
        warnings.ignored(&format!("{label} must be true or false"));
    }
    found
}

fn worktree(object: &ConfigObject<'_>, warnings: &mut Warnings) -> ProjectWorktreeDefaults {
    let Some(value) = present(object, "worktree") else {
        return ProjectWorktreeDefaults::default();
    };
    let Some(worktree) = ConfigObject::new(value, "worktree") else {
        warnings.ignored("\"worktree\" must be an object");
        return ProjectWorktreeDefaults::default();
    };
    warnings.unknown_keys(
        &worktree,
        &["startFromRemote", "submodules"],
        " in \"worktree\"",
    );
    ProjectWorktreeDefaults {
        start_from_remote: flag(
            &worktree,
            "startFromRemote",
            "\"worktree.startFromRemote\"",
            warnings,
        ),
        submodules: choice(
            &worktree,
            "submodules",
            "\"worktree.submodules\"",
            Submodules::parse,
            "\"none\", \"top\" or \"recursive\"",
            warnings,
        ),
    }
}

fn actions(object: &ConfigObject<'_>, warnings: &mut Warnings) -> Vec<SharedAction> {
    let Some(value) = present(object, "actions") else {
        return Vec::new();
    };
    let Some(entries) = value.as_array() else {
        warnings.ignored("\"actions\" must be an array");
        return Vec::new();
    };
    let mut actions: Vec<SharedAction> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(action) = action(entry, index + 1, warnings) else {
            continue;
        };
        let name = quoted(&action.name);
        if actions
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&action.name))
        {
            warnings.ignored(&format!(
                "the action {name} has the name of an earlier one (case does not count)"
            ));
        } else if actions.len() >= MAX_ACTIONS_PER_REPOSITORY {
            warnings.ignored(&format!(
                "the action {name} is past the limit of {MAX_ACTIONS_PER_REPOSITORY} actions"
            ));
        } else {
            actions.push(action);
        }
    }
    actions
}

/// One entry of `actions`, the `number`th (from 1). Without a usable name and command there is no
/// action; any other bad value costs only itself.
fn action(entry: &Value, number: usize, warnings: &mut Warnings) -> Option<SharedAction> {
    let Some(object) = ConfigObject::new(entry, "actions[]") else {
        warnings.ignored(&format!("action {number} must be an object"));
        return None;
    };
    let name = match present(&object, "name").map(Value::as_str) {
        Some(Some(name)) => clean_action_name(name).map_err(|err| err.to_string()),
        Some(None) => Err("its \"name\" must be a string".to_owned()),
        None => Err("it has no \"name\"".to_owned()),
    };
    let name = match name {
        Ok(name) => name,
        Err(why) => {
            warnings.ignored(&format!("action {number} cannot be used ({why})"));
            return None;
        }
    };
    let label = format!("the action {}", quoted(name));
    let command = match present(&object, "command").map(Value::as_str) {
        Some(Some(command)) => clean_action_command(command).map_err(|err| err.to_string()),
        Some(None) => Err("its \"command\" must be a string".to_owned()),
        None => Err("it has no \"command\"".to_owned()),
    };
    let command = match command {
        Ok(command) => command,
        Err(why) => {
            warnings.ignored(&format!("{label} cannot be used ({why})"));
            return None;
        }
    };
    warnings.unknown_keys(
        &object,
        &[
            "name",
            "command",
            "runOnSettle",
            "stopOnSettle",
            "previewUrl",
            "openPreview",
        ],
        &format!(" of {label}"),
    );
    let mut switch = |key: &str| {
        flag(&object, key, &format!("\"{key}\" of {label}"), warnings).unwrap_or_default()
    };
    let run_on_settle = switch("runOnSettle");
    let stop_on_settle = switch("stopOnSettle");
    let open_preview = switch("openPreview");
    let preview_url = present(&object, "previewUrl").and_then(|value| {
        let url = value.as_str().and_then(|url| clean_preview_url(url).ok());
        if url.is_none() {
            let found = value
                .as_str()
                .map_or_else(|| "a value that is not a string".to_owned(), quoted);
            warnings.ignored(&format!(
                "\"previewUrl\" of {label} must be an http:// or https:// address, not {found},"
            ));
        }
        url.map(str::to_owned)
    });
    Some(SharedAction {
        name: name.to_owned(),
        command: command.to_owned(),
        run_on_settle,
        stop_on_settle,
        preview_url,
        open_preview,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::custom_worktree::MAX_CONFIG_BYTES;

    const EXAMPLE: &str = r#"{
      "$schema": "https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/project.schema.json",
      "icon": "assets/logo.png",
      "defaultThreadMode": "worktree",
      "worktree": { "startFromRemote": true, "submodules": "top" },
      "actions": [
        { "name": " Dev ", "command": "pnpm dev", "previewUrl": "http://localhost:3000",
          "openPreview": true, "stopOnSettle": true },
        { "name": "Clean", "command": "cargo clean", "runOnSettle": true }
      ]
    }"#;

    fn names(config: &ProjectConfig) -> Vec<&str> {
        config.actions.iter().map(|a| a.name.as_str()).collect()
    }

    /// The config's only warning.
    fn only_warning(config: &ProjectConfig) -> &str {
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        &config.warnings[0]
    }

    #[test]
    fn a_full_file_loads_without_a_warning() {
        assert_eq!(
            parse(EXAMPLE),
            ProjectConfig {
                icon: Some("assets/logo.png".to_owned()),
                default_thread_mode: Some(ThreadMode::Worktree),
                worktree: ProjectWorktreeDefaults {
                    start_from_remote: Some(true),
                    submodules: Some(Submodules::Top),
                },
                actions: vec![
                    SharedAction {
                        name: "Dev".to_owned(),
                        command: "pnpm dev".to_owned(),
                        run_on_settle: false,
                        stop_on_settle: true,
                        preview_url: Some("http://localhost:3000".to_owned()),
                        open_preview: true,
                    },
                    SharedAction {
                        name: "Clean".to_owned(),
                        command: "cargo clean".to_owned(),
                        run_on_settle: true,
                        stop_on_settle: false,
                        preview_url: None,
                        open_preview: false,
                    },
                ],
                warnings: Vec::new(),
            }
        );
        assert_eq!(parse("{}"), ProjectConfig::default());
        assert_eq!(
            parse(r#"{ "icon": null, "worktree": null, "actions": null }"#),
            ProjectConfig::default()
        );
    }

    #[test]
    fn an_unusable_file_is_empty_with_one_warning() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        assert_eq!(read_project_config(&primary), ProjectConfig::default());

        let unusable = |reason: &str| {
            let config = read_project_config(&primary);
            let why = only_warning(&config);
            assert!(why.contains(CONFIG_PATH) && why.contains(reason), "{why}");
            assert_eq!(
                ProjectConfig {
                    warnings: Vec::new(),
                    ..config
                },
                ProjectConfig::default()
            );
        };
        let path = primary.join(CONFIG_PATH);
        std::fs::write(&path, EXAMPLE)?;
        assert_eq!(read_project_config(&primary), parse(EXAMPLE));
        std::fs::write(&path, "nope")?;
        unusable("not valid JSON");
        std::fs::write(&path, "[]")?;
        unusable("must be a JSON object");
        std::fs::write(&path, vec![b' '; usize::try_from(MAX_CONFIG_BYTES)? + 1])?;
        unusable("larger than");

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside.json");
            std::fs::write(&outside, EXAMPLE)?;
            std::fs::remove_file(&path)?;
            std::os::unix::fs::symlink(&outside, &path)?;
            unusable("outside");
        }
        Ok(())
    }

    #[test]
    fn a_bad_value_costs_only_itself() {
        let good = parse(EXAMPLE);
        for (from, to, named) in [
            (r#""assets/logo.png""#, "7", "icon"),
            (
                r#""assets/logo.png""#,
                r#""/etc/logo.png""#,
                "/etc/logo.png",
            ),
            (
                r#""assets/logo.png""#,
                r#""a/../../b.png""#,
                "a/../../b.png",
            ),
            (
                r#""assets/logo.png""#,
                r#""https://x.y/z.png""#,
                "https://x.y",
            ),
            (r#": "worktree""#, r#": "both""#, "defaultThreadMode"),
            (
                r#": true, "submodules""#,
                r#": 1, "submodules""#,
                "startFromRemote",
            ),
            (r#""top""#, r#""all""#, "worktree.submodules"),
            (
                r#""runOnSettle": true"#,
                r#""runOnSettle": "yes""#,
                "\"Clean\"",
            ),
            ("http://localhost:3000", "file:///etc/passwd", "file:///etc"),
            (r#""http://localhost:3000""#, "3000", "previewUrl"),
        ] {
            let text = EXAMPLE.replacen(from, to, 1);
            assert_ne!(text, EXAMPLE, "{from}");
            let mut config = parse(&text);
            let why = only_warning(&config);
            assert!(why.contains(named), "{why}");
            // Put the one value back: everything else must be as in the good file.
            if named.contains("icon") || to.contains("png") {
                assert_eq!(config.icon.take(), None);
                config.icon.clone_from(&good.icon);
            } else if named == "defaultThreadMode" {
                assert_eq!(config.default_thread_mode, None);
                config.default_thread_mode = good.default_thread_mode;
            } else if named == "startFromRemote" {
                assert_eq!(config.worktree.start_from_remote, None);
                config.worktree.start_from_remote = good.worktree.start_from_remote;
            } else if named == "worktree.submodules" {
                assert_eq!(config.worktree.submodules, None);
                config.worktree.submodules = good.worktree.submodules;
            } else if named == "\"Clean\"" {
                assert!(!config.actions[1].run_on_settle);
                config.actions[1].run_on_settle = true;
            } else {
                assert_eq!(config.actions[0].preview_url, None);
                config.actions[0]
                    .preview_url
                    .clone_from(&good.actions[0].preview_url);
            }
            config.warnings.clear();
            assert_eq!(config, good, "{to}");
        }
    }

    #[test]
    fn an_action_without_a_usable_name_or_command_is_skipped() {
        for (bad, named) in [
            ("1", "action 2"),
            (r#"{ "command": "x" }"#, "action 2"),
            (r#"{ "name": " ", "command": "x" }"#, "action 2"),
            (r#"{ "name": 3, "command": "x" }"#, "action 2"),
            (r#"{ "name": "Lint" }"#, "\"Lint\""),
            (r#"{ "name": "Lint", "command": " " }"#, "\"Lint\""),
            (r#"{ "name": "Lint", "command": ["x"] }"#, "\"Lint\""),
        ] {
            let config = parse(&format!(
                r#"{{ "actions": [{{ "name": "A", "command": "a" }}, {bad},
                                  {{ "name": "B", "command": "b" }}] }}"#
            ));
            assert_eq!(names(&config), ["A", "B"], "{bad}");
            let why = only_warning(&config);
            assert!(why.contains(named), "{why}");
        }
        for not_an_array in [r#"{ "actions": {} }"#, r#"{ "actions": "x" }"#] {
            let config = parse(not_an_array);
            assert!(config.actions.is_empty() && only_warning(&config).contains("array"));
        }
    }

    #[test]
    fn a_duplicate_name_is_skipped_whatever_its_case() {
        let config = parse(
            r#"{ "actions": [{ "name": "Dev", "command": "first" },
                             { "name": " dEV ", "command": "second" },
                             { "name": "Test", "command": "t" }] }"#,
        );
        assert_eq!(names(&config), ["Dev", "Test"]);
        assert_eq!(config.actions[0].command, "first");
        assert!(only_warning(&config).contains("\"dEV\""));
    }

    #[test]
    fn the_fifty_first_action_is_skipped() {
        let entries: Vec<Value> = (1..=MAX_ACTIONS_PER_REPOSITORY + 1)
            .map(|n| serde_json::json!({ "name": format!("Run {n}"), "command": "x" }))
            .collect();
        let config = parse(
            &serde_json::json!({ "actions": entries, "defaultThreadMode": "checkout" }).to_string(),
        );
        assert_eq!(config.actions.len(), MAX_ACTIONS_PER_REPOSITORY);
        assert_eq!(config.default_thread_mode, Some(ThreadMode::Checkout));
        assert!(only_warning(&config).contains("\"Run 51\""));
    }

    #[test]
    fn an_unknown_key_is_only_a_warning() {
        let config = parse(
            r#"{ "scripts": 1, "worktree": { "location": "/tmp", "submodules": "none" },
                 "actions": [{ "name": "A", "command": "a", "shortcut": "cmd+alt+a" }] }"#,
        );
        assert_eq!(names(&config), ["A"]);
        assert_eq!(config.worktree.submodules, Some(Submodules::None));
        assert_eq!(config.warnings.len(), 3);
        for (why, key) in config
            .warnings
            .iter()
            .zip(["scripts", "location", "shortcut"])
        {
            assert!(why.contains(&format!("{key:?}")), "{why}");
        }
    }

    #[test]
    fn the_approval_covers_everything_but_the_name() {
        let hash = |entry: &str| {
            let config = parse(&format!(r#"{{ "actions": [{entry}] }}"#));
            assert_eq!(config.warnings, Vec::<String>::new());
            action_hash(&config.actions[0])
        };
        let base = hash(
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000" }"#,
        );
        for same in [
            r#"{ "name": "Serve", "command": "pnpm dev", "previewUrl": "http://localhost:3000" }"#,
            r#"{"previewUrl":"http://localhost:3000","command":"pnpm dev","name":"Dev"}"#,
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000",
                 "runOnSettle": false, "stopOnSettle": false, "openPreview": false }"#,
        ] {
            assert_eq!(base, hash(same), "{same}");
        }
        let mut seen = vec![base];
        for other in [
            r#"{ "name": "Dev", "command": "pnpm  dev", "previewUrl": "http://localhost:3000" }"#,
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3001" }"#,
            r#"{ "name": "Dev", "command": "pnpm dev" }"#,
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000",
                 "runOnSettle": true }"#,
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000",
                 "stopOnSettle": true }"#,
            r#"{ "name": "Dev", "command": "pnpm dev", "previewUrl": "http://localhost:3000",
                 "openPreview": true }"#,
        ] {
            let hash = hash(other);
            assert!(!seen.contains(&hash), "{other}");
            seen.push(hash);
        }
    }
}
