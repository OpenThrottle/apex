//! `ot settings get|set|clear|list`: read and change the daemon's scoped settings from a shell
//! (OT plan 01a239ed), so a headless install can be scripted without a hand-written RPC client.
//!
//! Thin clients over `settings.get`, `.set`, `.clear` and `.resolve`. No `--project` or
//! `--repository` means the global scope. The daemon validates every value and its refusals are printed as they come.

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{ResolvedSetting, SettingKey, SettingSource, SettingsScope};
use ot_client::{OtApiClient, SettingEntry};
use serde_json::Value;

use crate::daemon::{Where, call_timeout, connect};
use crate::mcp::repository_id;
use crate::repo::rpc_error;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// A key's value at a scope: its own override, or the built-in default when it has none.
    Get(GetArgs),
    /// Override a key at a scope. `<VALUE>` is read as JSON when it parses (`false`, `null`,
    /// `{"git.acme.dev":"gitlab"}`), otherwise as a plain string (`~/code`).
    Set(SetArgs),
    /// Remove a scope's override so the key inherits again.
    Clear(ClearArgs),
    /// Every key's effective value and where it came from (repository, project, global or default).
    List(ListArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Scope {
    #[command(flatten)]
    at: Where,
    /// A project (its id or name): the values of its repositories that have none of their own. A
    /// repository in several projects follows the first by name.
    #[arg(long, value_name = "NAME|ID", conflicts_with = "repository")]
    project: Option<String>,
    /// A repository (its id or a path inside one). Default: the global scope.
    #[arg(long, value_name = "PATH|ID")]
    repository: Option<String>,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct GetArgs {
    #[command(flatten)]
    scope: Scope,
    /// The setting, spelled as the daemon stores it (`repositories.location`).
    #[arg(value_parser = parse_key)]
    key: SettingKey,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct SetArgs {
    #[command(flatten)]
    scope: Scope,
    /// The setting, spelled as the daemon stores it (`repositories.location`).
    #[arg(value_parser = parse_key)]
    key: SettingKey,
    /// The value: JSON when it parses, otherwise a string.
    #[arg(allow_hyphen_values = true)]
    value: String,
    /// Delete the log files or recordings a shorter `logs.retentionDays` or
    /// `captures.retentionDays` no longer keeps; without it such a change only says how much it would
    /// delete.
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ClearArgs {
    #[command(flatten)]
    scope: Scope,
    /// The setting, spelled as the daemon stores it (`repositories.location`).
    #[arg(value_parser = parse_key)]
    key: SettingKey,
    /// As for `set`: accept what the default no longer keeps being deleted.
    #[arg(long)]
    yes: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    scope: Scope,
}

/// A key by its stored name; an unknown one lists the valid names.
fn parse_key(text: &str) -> Result<SettingKey, String> {
    SettingKey::parse(text.trim()).map_err(|_| {
        let names: Vec<&str> = SettingKey::ALL.iter().map(|key| key.as_str()).collect();
        format!("unknown setting {text:?}; valid keys: {}", names.join(", "))
    })
}

/// JSON when the text parses as JSON, otherwise the text as a string.
fn parse_value(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// A value for people: strings bare, everything else as compact JSON.
fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

const fn source_name(source: SettingSource) -> &'static str {
    match source {
        SettingSource::Default => "default",
        SettingSource::ProjectFile => "project file",
        SettingSource::Global => "global",
        SettingSource::Project => "project",
        SettingSource::Repository => "repository",
    }
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(call_timeout(), dispatch(action))
            .await
            .context("timed out asking the daemon")?
    })
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::Get(args) => {
            let (client, scope) = open(&args.scope).await?;
            let entry = client
                .settings_get(scope, args.key)
                .await
                .map_err(rpc_error)?;
            print_entry(&args.scope, &entry)
        }
        Action::Set(args) => {
            let (client, scope) = open(&args.scope).await?;
            let value = parse_value(&args.value);
            if !args.yes {
                refuse_deleting(&client, args.key, &value).await?;
            }
            let entry = client
                .settings_set(scope, args.key, value)
                .await
                .map_err(rpc_error)?;
            print_entry(&args.scope, &entry)
        }
        Action::Clear(args) => {
            let (client, scope) = open(&args.scope).await?;
            if !args.yes {
                refuse_deleting(&client, args.key, &args.key.default_value()).await?;
            }
            let entry = client
                .settings_clear(scope, args.key)
                .await
                .map_err(rpc_error)?;
            print_entry(&args.scope, &entry)
        }
        Action::List(args) => list(&args.scope).await,
    }
}

/// Fail, with the amount, when `value` would delete files now: only the retention settings do.
async fn refuse_deleting(
    client: &ot_client::Client,
    key: SettingKey,
    value: &Value,
) -> anyhow::Result<()> {
    if !matches!(
        key,
        SettingKey::LogsRetentionDays | SettingKey::CapturesRetentionDays
    ) {
        return Ok(());
    }
    let preview = client
        .storage_retention_preview(key, value.clone())
        .await
        .map_err(rpc_error)?;
    anyhow::ensure!(
        preview.files == 0,
        "{} = {} deletes {} now ({}); nothing was changed. Run it again with --yes to go ahead",
        key.as_str(),
        display(value),
        if preview.files == 1 {
            "1 file".to_owned()
        } else {
            format!("{} files", preview.files)
        },
        crate::doctor::bytes(preview.bytes)
    );
    Ok(())
}

async fn open(scope: &Scope) -> anyhow::Result<(ot_client::Client, SettingsScope)> {
    let client = connect(&scope.at.socket()?).await?;
    let resolved = match (&scope.repository, &scope.project) {
        (Some(repo), _) => SettingsScope::Repository(repository_id(&client, repo).await?),
        (None, Some(project)) => {
            SettingsScope::Project(crate::project::resolve(&client, project).await?)
        }
        (None, None) => SettingsScope::Global,
    };
    Ok((client, resolved))
}

fn print_entry(scope: &Scope, entry: &SettingEntry) -> anyhow::Result<()> {
    if scope.json {
        println!("{}", serde_json::to_string_pretty(entry)?);
        return Ok(());
    }
    let whose = match entry.scope {
        SettingsScope::Global => "globally".to_owned(),
        SettingsScope::Project(id) => format!("for project {id}"),
        SettingsScope::Repository(id) => format!("for repository {id}"),
    };
    let origin = if entry.is_set {
        format!("set {whose}")
    } else {
        format!("not set {whose}: the default")
    };
    println!(
        "{} = {}  ({origin})",
        entry.key.as_str(),
        display(&entry.value)
    );
    Ok(())
}

async fn list(scope: &Scope) -> anyhow::Result<()> {
    let (client, at) = open(scope).await?;
    let (repository, project) = match at {
        SettingsScope::Global => (None, None),
        SettingsScope::Project(id) => (None, Some(id)),
        SettingsScope::Repository(id) => (Some(id), None),
    };
    let mut resolved: Vec<ResolvedSetting> = Vec::with_capacity(SettingKey::ALL.len());
    for key in SettingKey::ALL {
        resolved.push(
            client
                .settings_resolve(key, repository, project)
                .await
                .map_err(rpc_error)?,
        );
    }
    if scope.json {
        println!("{}", serde_json::to_string_pretty(&resolved)?);
        return Ok(());
    }
    let width = SettingKey::ALL
        .iter()
        .map(|key| key.as_str().len())
        .max()
        .unwrap_or(0);
    for setting in &resolved {
        println!(
            "{:<width$}  {:<10}  {}",
            setting.key.as_str(),
            source_name(setting.source),
            display(&setting.value),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_spelled_as_the_daemon_stores_them() {
        assert_eq!(
            parse_key("repositories.location"),
            Ok(SettingKey::RepositoriesLocation)
        );
        assert_eq!(
            parse_key("forge.azureDevOps.enabled"),
            Ok(SettingKey::ForgeAzureDevOpsEnabled)
        );
        assert_eq!(parse_key("terminal.shell"), Ok(SettingKey::TerminalShell));
        assert_eq!(
            parse_key("terminal.shellArgs"),
            Ok(SettingKey::TerminalShellArgs)
        );
        for key in SettingKey::ALL {
            assert_eq!(parse_key(key.as_str()), Ok(key));
        }
    }

    #[test]
    fn an_unknown_key_lists_the_valid_ones() {
        let err = parse_key("source-control.draft").unwrap_err();
        assert!(
            err.contains("unknown setting \"source-control.draft\""),
            "{err}"
        );
        assert!(err.contains("sourceControl.draft"), "{err}");
        assert!(err.contains("repositories.location"), "{err}");
    }

    #[test]
    fn values_parse_as_json_first_then_as_a_string() {
        assert_eq!(parse_value("false"), json!(false));
        assert_eq!(parse_value("null"), json!(null));
        assert_eq!(
            parse_value(r#"{"git.acme.dev":"gitlab"}"#),
            json!({"git.acme.dev": "gitlab"})
        );
        assert_eq!(parse_value(r#""quoted""#), json!("quoted"));
        assert_eq!(parse_value("~/code"), json!("~/code"));
        assert_eq!(
            parse_value(ot_platform::abs!("/Users/me/code")),
            json!(ot_platform::abs!("/Users/me/code"))
        );
        assert_eq!(parse_value("main"), json!("main"));
        assert_eq!(parse_value("/bin/sh"), json!("/bin/sh"));
        assert_eq!(parse_value(r#"["-l","-i"]"#), json!(["-l", "-i"]));
    }

    #[test]
    fn strings_display_bare_and_the_rest_as_json() {
        assert_eq!(display(&json!("~/code")), "~/code");
        assert_eq!(display(&json!(true)), "true");
        assert_eq!(display(&json!(null)), "null");
    }
}
