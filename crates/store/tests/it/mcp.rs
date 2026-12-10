//! MCP servers (OT plan c95247a4) against a real SQLite file: the seeded built-in instance, the
//! resolution rules for global and repository scopes, secret hints, and the cascades.

use std::collections::BTreeMap;

use ot_api::domain::{
    BUILTIN_MCP_NAME, McpAuth, McpField, McpName, McpOAuthStatus, McpScope, McpTransport, McpValue,
    NewRepository, Repository, RunId, UnixMillis, default_allowed_tools, mcp_preset,
};
use ot_store::{Change, McpLookup, McpRowPatch, NewMcpRow, Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str) -> anyhow::Result<Repository> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?)
}

fn name(text: &str) -> anyhow::Result<McpName> {
    Ok(text.parse()?)
}

async fn add(store: &Store, instance: &str, preset: &str, global: bool) -> anyhow::Result<()> {
    store
        .create_mcp_instance(
            NewMcpRow {
                name: name(instance)?,
                preset_key: Some(preset.to_owned()),
                transport: mcp_preset(preset)?.transport,
                auth: McpAuth::Static,
                allowed_tools: default_allowed_tools(),
            },
            global,
            None,
        )
        .await?;
    Ok(())
}

async fn effective(store: &Store, repository: Option<&Repository>) -> anyhow::Result<Vec<String>> {
    Ok(store
        .resolve_effective_mcp(repository.map(|r| r.id))
        .await?
        .into_iter()
        .map(|instance| instance.name.to_string())
        .collect())
}

#[tokio::test]
async fn a_fresh_database_has_the_builtin_instance_on_globally() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let list = store.list_mcp_instances().await?;
    assert_eq!(list.len(), 1);
    let (builtin, enablements) = &list[0];
    assert!(builtin.builtin);
    assert_eq!(builtin.name.as_str(), BUILTIN_MCP_NAME);
    assert!(enablements.global);
    assert_eq!(effective(&store, None).await?, [BUILTIN_MCP_NAME]);
    Ok(())
}

#[tokio::test]
async fn a_run_gets_global_plus_repository_on_minus_repository_off() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    let web = repository(&store, "web").await?;
    add(&store, "github", "github", true).await?;
    add(&store, "pg", "postgres", false).await?;
    let github = McpLookup::Name(name("github")?);
    let pg = McpLookup::Name(name("pg")?);

    // Postgres only for api; GitHub turned off in web.
    store
        .set_mcp_enabled(&pg, McpScope::Repository(api.id), Some(true))
        .await?;
    store
        .set_mcp_enabled(&github, McpScope::Repository(web.id), Some(false))
        .await?;

    assert_eq!(
        effective(&store, Some(&api)).await?,
        ["openthrottle", "github", "pg"]
    );
    assert_eq!(effective(&store, Some(&web)).await?, ["openthrottle"]);
    // An unregistered checkout gets the global set only.
    assert_eq!(effective(&store, None).await?, ["openthrottle", "github"]);

    // Clearing web's override puts it back on the global setting.
    store
        .set_mcp_enabled(&github, McpScope::Repository(web.id), None)
        .await?;
    assert_eq!(
        effective(&store, Some(&web)).await?,
        ["openthrottle", "github"]
    );

    // The built-in instance can be turned off for one repository.
    let builtin = McpLookup::Name(name(BUILTIN_MCP_NAME)?);
    store
        .set_mcp_enabled(&builtin, McpScope::Repository(api.id), Some(false))
        .await?;
    assert_eq!(effective(&store, Some(&api)).await?, ["github", "pg"]);

    let list = store.list_mcp_instances().await?;
    let (_, pg_enablements) = list
        .iter()
        .find(|(instance, _)| instance.name.as_str() == "pg")
        .ok_or_else(|| anyhow::anyhow!("pg is listed"))?;
    assert!(!pg_enablements.global);
    assert_eq!(pg_enablements.overrides.len(), 1);
    assert!(pg_enablements.overrides[0].enabled);
    Ok(())
}

#[tokio::test]
async fn deleting_a_repository_deletes_its_enablements_and_archiving_keeps_them()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    let web = repository(&store, "web").await?;
    add(&store, "linear", "linear", false).await?;
    let linear = McpLookup::Name(name("linear")?);
    for repo in [&api, &web] {
        store
            .set_mcp_enabled(&linear, McpScope::Repository(repo.id), Some(true))
            .await?;
    }
    store.archive_repository(api.id).await?;
    store.delete_repository(web.id).await?;
    let list = store.list_mcp_instances().await?;
    let (_, enablements) = list
        .iter()
        .find(|(instance, _)| instance.name.as_str() == "linear")
        .ok_or_else(|| anyhow::anyhow!("linear is listed"))?;
    let repos: Vec<_> = enablements
        .overrides
        .iter()
        .map(|o| o.repository_id)
        .collect();
    assert_eq!(repos, [api.id]);
    Ok(())
}

#[tokio::test]
async fn an_unknown_repository_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let builtin = McpLookup::Name(name(BUILTIN_MCP_NAME)?);
    let missing = ot_api::domain::RepositoryId::new_v7();
    let err = store
        .set_mcp_enabled(&builtin, McpScope::Repository(missing), Some(true))
        .await
        .err();
    assert!(matches!(err, Some(StoreError::NotFound("repository"))));
    Ok(())
}

#[tokio::test]
async fn names_are_unique_and_the_builtin_is_disable_only() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    add(&store, "github", "github", false).await?;
    let dup = add(&store, "github", "github", false).await;
    assert!(dup.is_err());

    let builtin = McpLookup::Name(name(BUILTIN_MCP_NAME)?);
    assert!(matches!(
        store.delete_mcp_instance(&builtin).await,
        Err(StoreError::Invalid(_))
    ));
    let rename = McpRowPatch {
        name: Some(name("ot")?),
        ..McpRowPatch::default()
    };
    assert!(matches!(
        store.update_mcp_instance(&builtin, rename).await,
        Err(StoreError::Invalid(_))
    ));
    // Narrowing its tools is allowed.
    let narrow = McpRowPatch {
        allowed_tools: Some(vec!["get_plan".to_owned()]),
        ..McpRowPatch::default()
    };
    let (_, after) = store.update_mcp_instance(&builtin, narrow).await?;
    assert_eq!(after.allowed_tools, ["get_plan"]);

    // A rename onto a taken name is refused.
    add(&store, "linear", "linear", false).await?;
    let clash = McpRowPatch {
        name: Some(name("github")?),
        ..McpRowPatch::default()
    };
    assert!(matches!(
        store
            .update_mcp_instance(&McpLookup::Name(name("linear")?), clash)
            .await,
        Err(StoreError::Invalid(_))
    ));
    Ok(())
}

#[tokio::test]
async fn secret_hints_survive_a_transport_edit() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    add(&store, "linear", "linear", true).await?;
    let linear = McpLookup::Name(name("linear")?);
    let auth = McpField::Header("Authorization".to_owned());
    store
        .set_mcp_secret_hint(&linear, &auth, Some("lin_…ab12".to_owned()))
        .await?;
    // A plain field or a missing one is refused.
    assert!(
        store
            .set_mcp_secret_hint(&linear, &McpField::Header("X".to_owned()), None)
            .await
            .is_err()
    );

    let readonly = McpTransport::Http {
        url: "https://mcp.linear.app/mcp/readonly".to_owned(),
        headers: BTreeMap::from([(
            "Authorization".to_owned(),
            McpValue::secret(Some("Bearer ")),
        )]),
    };
    let (_, after) = store
        .update_mcp_instance(
            &linear,
            McpRowPatch {
                transport: Some(readonly),
                ..McpRowPatch::default()
            },
        )
        .await?;
    let McpTransport::Http { headers, url } = after.transport else {
        anyhow::bail!("still http");
    };
    assert!(url.ends_with("/readonly"));
    assert_eq!(
        headers.get("Authorization"),
        Some(&McpValue::Secret {
            prefix: Some("Bearer ".to_owned()),
            hint: Some("lin_…ab12".to_owned())
        })
    );
    Ok(())
}

#[tokio::test]
async fn changes_are_recorded_as_events() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let before = store.changes_after(0, 1000).await?.len();
    add(&store, "sentry", "sentry", false).await?;
    store
        .delete_mcp_instance(&McpLookup::Name(name("sentry")?))
        .await?;
    let changes = store.changes_after(0, 1000).await?;
    assert_eq!(changes.len(), before + 2);
    assert!(
        changes
            .iter()
            .skip(before)
            .all(|event| event.change == Change::McpServersChanged)
    );
    Ok(())
}

#[tokio::test]
async fn a_run_records_its_servers() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let missing = store
        .record_run_mcp_servers(RunId::new_v7(), &[("github".to_owned(), None)], &[])
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound("run"))));
    Ok(())
}

#[tokio::test]
async fn oauth_state_round_trips_and_only_http_may_sign_in() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (transport, auth) = mcp_preset("linear")?.template(true)?;
    let created = store
        .create_mcp_instance(
            NewMcpRow {
                name: name("linear")?,
                preset_key: Some("linear".to_owned()),
                transport,
                auth,
                allowed_tools: default_allowed_tools(),
            },
            true,
            None,
        )
        .await?;
    let lookup = McpLookup::Id(created.id);
    let before = store.changes_after(0, 1000).await?.len();
    let connected = store
        .update_mcp_auth(&lookup, |auth| {
            if let Some(oauth) = auth.oauth_mut() {
                oauth.status = McpOAuthStatus::Connected {
                    expires_at: Some(UnixMillis(42)),
                };
            }
            Ok(true)
        })
        .await?;
    assert_eq!(
        store.get_mcp_instance(&lookup).await?.map(|i| i.auth),
        Some(connected.auth.clone())
    );
    assert_eq!(store.changes_after(0, 1000).await?.len(), before + 1);
    // A change that changes nothing writes nothing.
    store.update_mcp_auth(&lookup, |_| Ok(false)).await?;
    assert_eq!(store.changes_after(0, 1000).await?.len(), before + 1);

    // An existing row (made before OAuth) reads as static; OAuth over stdio is refused.
    add(&store, "pg", "postgres", false).await?;
    let pg = McpLookup::Name(name("pg")?);
    assert_eq!(
        store.get_mcp_instance(&pg).await?.map(|i| i.auth),
        Some(McpAuth::Static)
    );
    let refused = store
        .update_mcp_auth(&pg, |auth| {
            *auth = connected.auth.clone();
            Ok(true)
        })
        .await;
    assert!(
        matches!(refused, Err(StoreError::Invalid(_))),
        "{refused:?}"
    );
    Ok(())
}

fn imported(instance: &str, path: &str) -> anyhow::Result<ot_store::McpImportRow> {
    Ok(ot_store::McpImportRow {
        id: ot_api::domain::McpInstanceId::new_v7(),
        source_path: path.to_owned(),
        row: NewMcpRow {
            name: name(instance)?,
            preset_key: None,
            transport: McpTransport::Stdio {
                command: "run-server".to_owned(),
                args: Vec::new(),
                env: BTreeMap::from([(
                    "API_TOKEN".to_owned(),
                    McpValue::Secret {
                        prefix: None,
                        hint: Some("…23".to_owned()),
                    },
                )]),
            },
            auth: McpAuth::Static,
            allowed_tools: default_allowed_tools(),
        },
    })
}

const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[tokio::test]
async fn an_import_is_enabled_for_its_repository_only_and_remembered() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    let web = repository(&store, "web").await?;
    let mut changes = store.subscribe_changes();
    let created = store
        .import_mcp_instances(
            api.id,
            vec![
                imported("tools", ".mcp.json")?,
                imported("docs", ".mcp.json")?,
            ],
            &[(".mcp.json".to_owned(), DIGEST_A.to_owned())],
        )
        .await?;
    assert_eq!(created.len(), 2);
    assert!(matches!(changes.try_recv(), Ok(change) if change.change == Change::McpServersChanged));
    assert_eq!(
        effective(&store, Some(&api)).await?,
        [BUILTIN_MCP_NAME, "docs", "tools"]
    );
    assert_eq!(effective(&store, Some(&web)).await?, [BUILTIN_MCP_NAME]);
    assert_eq!(effective(&store, None).await?, [BUILTIN_MCP_NAME]);

    let latest = store.latest_mcp_imports(api.id).await?;
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].source_path, ".mcp.json");
    assert_eq!(latest[0].sha256, DIGEST_A);
    assert_eq!(latest[0].instance_names, ["tools", "docs"]);
    assert!(store.latest_mcp_imports(web.id).await?.is_empty());

    // A later import of the same file is the one read back.
    store
        .record_mcp_import(api.id, ".mcp.json", DIGEST_B, &[])
        .await?;
    store
        .record_mcp_import(api.id, ".cursor/mcp.json", DIGEST_A, &["x"])
        .await?;
    let latest = store.latest_mcp_imports(api.id).await?;
    let paths: Vec<(&str, &str)> = latest
        .iter()
        .map(|r| (r.source_path.as_str(), r.sha256.as_str()))
        .collect();
    assert_eq!(
        paths,
        [(".cursor/mcp.json", DIGEST_A), (".mcp.json", DIGEST_B)]
    );
    Ok(())
}

#[tokio::test]
async fn a_clashing_import_creates_nothing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    add(&store, "github", "github", false).await?;
    let err = store
        .import_mcp_instances(
            api.id,
            vec![
                imported("fresh", ".mcp.json")?,
                imported("github", ".mcp.json")?,
            ],
            &[(".mcp.json".to_owned(), DIGEST_A.to_owned())],
        )
        .await;
    assert!(matches!(err, Err(StoreError::Invalid(_))), "{err:?}");
    assert!(
        store
            .get_mcp_instance(&McpLookup::Name(name("fresh")?))
            .await?
            .is_none()
    );
    assert!(store.latest_mcp_imports(api.id).await?.is_empty());
    assert!(
        store
            .record_mcp_import(api.id, ".mcp.json", "not-a-digest", &[])
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn imports_go_with_their_repository() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    store
        .record_mcp_import(api.id, ".mcp.json", DIGEST_A, &["tools"])
        .await?;
    store.delete_repository(api.id).await?;
    assert!(store.latest_mcp_imports(api.id).await?.is_empty());
    let missing = store
        .record_mcp_import(api.id, ".mcp.json", DIGEST_A, &[])
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound(_))),
        "{missing:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_repository_runs_a_global_server_with_its_own_transport() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mine = repository(&store, "mine").await?;
    let other = repository(&store, "other").await?;
    add(&store, "linear", "linear", true).await?;
    let linear = McpLookup::Name(name("linear")?);
    let auth = McpField::Header("Authorization".to_owned());
    store
        .set_mcp_secret_hint(&linear, &auth, Some("lin_…ab12".to_owned()))
        .await?;
    let staging = McpTransport::Http {
        url: "https://staging.example.com/mcp".to_owned(),
        headers: BTreeMap::from([
            (
                "Authorization".to_owned(),
                McpValue::secret(Some("Bearer ")),
            ),
            ("X-Env".to_owned(), McpValue::plain("${STAGE:-staging}")),
        ]),
    };
    store
        .set_mcp_repository_transport(&linear, mine.id, Some(staging))
        .await?;

    let url_for = |instances: Vec<ot_api::domain::McpInstance>| -> Option<String> {
        instances.into_iter().find_map(|i| match i.transport {
            McpTransport::Http { url, .. } if i.name.as_str() == "linear" => Some(url),
            _ => None,
        })
    };
    assert_eq!(
        url_for(store.resolve_effective_mcp(Some(mine.id)).await?).as_deref(),
        Some("https://staging.example.com/mcp")
    );
    assert_eq!(
        url_for(store.resolve_effective_mcp(Some(other.id)).await?).as_deref(),
        Some("https://mcp.linear.app/mcp")
    );
    // The override's secret resolves to the instance's saved one: its hint comes along.
    let resolved = store.resolve_effective_mcp(Some(mine.id)).await?;
    let mine_linear = resolved
        .iter()
        .find(|i| i.name.as_str() == "linear")
        .ok_or_else(|| anyhow::anyhow!("linear"))?;
    let McpTransport::Http { headers, .. } = &mine_linear.transport else {
        anyhow::bail!("http");
    };
    assert_eq!(
        headers.get("Authorization"),
        Some(&McpValue::Secret {
            prefix: Some("Bearer ".to_owned()),
            hint: Some("lin_…ab12".to_owned())
        })
    );
    // Only the URL is the repository's: the headers are the instance's as they are now, so a
    // change to them reaches the repository and the override's own `X-Env` is not used.
    assert!(!headers.contains_key("X-Env"), "{headers:?}");
    // A repository that turns it off still does not get it.
    store
        .set_mcp_enabled(&linear, McpScope::Repository(mine.id), Some(false))
        .await?;
    assert_eq!(
        url_for(store.resolve_effective_mcp(Some(mine.id)).await?),
        None
    );

    let listed = store.list_mcp_instances().await?;
    let (_, enablements) = listed
        .iter()
        .find(|(i, _)| i.name.as_str() == "linear")
        .ok_or_else(|| anyhow::anyhow!("listed"))?;
    assert_eq!(enablements.transports.len(), 1);
    assert_eq!(
        store.mcp_repository_transport_names(mine.id).await?,
        ["linear"]
    );

    // A new secret field, the built-in server and an unknown repository are refused.
    let new_secret = McpTransport::Http {
        url: "https://staging.example.com/mcp".to_owned(),
        headers: BTreeMap::from([("X-Key".to_owned(), McpValue::secret(None))]),
    };
    assert!(matches!(
        store
            .set_mcp_repository_transport(&linear, mine.id, Some(new_secret))
            .await,
        Err(StoreError::Invalid(_))
    ));
    let builtin = McpLookup::Name(name(BUILTIN_MCP_NAME)?);
    assert!(matches!(
        store
            .set_mcp_repository_transport(
                &builtin,
                mine.id,
                Some(McpTransport::Stdio {
                    command: "x".to_owned(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                })
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store
            .set_mcp_repository_transport(&linear, ot_api::domain::RepositoryId::new_v7(), None)
            .await,
        Err(StoreError::NotFound("repository"))
    ));

    // Clearing goes back to the instance's transport; deleting the repository drops the rest.
    store
        .set_mcp_repository_transport(&linear, mine.id, None)
        .await?;
    assert!(
        store
            .mcp_repository_transport_names(mine.id)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn an_oauth_server_keeps_its_repository_url_on_its_own_origin() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mine = repository(&store, "mine").await?;
    let (transport, auth) = mcp_preset("linear")?.template(true)?;
    assert!(auth.oauth().is_some());
    let created = store
        .create_mcp_instance(
            NewMcpRow {
                name: name("linear")?,
                preset_key: Some("linear".to_owned()),
                transport,
                auth,
                allowed_tools: default_allowed_tools(),
            },
            true,
            None,
        )
        .await?;
    let linear = McpLookup::Id(created.id);
    let McpTransport::Http { url: own, .. } = &created.transport else {
        anyhow::bail!("the linear preset is HTTP");
    };
    let at = |url: &str| McpTransport::Http {
        url: url.to_owned(),
        headers: BTreeMap::new(),
    };

    // Another host, scheme or port would get the instance's access token: refused.
    for url in [
        "https://staging.example.com/mcp",
        &own.replacen("https://", "http://", 1),
        "https://mcp.linear.app:8443/mcp",
    ] {
        let refused = store
            .set_mcp_repository_transport(&linear, mine.id, Some(at(url)))
            .await;
        assert!(
            matches!(&refused, Err(StoreError::Invalid(why)) if why.contains("same origin")),
            "{url}: {refused:?}"
        );
    }
    assert!(
        store
            .mcp_repository_transport_names(mine.id)
            .await?
            .is_empty()
    );

    // Another path on the same origin is fine.
    let staging = format!("{own}?env=staging");
    store
        .set_mcp_repository_transport(&linear, mine.id, Some(at(&staging)))
        .await?;
    let resolved = store.resolve_effective_mcp(Some(mine.id)).await?;
    let url = resolved.iter().find_map(|i| match &i.transport {
        McpTransport::Http { url, .. } if i.name.as_str() == "linear" => Some(url.clone()),
        _ => None,
    });
    assert_eq!(url.as_deref(), Some(staging.as_str()));
    Ok(())
}

#[tokio::test]
async fn a_server_can_be_added_for_one_repository_only() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mine = repository(&store, "mine").await?;
    let other = repository(&store, "other").await?;
    store
        .create_mcp_instance(
            NewMcpRow {
                name: name("wiki")?,
                preset_key: None,
                transport: McpTransport::Http {
                    url: "https://wiki.example.com/mcp".to_owned(),
                    headers: BTreeMap::new(),
                },
                auth: McpAuth::Static,
                allowed_tools: default_allowed_tools(),
            },
            false,
            Some(mine.id),
        )
        .await?;
    assert!(
        effective(&store, Some(&mine))
            .await?
            .contains(&"wiki".to_owned())
    );
    assert!(
        !effective(&store, Some(&other))
            .await?
            .contains(&"wiki".to_owned())
    );
    assert!(!effective(&store, None).await?.contains(&"wiki".to_owned()));
    Ok(())
}
