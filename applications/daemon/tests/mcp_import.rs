//! Importing a repository's own MCP servers (OT plan 01a23052) through a real `otd` on the memory
//! secret store: scan, import with suffixes and renames, repository-only enablement, secrets kept
//! out of the database and replies, `${VAR}` pass-through and the changed-file flag.
//!
//! Every token here is a placeholder, never a real credential.

mod common;

use std::path::Path;
use std::time::Duration;

use common::{Daemon, Timing, is_code};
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
