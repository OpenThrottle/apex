//! Importing a repository's own MCP servers (OT plan 01a23052) through a real `otd` on the memory
//! secret store: scan, import with suffixes and renames, repository-only enablement, secrets kept
//! out of the database and replies, `${VAR}` pass-through and the changed-file flag.
//!
//! Every token here is a placeholder, never a real credential.

use std::path::Path;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    BUILTIN_MCP_NAME, CheckoutKind, McpImportSource, McpImportValueKind, McpName, McpSkipReason,
    McpTransport, McpValue, NewCheckout, NewRepository, Repository, mask_secret,
};
use ot_client::{
    Change, Client, EntityChanged, McpImportPick, NewMcpInstance, OtApiClient, Subscription, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// Token-shaped, so it is detected as a secret; not a real credential.
const PLACEHOLDER_TOKEN: &str = "ghp_PLACEHOLDERplaceholderPLACEHOLDER00";

fn mcp_json() -> String {
    format!(
        r#"{{
  "mcpServers": {{
    "tools": {{
      "command": "sh",
      "args": ["-c", "exit 0"],
      "env": {{ "GITHUB_TOKEN": "{PLACEHOLDER_TOKEN}", "MODE": "readonly" }}
    }},
    "remote": {{
      "type": "http",
      "url": "https://mcp.example.com/mcp",
      "headers": {{ "Authorization": "Bearer ${{OT_IMPORT_TEST_TOKEN}}" }}
    }},
    "linear": {{ "type": "http", "url": "https://mcp.example.com/linear" }}
  }}
}}"#
    )
}

async fn repository_at(client: &Client, name: &str, path: &Path) -> anyhow::Result<Repository> {
    let repo = client
        .repository_register(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?;
    client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: path.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(repo)
}

fn pick(key: &str, name: Option<&str>) -> anyhow::Result<McpImportPick> {
    Ok(McpImportPick {
        source: McpImportSource::ClaudeCode,
        key: key.to_owned(),
        name: name.map(str::parse::<McpName>).transpose()?,
    })
}

async fn next_change(events: &mut Subscription<EntityChanged>) -> anyhow::Result<Change> {
    Ok(tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??
        .change)
}

/// Every byte of the database and its WAL, to search for a value that must not be there.
fn database_bytes(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for name in ["otd.db", "otd.db-wal"] {
        if let Ok(read) = std::fs::read(dir.join(name)) {
            bytes.extend(read);
        }
    }
    Ok(bytes)
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[tokio::test]
async fn a_scan_lists_candidates_with_secrets_masked() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    std::fs::write(checkout.path().join(".mcp.json"), mcp_json())?;
    std::fs::create_dir(checkout.path().join(".vscode"))?;
    std::fs::write(checkout.path().join(".vscode/mcp.json"), "{ not json")?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;
    client
        .mcp_add(NewMcpInstance {
            name: Some("linear".parse()?),
            preset_key: Some("linear".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;

    let scan = client.mcp_import_scan(repo.id).await?;
    let raw = serde_json::to_string(&scan)?;
    assert!(!raw.contains(PLACEHOLDER_TOKEN), "{raw}");
    assert!(raw.contains(&mask_secret(PLACEHOLDER_TOKEN)));

    let found: Vec<(McpImportSource, bool)> =
        scan.files.iter().map(|f| (f.source, f.found)).collect();
    assert_eq!(
        found,
        [
            (McpImportSource::ClaudeCode, true),
            (McpImportSource::Cursor, false),
            (McpImportSource::VsCode, true),
        ]
    );
    assert!(scan.files[2].error.is_some(), "a malformed file says why");
    assert!(!scan.any_changed(), "nothing was imported yet");

    let mut keys: Vec<&str> = scan
        .candidates
        .iter()
        .map(|c| c.candidate.key.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["linear", "remote", "tools"]);
    let linear = scan
        .candidates
        .iter()
        .find(|c| c.candidate.key == "linear")
        .ok_or_else(|| anyhow::anyhow!("linear"))?;
    assert_eq!(
        linear.existing.as_ref().map(McpName::as_str),
        Some("linear")
    );
    assert!(linear.name_taken);
    let tools = scan
        .candidates
        .iter()
        .find(|c| c.candidate.key == "tools")
        .ok_or_else(|| anyhow::anyhow!("tools"))?;
    assert_eq!(tools.existing, None);
    assert_eq!(tools.candidate.secret_count(), 1);
    assert!(
        tools
            .candidate
            .fields
            .iter()
            .any(|f| f.kind == McpImportValueKind::Secret)
    );

    // A repository with no primary checkout cannot be scanned.
    let bare = client
        .repository_register(NewRepository {
            name: "bare".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let refused = client.mcp_import_scan(bare.id).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn an_import_is_scoped_to_its_repository_and_keeps_secrets_out() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    std::fs::write(checkout.path().join(".mcp.json"), mcp_json())?;
    let otd = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[("OT_IMPORT_TEST_TOKEN", Path::new("placeholder-env-value"))],
    )
    .await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;
    let web = repository_at(&client, "web", other.path()).await?;
    client
        .mcp_add(NewMcpInstance {
            name: Some("linear".parse()?),
            preset_key: Some("linear".to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;
    let mut events = client.entity_subscribe_changes(None).await?;

    let imported = client
        .mcp_import(
            repo.id,
            vec![
                pick("tools", None)?,
                pick("remote", Some("remote-api"))?,
                pick("linear", None)?,
            ],
        )
        .await?;
    assert_eq!(next_change(&mut events).await?, Change::McpServersChanged);
    let names: Vec<&str> = imported.iter().map(|i| i.instance.name.as_str()).collect();
    assert_eq!(
        names,
        ["tools", "remote-api", "linear-2"],
        "a clash gets a suffix"
    );
    let remote = &imported[1];
    assert_eq!(remote.env_refs, ["OT_IMPORT_TEST_TOKEN"]);
    let McpTransport::Stdio { env, .. } = &imported[0].instance.transport else {
        anyhow::bail!("tools is a stdio server");
    };
    assert_eq!(
        env.get("GITHUB_TOKEN"),
        Some(&McpValue::Secret {
            prefix: None,
            hint: Some(mask_secret(PLACEHOLDER_TOKEN)),
        })
    );
    assert!(!serde_json::to_string(&imported)?.contains(PLACEHOLDER_TOKEN));

    // On for this repository only.
    let list = client.mcp_list().await?;
    for state in list
        .iter()
        .filter(|s| !s.instance.builtin && s.instance.name.as_str() != "linear")
    {
        assert!(!state.enabled_globally, "{}", state.instance.name);
        assert_eq!(state.repository_overrides.len(), 1);
        assert_eq!(state.repository_overrides[0].repository_id, repo.id);
    }
    let resolved = client.mcp_resolve(None, Some(repo.id)).await?;
    let mut included: Vec<String> = resolved
        .resolution
        .included
        .iter()
        .map(|spec| spec.name.to_string())
        .collect();
    included.sort();
    assert_eq!(
        included,
        ["linear-2", BUILTIN_MCP_NAME, "remote-api", "tools"],
        "{:?}",
        resolved.resolution.skipped
    );
    let elsewhere = client.mcp_resolve(None, Some(web.id)).await?;
    let names: Vec<String> = elsewhere
        .resolution
        .included
        .iter()
        .map(|spec| spec.name.to_string())
        .collect();
    assert_eq!(names, [BUILTIN_MCP_NAME]);

    // The value went to the secret store, not the database or its WAL.
    let bytes = database_bytes(dir.path())?;
    assert!(!bytes.is_empty());
    assert!(!contains(&bytes, PLACEHOLDER_TOKEN));
    assert!(!contains(&bytes, "placeholder-env-value"));

    // A taken rename is refused; a picked name that is not a slug never reaches the daemon.
    let refused = client
        .mcp_import(repo.id, vec![pick("tools", Some("remote-api"))?])
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(pick("tools", Some("Not A Slug")).is_err());
    let missing = client.mcp_import(repo.id, vec![pick("nope", None)?]).await;
    assert!(is_code(&missing, codes::INVALID), "{missing:?}");
    Ok(())
}

#[tokio::test]
async fn an_unset_env_reference_skips_the_server() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    std::fs::write(checkout.path().join(".mcp.json"), mcp_json())?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;
    client
        .mcp_import(repo.id, vec![pick("remote", None)?])
        .await?;
    let resolved = client.mcp_resolve(None, Some(repo.id)).await?;
    let skipped: Vec<(String, McpSkipReason)> = resolved
        .resolution
        .skipped
        .into_iter()
        .map(|s| (s.name.to_string(), s.reason))
        .collect();
    assert_eq!(
        skipped,
        [(
            "remote".to_owned(),
            McpSkipReason::MissingEnv {
                var: "OT_IMPORT_TEST_TOKEN".to_owned()
            }
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_changed_file_is_flagged_on_the_next_scan() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    let file = checkout.path().join(".mcp.json");
    std::fs::write(&file, mcp_json())?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;
    client
        .mcp_import(repo.id, vec![pick("linear", None)?])
        .await?;
    let scan = client.mcp_import_scan(repo.id).await?;
    assert!(!scan.any_changed());
    assert!(scan.files[0].last_imported_at.is_some());
    let linear = scan
        .candidates
        .iter()
        .find(|c| c.candidate.key == "linear")
        .ok_or_else(|| anyhow::anyhow!("linear"))?;
    assert_eq!(
        linear.existing.as_ref().map(McpName::as_str),
        Some("linear")
    );

    std::fs::write(&file, mcp_json().replace("readonly", "readwrite"))?;
    let scan = client.mcp_import_scan(repo.id).await?;
    assert!(scan.files[0].changed_since_import);
    assert!(!scan.files[1].changed_since_import, "never imported");
    Ok(())
}

fn pick_in(source: McpImportSource, key: &str) -> McpImportPick {
    McpImportPick {
        source,
        key: key.to_owned(),
        name: None,
    }
}

#[tokio::test]
async fn the_same_server_in_three_files_is_one_candidate_and_one_instance() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    let same = r#"{ "command": "npx", "args": ["-y", "datadog-mcp"], "env": { "SITE": "eu" } }"#;
    std::fs::write(
        checkout.path().join(".mcp.json"),
        format!(r#"{{ "mcpServers": {{ "datadog": {same}, "plain": {{ "command": "a" }} }} }}"#),
    )?;
    std::fs::create_dir(checkout.path().join(".cursor"))?;
    std::fs::write(
        checkout.path().join(".cursor/mcp.json"),
        format!(
            r#"{{ "mcpServers": {{ "dd": {same},
                 "plain": {{ "command": "a", "env": {{ "X": "1" }} }} }} }}"#
        ),
    )?;
    std::fs::create_dir(checkout.path().join(".vscode"))?;
    std::fs::write(
        checkout.path().join(".vscode/mcp.json"),
        format!(r#"{{ "servers": {{ "datadog-vs": {same} }} }}"#),
    )?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;

    let scan = client.mcp_import_scan(repo.id).await?;
    let datadog: Vec<_> = scan
        .candidates
        .iter()
        .filter(|c| c.candidate.key.starts_with("dd") || c.candidate.key.starts_with("datadog"))
        .collect();
    assert_eq!(datadog.len(), 1, "{scan:?}");
    assert_eq!(datadog[0].candidate.key, "datadog");
    assert_eq!(
        datadog[0].sources,
        [
            McpImportSource::ClaudeCode,
            McpImportSource::Cursor,
            McpImportSource::VsCode
        ]
    );
    // Same command, different env: two candidates, each from its own file.
    let plain: Vec<_> = scan
        .candidates
        .iter()
        .filter(|c| c.candidate.key == "plain")
        .collect();
    assert_eq!(plain.len(), 2, "{scan:?}");
    assert_eq!(plain[0].sources, [McpImportSource::ClaudeCode]);
    assert_eq!(plain[1].sources, [McpImportSource::Cursor]);

    // Picking two members of the group makes one instance, with no -2.
    let imported = client
        .mcp_import(
            repo.id,
            vec![
                pick_in(McpImportSource::Cursor, "dd"),
                pick_in(McpImportSource::VsCode, "datadog-vs"),
            ],
        )
        .await?;
    assert_eq!(imported.len(), 1);
    assert_eq!(imported[0].instance.name.as_str(), "datadog");
    let rescan = client.mcp_import_scan(repo.id).await?;
    assert!(
        rescan
            .files
            .iter()
            .all(|file| file.last_imported_at.is_some()
                || !file.found
                || file.source == McpImportSource::ClaudeCode),
        "{rescan:?}"
    );
    let vscode = rescan
        .files
        .iter()
        .find(|f| f.source == McpImportSource::VsCode);
    assert!(vscode.is_some_and(|f| f.last_imported_at.is_some() && !f.changed_since_import));
    Ok(())
}

fn datadog(
    name: &str,
    site: &str,
    repo: Option<ot_client::domain::RepositoryId>,
) -> NewMcpInstance {
    NewMcpInstance {
        name: name.parse().ok(),
        transport: Some(McpTransport::Stdio {
            command: "npx".to_owned(),
            args: vec!["-y".to_owned(), "datadog-mcp".to_owned()],
            env: [("SITE".to_owned(), McpValue::plain(site))].into(),
        }),
        enable_for_repository: repo,
        ..NewMcpInstance::default()
    }
}

#[tokio::test]
async fn merging_saved_copies_keeps_one_and_carries_the_repository_override() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let checkout = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository_at(&client, "api", checkout.path()).await?;

    // What earlier imports left: three identical copies, only datadog-2 on for the repository,
    // and a fourth that differs in its env.
    client.mcp_add(datadog("datadog", "eu", None)).await?;
    client
        .mcp_add(datadog("datadog-2", "eu", Some(repo.id)))
        .await?;
    client.mcp_add(datadog("datadog-3", "eu", None)).await?;
    client.mcp_add(datadog("datadog-us", "us", None)).await?;

    let found = client.mcp_find_duplicates().await?;
    assert_eq!(found.sets.len(), 1, "{found:?}");
    assert_eq!(found.sets[0].kept.name.as_str(), "datadog");
    assert_eq!(found.removable(), 2);
    assert_eq!(found.differing.len(), 1, "{found:?}");
    assert_eq!(found.differing[0].differs_in, ["env or headers"]);
    assert_eq!(client.mcp_list().await?.len(), 5, "finding removes nothing");

    let merged = client.mcp_merge_duplicates().await?;
    assert_eq!(merged.removable(), 2);
    let names: Vec<String> = client
        .mcp_list()
        .await?
        .into_iter()
        .map(|state| state.instance.name.as_str().to_owned())
        .collect();
    assert!(!names.contains(&"datadog-2".to_owned()), "{names:?}");
    assert!(!names.contains(&"datadog-3".to_owned()), "{names:?}");
    assert!(names.contains(&"datadog-us".to_owned()), "{names:?}");
    let kept = client
        .mcp_list()
        .await?
        .into_iter()
        .find(|state| state.instance.name.as_str() == "datadog")
        .ok_or_else(|| anyhow::anyhow!("datadog was merged away"))?;
    assert_eq!(
        kept.repository_overrides
            .iter()
            .map(|o| (o.repository_id, o.enabled))
            .collect::<Vec<_>>(),
        [(repo.id, true)]
    );
    // Nothing is left to merge.
    assert!(client.mcp_find_duplicates().await?.sets.is_empty());
    Ok(())
}
