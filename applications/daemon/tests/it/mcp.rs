//! MCP servers (OT plan c95247a4) through a real `otd` (its secrets in memory, never the
//! Keychain): the catalog, instance CRUD, write-only secrets, enablement, resolution with skips,
//! run records and change events.

use crate::common;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code, plan_with_tasks};
use ot_client::domain::{
    BUILTIN_MCP_NAME, CheckoutKind, McpField, McpName, McpScope, McpSkipReason, McpTransport,
    McpValue, NewCheckout, NewRepository, Repository, RunId,
};
use ot_client::{
    Change, Client, EntityChanged, McpInstancePatch, McpInstanceRef, NewMcpInstance, OtApiClient,
    Subscription, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn named(name: &str) -> anyhow::Result<McpInstanceRef> {
    Ok(McpInstanceRef::Name(name.parse()?))
}

fn auth() -> McpField {
    McpField::Header("Authorization".to_owned())
}

async fn from_preset(client: &Client, preset: &str, name: Option<&str>) -> anyhow::Result<()> {
    client
        .mcp_add(NewMcpInstance {
            name: name.map(str::parse::<McpName>).transpose()?,
            preset_key: Some(preset.to_owned()),
            ..NewMcpInstance::default()
        })
        .await?;
    Ok(())
}

async fn repository_at(client: &Client, name: &str, path: &str) -> anyhow::Result<Repository> {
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
            path: path.to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(repo)
}

fn names(resolved: &ot_client::McpResolved) -> Vec<String> {
    resolved
        .resolution
        .included
        .iter()
        .map(|spec| spec.name.to_string())
        .collect()
}

async fn next_change(events: &mut Subscription<EntityChanged>) -> anyhow::Result<Change> {
    Ok(tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??
        .change)
}

#[tokio::test]
async fn the_catalog_lists_every_preset_sorted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let keys: Vec<String> = client
        .mcp_catalog()
        .await?
        .into_iter()
        .map(|entry| entry.preset.key)
        .collect();
    assert_eq!(
        keys,
        [
            "atlassian",
            "figma-desktop",
            "github",
            "google-drive",
            "linear",
            "notion",
            "postgres",
            "sentry",
            "slack",
            "stripe"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn instances_are_added_edited_and_removed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let mut events = client.entity_subscribe_changes(None).await?;

    let list = client.mcp_list().await?;
    assert_eq!(list.len(), 1);
    assert!(list[0].instance.builtin && list[0].enabled_globally);

    // Two instances of one preset, and a custom stdio one.
    from_preset(&client, "github", None).await?;
    assert_eq!(next_change(&mut events).await?, Change::McpServersChanged);
    from_preset(&client, "github", Some("github-work")).await?;
    let custom = client
        .mcp_add(NewMcpInstance {
            name: Some("local-tool".parse()?),
            transport: Some(McpTransport::Stdio {
                command: "/usr/local/bin/my-mcp".to_owned(),
                args: vec!["--verbose".to_owned()],
                env: BTreeMap::from([
                    ("MODE".to_owned(), McpValue::plain("dev")),
                    (
                        "API_KEY".to_owned(),
                        // A hint from a client is ignored: only the daemon sets one.
                        McpValue::Secret {
                            prefix: None,
                            hint: Some("forged".to_owned()),
                        },
                    ),
                ]),
            }),
            enable_globally: true,
            ..NewMcpInstance::default()
        })
        .await?;
    assert!(custom.enabled_globally);
    assert_eq!(custom.instance.preset_key, None);
    let McpTransport::Stdio { env, .. } = &custom.instance.transport else {
        anyhow::bail!("stdio");
    };
    assert_eq!(env.get("API_KEY"), Some(&McpValue::secret(None)));

    // Taken names, bad names, bad URLs and unknown presets are refused.
    let taken = client
        .mcp_add(NewMcpInstance {
            preset_key: Some("github".to_owned()),
            ..NewMcpInstance::default()
        })
        .await;
    assert!(is_code(&taken, codes::INVALID), "{taken:?}");
    let unknown = client
        .mcp_add(NewMcpInstance {
            preset_key: Some("figma".to_owned()),
            ..NewMcpInstance::default()
        })
        .await;
    assert!(is_code(&unknown, codes::INVALID));
    let bad_url = client
        .mcp_add(NewMcpInstance {
            name: Some("x".parse()?),
            transport: Some(McpTransport::Http {
                url: "mcp.example.com".to_owned(),
                headers: BTreeMap::new(),
            }),
            ..NewMcpInstance::default()
        })
        .await;
    assert!(is_code(&bad_url, codes::INVALID));
    let bad_name = serde_json::from_str::<NewMcpInstance>(r#"{"name":"Not A Slug"}"#);
    assert!(bad_name.is_err());

    // Rename, narrow the tools; the builtin takes only tools.
    let renamed = client
        .mcp_update(
            named("github-work")?,
            McpInstancePatch {
                name: Some("gh-work".parse()?),
                allowed_tools: Some(vec!["get_issue".to_owned()]),
                ..McpInstancePatch::default()
            },
        )
        .await?;
    assert_eq!(renamed.instance.name.as_str(), "gh-work");
    assert_eq!(renamed.instance.allowed_tools, ["get_issue"]);
    let builtin_rename = client
        .mcp_update(
            named(BUILTIN_MCP_NAME)?,
            McpInstancePatch {
                name: Some("ot".parse()?),
                ..McpInstancePatch::default()
            },
        )
        .await;
    assert!(is_code(&builtin_rename, codes::INVALID));

    // Remove by id; the builtin cannot be removed.
    client
        .mcp_remove(McpInstanceRef::Id(renamed.instance.id))
        .await?;
    assert!(is_code(
        &client.mcp_remove(named(BUILTIN_MCP_NAME)?).await,
        codes::INVALID
    ));
    assert!(is_code(
        &client.mcp_remove(named("gh-work")?).await,
        codes::NOT_FOUND
    ));
    let left: Vec<String> = client
        .mcp_list()
        .await?
        .into_iter()
        .map(|state| state.instance.name.to_string())
        .collect();
    assert_eq!(left, [BUILTIN_MCP_NAME, "github", "local-tool"]);
    Ok(())
}

#[tokio::test]
async fn secrets_are_write_only_and_resolution_skips_what_cannot_run() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let api = repository_at(&client, "api", ot_platform::abs!("/work/api")).await?;
    let web = repository_at(&client, "web", ot_platform::abs!("/work/web")).await?;

    // GitHub on globally, Linear only for api, GitHub off for web.
    from_preset(&client, "github", None).await?;
    from_preset(&client, "linear", None).await?;
    client
        .mcp_set_enabled(named("github")?, McpScope::Global, Some(true))
        .await?;
    client
        .mcp_set_enabled(named("linear")?, McpScope::Repository(api.id), Some(true))
        .await?;
    let off = client
        .mcp_set_enabled(named("github")?, McpScope::Repository(web.id), Some(false))
        .await?;
    assert_eq!(off.repository_overrides.len(), 1);

    // No secrets yet: both are skipped, not errors.
    let resolved = client
        .mcp_resolve(Some(ot_platform::abs!("/work/api").to_owned()), None)
        .await?;
    assert_eq!(resolved.repository_id, Some(api.id));
    assert_eq!(names(&resolved), [BUILTIN_MCP_NAME]);
    let skipped: Vec<(String, McpSkipReason)> = resolved
        .resolution
        .skipped
        .iter()
        .map(|s| (s.name.to_string(), s.reason.clone()))
        .collect();
    assert_eq!(
        skipped,
        [
            (
                "github".to_owned(),
                McpSkipReason::MissingSecret { field: auth() }
            ),
            (
                "linear".to_owned(),
                McpSkipReason::MissingSecret { field: auth() }
            ),
        ]
    );

    // Save the tokens: only masked hints come back, and the values are never listed.
    let saved = client
        .mcp_set_secret(
            named("github")?,
            auth(),
            "ghp_0123456789abcdefghijA3F9".to_owned(),
        )
        .await?;
    assert_eq!(saved.hint, "ghp_…A3F9");
    client
        .mcp_set_secret(
            named("linear")?,
            auth(),
            "lin_api_0123456789abcdefWXYZ".to_owned(),
        )
        .await?;
    let listed = serde_json::to_string(&client.mcp_list().await?)?;
    assert!(listed.contains("ghp_…A3F9"));
    assert!(!listed.contains("0123456789abcdef"));
    // Not a secret field, an empty value, an unknown server.
    let plain = client
        .mcp_set_secret(
            named("github")?,
            McpField::Header("X-Other".to_owned()),
            "v".to_owned(),
        )
        .await;
    assert!(is_code(&plain, codes::INVALID));
    let empty = client
        .mcp_set_secret(named("github")?, auth(), "  ".to_owned())
        .await;
    assert!(is_code(&empty, codes::INVALID));
    let missing = client
        .mcp_set_secret(named("nope")?, auth(), "v".to_owned())
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND));

    let api_set = client
        .mcp_resolve(Some(ot_platform::abs!("/work/api").to_owned()), None)
        .await?;
    assert_eq!(names(&api_set), [BUILTIN_MCP_NAME, "github", "linear"]);
    let json = serde_json::to_string(&api_set)?;
    assert!(json.contains("OT_MCP_GITHUB_AUTHORIZATION"));
    assert!(
        !json.contains("0123456789abcdef"),
        "no value in a resolution"
    );
    let web_set = client.mcp_resolve(None, Some(web.id)).await?;
    assert_eq!(names(&web_set), [BUILTIN_MCP_NAME]);
    // An unregistered folder gets the global set.
    let elsewhere = client
        .mcp_resolve(Some(ot_platform::abs!("/somewhere/else").to_owned()), None)
        .await?;
    assert_eq!(elsewhere.repository_id, None);
    assert_eq!(names(&elsewhere), [BUILTIN_MCP_NAME, "github"]);

    // A command that is not installed is skipped as a missing runtime.
    client
        .mcp_add(NewMcpInstance {
            name: Some("ghost".parse()?),
            transport: Some(McpTransport::Stdio {
                command: "definitely-not-installed-mcp".to_owned(),
                args: Vec::new(),
                env: BTreeMap::new(),
            }),
            enable_globally: true,
            ..NewMcpInstance::default()
        })
        .await?;
    let global = client.mcp_resolve(None, None).await?;
    assert!(global.resolution.skipped.iter().any(|s| {
        s.name.as_str() == "ghost"
            && s.reason
                == McpSkipReason::MissingRuntime {
                    program: "definitely-not-installed-mcp".to_owned(),
                }
    }));

    // Clearing web's override puts GitHub back there.
    client
        .mcp_set_enabled(named("github")?, McpScope::Repository(web.id), None)
        .await?;
    let web_set = client.mcp_resolve(None, Some(web.id)).await?;
    assert_eq!(names(&web_set), [BUILTIN_MCP_NAME, "github"]);

    // Turning the builtin off globally removes it everywhere.
    client
        .mcp_set_enabled(named(BUILTIN_MCP_NAME)?, McpScope::Global, Some(false))
        .await?;
    assert_eq!(
        names(&client.mcp_resolve(None, Some(web.id)).await?),
        ["github"]
    );
    Ok(())
}

#[tokio::test]
async fn a_dropped_secret_field_takes_its_value_with_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    from_preset(&client, "sentry", None).await?;
    client
        .mcp_set_enabled(named("sentry")?, McpScope::Global, Some(true))
        .await?;
    client
        .mcp_set_secret(
            named("sentry")?,
            auth(),
            "sntryu_0123456789abcdef".to_owned(),
        )
        .await?;
    // Swap the header for a plain one, then back to a secret: the old value is gone.
    for headers in [
        BTreeMap::from([("Authorization".to_owned(), McpValue::plain("none"))]),
        BTreeMap::from([(
            "Authorization".to_owned(),
            McpValue::secret(Some("Sentry-Bearer ")),
        )]),
    ] {
        client
            .mcp_update(
                named("sentry")?,
                McpInstancePatch {
                    transport: Some(McpTransport::Http {
                        url: "https://mcp.sentry.dev/mcp".to_owned(),
                        headers,
                    }),
                    ..McpInstancePatch::default()
                },
            )
            .await?;
    }
    let resolved = client.mcp_resolve(None, None).await?;
    assert!(
        resolved
            .resolution
            .skipped
            .iter()
            .any(|s| s.name.as_str() == "sentry")
    );
    Ok(())
}

#[tokio::test]
async fn runs_report_their_mcp_servers() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let unknown = client.run_mcp_servers(RunId::new_v7()).await;
    assert!(is_code(&unknown, codes::NOT_FOUND));
    let (plan, _) = plan_with_tasks(&client, 1).await?;
    let run = client.run_register(plan.id, None, None, None).await?;
    assert!(client.run_mcp_servers(run.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_builtin_server_runs_this_daemons_ot_mcp_and_can_be_turned_off_per_repository()
-> anyhow::Result<()> {
    use ot_client::domain::{McpResolvedTransport, McpResolvedValue};
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let api = repository_at(&client, "api", ot_platform::abs!("/work/api")).await?;

    // A fresh database: every run gets the OpenThrottle tools, from the daemon's own `ot-mcp` on
    // its own socket.
    let fresh = client.mcp_resolve(None, Some(api.id)).await?;
    assert_eq!(names(&fresh), [BUILTIN_MCP_NAME]);
    let McpResolvedTransport::Stdio { command, env, .. } = &fresh.resolution.included[0].transport
    else {
        anyhow::bail!("the built-in server is stdio");
    };
    assert_eq!(Path::new(command), common::fake_ot_mcp()?.as_path());
    assert_eq!(
        env.get("OTD_SOCKET"),
        Some(&McpResolvedValue::Plain {
            value: dir.path().join("otd.sock").display().to_string()
        })
    );
    assert_eq!(
        fresh.resolution.included[0].allowed_tool_patterns(),
        ["mcp__openthrottle"]
    );

    // Off for one repository: gone there, still everywhere else.
    client
        .mcp_set_enabled(
            named(BUILTIN_MCP_NAME)?,
            McpScope::Repository(api.id),
            Some(false),
        )
        .await?;
    assert!(names(&client.mcp_resolve(None, Some(api.id)).await?).is_empty());
    assert_eq!(
        names(&client.mcp_resolve(None, None).await?),
        [BUILTIN_MCP_NAME]
    );
    Ok(())
}
