//! Scoped settings against a real SQLite file: resolution order, clearing, validation and the
//! repository cascade.

use ot_api::domain::{NewRepository, Repository, SettingKey, SettingSource, SettingsScope};
use ot_store::{Store, StoreError};
use serde_json::json;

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

const REMOTE: SettingKey = SettingKey::SourceControlRemote;

#[tokio::test]
async fn resolution_order_is_repository_then_global_then_default() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;

    let r = store.resolve_setting(REMOTE, Some(repo.id)).await?;
    assert_eq!(
        (r.value, r.source),
        (json!("origin"), SettingSource::Default)
    );

    store
        .set_setting(SettingsScope::Global, REMOTE, &json!("fork"))
        .await?;
    let r = store.resolve_setting(REMOTE, Some(repo.id)).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));

    store
        .set_setting(
            SettingsScope::Repository(repo.id),
            REMOTE,
            &json!("upstream"),
        )
        .await?;
    let r = store.resolve_setting(REMOTE, Some(repo.id)).await?;
    assert_eq!(
        (r.value, r.source),
        (json!("upstream"), SettingSource::Repository)
    );
    // Another repository and the global view are untouched.
    let r = store.resolve_setting(REMOTE, Some(other.id)).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));
    let r = store.resolve_setting(REMOTE, None).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));
    Ok(())
}

#[tokio::test]
async fn an_override_equal_to_the_default_is_still_an_override() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    store
        .set_setting(
            SettingsScope::Global,
            SettingKey::SourceControlDraft,
            &json!(false),
        )
        .await?;
    store
        .set_setting(
            SettingsScope::Repository(repo.id),
            SettingKey::SourceControlDraft,
            &json!(true),
        )
        .await?;
    let r = store
        .resolve_setting(SettingKey::SourceControlDraft, Some(repo.id))
        .await?;
    assert_eq!(
        (r.value, r.source),
        (json!(true), SettingSource::Repository)
    );
    Ok(())
}

#[tokio::test]
async fn clearing_an_override_falls_back() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let scope = SettingsScope::Repository(repo.id);
    store
        .set_setting(SettingsScope::Global, REMOTE, &json!("fork"))
        .await?;
    store.set_setting(scope, REMOTE, &json!("upstream")).await?;
    assert_eq!(
        store.list_settings(scope).await?,
        vec![(REMOTE, json!("upstream"))]
    );

    store.clear_setting(scope, REMOTE).await?;
    assert_eq!(store.get_setting(scope, REMOTE).await?, None);
    let r = store.resolve_setting(REMOTE, Some(repo.id)).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));

    store.clear_setting(SettingsScope::Global, REMOTE).await?;
    let r = store.resolve_setting(REMOTE, Some(repo.id)).await?;
    assert_eq!(
        (r.value, r.source),
        (json!("origin"), SettingSource::Default)
    );
    // Clearing what is not set is fine.
    store.clear_setting(SettingsScope::Global, REMOTE).await?;
    Ok(())
}

#[tokio::test]
async fn deleting_a_repository_drops_its_overrides_only() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let gone = repository(&store, "gone").await?;
    let kept = repository(&store, "kept").await?;
    store
        .set_setting(SettingsScope::Global, REMOTE, &json!("fork"))
        .await?;
    store
        .set_setting(SettingsScope::Repository(gone.id), REMOTE, &json!("a"))
        .await?;
    store
        .set_setting(SettingsScope::Repository(kept.id), REMOTE, &json!("b"))
        .await?;

    store.delete_repository(gone.id).await?;
    assert!(
        store
            .list_settings(SettingsScope::Repository(gone.id))
            .await?
            .is_empty()
    );
    assert_eq!(
        store
            .get_setting(SettingsScope::Repository(kept.id), REMOTE)
            .await?,
        Some(json!("b"))
    );
    assert_eq!(
        store.get_setting(SettingsScope::Global, REMOTE).await?,
        Some(json!("fork"))
    );
    Ok(())
}

#[tokio::test]
async fn invalid_writes_are_refused_and_save_nothing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let wrong_type = store
        .set_setting(
            SettingsScope::Global,
            SettingKey::SourceControlDraft,
            &json!("yes"),
        )
        .await;
    assert!(
        matches!(wrong_type, Err(StoreError::Invalid(_))),
        "{wrong_type:?}"
    );
    let global_kind = store
        .set_setting(
            SettingsScope::Global,
            SettingKey::ForgeKind,
            &json!("github"),
        )
        .await;
    assert!(
        matches!(global_kind, Err(StoreError::Invalid(_))),
        "{global_kind:?}"
    );
    store
        .set_setting(
            SettingsScope::Repository(repo.id),
            SettingKey::ForgeKind,
            &json!("gitlab"),
        )
        .await?;
    let missing = store
        .set_setting(
            SettingsScope::Repository(ot_api::domain::RepositoryId::new_v7()),
            REMOTE,
            &json!("x"),
        )
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound(_))),
        "{missing:?}"
    );
    assert!(store.list_settings(SettingsScope::Global).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn overrides_list_each_repository_that_stores_something() -> anyhow::Result<()> {
    use ot_api::domain::{Patch, WorktreeSettingsPatch};
    let (_dir, store) = store().await?;
    let api = repository(&store, "api").await?;
    let web = repository(&store, "web").await?;
    let _plain = repository(&store, "plain").await?;
    assert!(store.settings_overrides().await?.repositories.is_empty());

    // Global values are the defaults, not an override.
    store
        .set_setting(SettingsScope::Global, REMOTE, &json!("fork"))
        .await?;
    let api_scope = SettingsScope::Repository(api.id);
    store
        .set_setting(api_scope, SettingKey::IssuesTracker, &json!("linear"))
        .await?;
    store
        .set_setting(api_scope, REMOTE, &json!("upstream"))
        .await?;
    store
        .set_worktree_settings(
            SettingsScope::Repository(web.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;

    let mut listed = store.settings_overrides().await?.repositories;
    listed.sort_by_key(|o| o.repository_id);
    let mut expected = vec![
        ot_api::RepositoryOverrides {
            repository_id: api.id,
            keys: vec![REMOTE, SettingKey::IssuesTracker],
            worktrees: false,
        },
        ot_api::RepositoryOverrides {
            repository_id: web.id,
            keys: Vec::new(),
            worktrees: true,
        },
    ];
    expected.sort_by_key(|o| o.repository_id);
    assert_eq!(listed, expected);

    // A worktree row whose every field inherits again stores nothing.
    store
        .set_worktree_settings(
            SettingsScope::Repository(web.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Clear,
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let listed = store.settings_overrides().await?.repositories;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].repository_id, api.id);
    Ok(())
}

#[tokio::test]
async fn agents_use_no_devices_until_allowed_and_the_answer_outlives_a_restart()
-> anyhow::Result<()> {
    const KEY: SettingKey = SettingKey::DevicesAgentsAllowed;
    let (dir, store) = store().await?;
    let entry = store.get_setting(SettingsScope::Global, KEY).await?;
    assert_eq!(entry, None);
    let r = store.resolve_setting(KEY, None).await?;
    assert_eq!((r.value, r.source), (json!(false), SettingSource::Default));
    store
        .set_setting(SettingsScope::Global, KEY, &json!(true))
        .await?;
    drop(store);

    let store = Store::open(&dir.path().join("otd.db")).await?;
    let r = store.resolve_setting(KEY, None).await?;
    assert_eq!((r.value, r.source), (json!(true), SettingSource::Global));
    Ok(())
}
