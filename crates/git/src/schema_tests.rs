//! The published schemas in `schemas/` against the parsers of the files they describe: the same
//! keys, the same limits, and a `$schema` key that changes nothing.

use std::collections::BTreeSet;

use anyhow::Context as _;
use ot_domain::{
    ACTION_NAME_MAX, MAX_ACTIONS_PER_REPOSITORY, MAX_TURN_TIMEOUT_MINUTES, Submodules, ThreadMode,
};
use serde_json::{Value, json};

use crate::config_object::{SCHEMA_KEY, record};
use crate::loop_config::{MAX_RUN_COST_USD, MAX_VERIFY_ABOUT_CHARS, list_hash};
use crate::{browser_config, custom_worktree, loop_config, project_config};

const BASE_URL: &str = "https://raw.githubusercontent.com/OpenThrottle/apex/main/schemas/";

const PROJECT: &str = include_str!("../../../schemas/project.schema.json");
const WORKTREE: &str = include_str!("../../../schemas/worktree.schema.json");
const LOOP: &str = include_str!("../../../schemas/ot-loop.schema.json");
const BROWSER: &str = include_str!("../../../schemas/browser.schema.json");

/// A file's schema, a file that uses every key, and its parser: the hashes an approval of that file
/// is keyed on, or what the parser complained about.
struct Case {
    name: &'static str,
    schema: &'static str,
    full: Value,
    hashes: fn(&str) -> anyhow::Result<Vec<String>>,
}

fn cases() -> [Case; 4] {
    let list = json!({ "commands": ["make it"], "timeoutMinutes": 5 });
    [
        Case {
            name: "project",
            schema: PROJECT,
            full: json!({
                "icon": "logo.png",
                "defaultThreadMode": "worktree",
                "worktree": { "startFromRemote": false, "submodules": "recursive" },
                "actions": [{
                    "name": "Dev", "command": "make dev", "runOnSettle": true, "stopOnSettle": true,
                    "previewUrl": "http://localhost:3000", "openPreview": true
                }],
            }),
            hashes: |text| {
                let config = project_config::parse(text);
                anyhow::ensure!(config.warnings.is_empty(), "{:?}", config.warnings);
                Ok(config
                    .actions
                    .iter()
                    .map(project_config::action_hash)
                    .collect())
            },
        },
        Case {
            name: "worktree",
            schema: WORKTREE,
            full: json!({ "create": "make tree", "remove": "drop tree", "setup": list, "teardown": list }),
            hashes: |text| {
                let dir = tempfile::tempdir()?;
                std::fs::create_dir(dir.path().join(".openthrottle"))?;
                std::fs::write(dir.path().join(custom_worktree::CONFIG_PATH), text)?;
                let config = custom_worktree::read_config(dir.path());
                anyhow::ensure!(config.warnings.is_empty(), "{:?}", config.warnings);
                let mut hashes: Vec<String> = [config.create, config.remove]
                    .iter()
                    .flatten()
                    .map(|command| custom_worktree::command_hash(command))
                    .collect();
                for list in [config.setup, config.teardown] {
                    let list = list.map_err(anyhow::Error::msg)?;
                    hashes.extend(list.map(|list| list_hash(&list.commands)));
                }
                Ok(hashes)
            },
        },
        Case {
            name: "ot-loop",
            schema: LOOP,
            full: json!({
                "setup": list,
                "validation":
                    { "commands": ["make it"], "timeoutMinutes": 5, "skipBeforeFinal": true },
                "finalValidation": list,
                "verify": { "commands": ["make shots"], "about": "Takes shots." },
                "turnTimeoutMinutes": 60,
                "maxRunCostUsd": 5,
            }),
            hashes: |text| {
                let file = loop_config::parse(text).map_err(anyhow::Error::msg)?;
                let lists = [file.setup, file.validation, file.final_validation];
                Ok(lists
                    .iter()
                    .flatten()
                    .map(|list| list_hash(&list.commands))
                    .chain(file.verify.map(|verify| verify.hash()))
                    .collect())
            },
        },
        Case {
            name: "browser",
            schema: BROWSER,
            full: json!({ "sites": ["claude.ai"] }),
            hashes: |text| {
                let sites = browser_config::parse(text).map_err(anyhow::Error::msg)?;
                Ok(vec![list_hash(&sites)])
            },
        },
    ]
}

/// The path of every key `schema` describes, as [`record`] writes them; each must be described.
fn schema_keys(schema: &Value, path: &str, keys: &mut BTreeSet<String>) {
    if let Some(items) = schema.get("items") {
        schema_keys(items, &format!("{path}[]"), keys);
    }
    for (key, value) in schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        let described = value.get("description").and_then(Value::as_str);
        assert!(
            described.is_some_and(|text| !text.is_empty()),
            "{path} has no description"
        );
        schema_keys(value, &path, keys);
        keys.insert(path);
    }
}

#[test]
fn a_schema_has_exactly_the_keys_its_parser_reads() -> anyhow::Result<()> {
    for case in cases() {
        let name = case.name;
        let schema: Value = serde_json::from_str(case.schema).context(name)?;
        let mut described = BTreeSet::new();
        schema_keys(&schema, "", &mut described);
        assert!(described.remove(SCHEMA_KEY), "{name}: no {SCHEMA_KEY}");

        record::take();
        (case.hashes)(&case.full.to_string()).context(name)?;
        // `full` uses every key: a parser that does not know one of them complains above.
        assert_eq!(record::take(), described, "{name}");
    }
    Ok(())
}

#[test]
fn a_schema_key_is_accepted_and_changes_no_approval() -> anyhow::Result<()> {
    for case in cases() {
        let name = case.name;
        let url = format!("{BASE_URL}{name}.schema.json");
        let schema: Value = serde_json::from_str(case.schema)?;
        assert_eq!(schema["$id"], json!(url));

        let before = (case.hashes)(&case.full.to_string()).context(name)?;
        assert!(!before.is_empty(), "{name}");
        let mut with = case.full;
        with[SCHEMA_KEY] = json!(url);
        assert_eq!((case.hashes)(&with.to_string()).context(name)?, before);
    }
    Ok(())
}

/// The files apex commits: each names its schema and loads without a complaint.
#[test]
fn this_repositorys_own_files_name_their_schemas() -> anyhow::Result<()> {
    for (name, text) in [
        (
            "project",
            include_str!("../../../.openthrottle/project.json"),
        ),
        (
            "worktree",
            include_str!("../../../.openthrottle/worktree.json"),
        ),
        (
            "ot-loop",
            include_str!("../../../.openthrottle/ot-loop.json"),
        ),
        (
            "browser",
            include_str!("../../../.openthrottle/browser.json"),
        ),
    ] {
        let file: Value = serde_json::from_str(text).context(name)?;
        assert_eq!(
            file[SCHEMA_KEY],
            json!(format!("{BASE_URL}{name}.schema.json"))
        );
        let case = cases().into_iter().find(|case| case.name == name);
        (case.context(name)?.hashes)(text).context(name)?;
    }
    Ok(())
}

#[test]
fn the_schemas_state_the_parsers_limits_and_choices() -> anyhow::Result<()> {
    let project: Value = serde_json::from_str(PROJECT)?;
    let keys = &project["properties"];
    assert_eq!(
        keys["defaultThreadMode"]["enum"],
        json!(ThreadMode::ALL.map(ThreadMode::as_str))
    );
    let submodules = [Submodules::None, Submodules::Top, Submodules::Recursive];
    assert_eq!(
        keys["worktree"]["properties"]["submodules"]["enum"],
        json!(submodules.map(Submodules::as_str))
    );
    let actions = &keys["actions"];
    assert_eq!(actions["maxItems"], json!(MAX_ACTIONS_PER_REPOSITORY));
    let name = &actions["items"]["properties"]["name"];
    assert_eq!(name["maxLength"], json!(ACTION_NAME_MAX));

    let file: Value = serde_json::from_str(LOOP)?;
    let keys = &file["properties"];
    let turn = &keys["turnTimeoutMinutes"]["maximum"];
    assert_eq!(*turn, json!(MAX_TURN_TIMEOUT_MINUTES));
    let cost = keys["maxRunCostUsd"]["maximum"].as_f64();
    assert_eq!(cost, Some(MAX_RUN_COST_USD));
    let about = &keys["verify"]["properties"]["about"]["maxLength"];
    assert_eq!(*about, json!(MAX_VERIFY_ABOUT_CHARS));
    Ok(())
}
