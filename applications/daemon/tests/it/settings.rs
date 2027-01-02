//! Worktree settings (OT plan 4ae66d2c) through a real `otd`: the API round trip, validation errors, the
//! `--worktrees` flag as the default and change events.

use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    InactiveDays, NewRepository, Patch, RepositoryId, SettingSource, SettingsScope, Submodules,
    WorktreeSettingsPatch,
};
use ot_client::{Change, Client, EntityChanged, OtApiClient, Subscription, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

async fn next_change(events: &mut Subscription<EntityChanged>) -> anyhow::Result<EntityChanged> {
    Ok(tokio::time::timeout(Duration::from_secs(10), events.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??)
}

async fn repository(client: &Client, name: &str) -> anyhow::Result<RepositoryId> {
    Ok(client
        .repository_register(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id)
}

#[tokio::test]
async fn settings_round_trip_inherit_validate_and_announce_themselves() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository(&client, "api").await?;
    let mut events = client.entity_subscribe_changes(None).await?;

    let global = client.settings_worktrees_get(SettingsScope::Global).await?;
    assert_eq!(global.stored, Default::default());
    assert_eq!(global.effective, global.defaults);
    assert_eq!(
        global.defaults.location.as_deref(),
        Some("~/.openthrottle/worktrees")
    );
    assert_eq!(global.defaults.branch_prefix, "ot/");
    assert_eq!(global.sources.location, SettingSource::Default);

    let set = client
        .settings_worktrees_set(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                location: Patch::Set(ot_platform::abs!("/srv/worktrees").to_owned()),
                branch_prefix: Patch::Set("team".to_owned()),
                submodules: Patch::Set(Submodules::Recursive),
                inactive_days: Patch::Set(InactiveDays::Days(14)),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(set.stored.branch_prefix.as_deref(), Some("team/"));
    assert_eq!(set.effective.inactive_days, Some(14));
    assert_eq!(set.sources.location, SettingSource::Global);
    assert_eq!(
        next_change(&mut events).await?.change,
        Change::WorktreeSettingsChanged(SettingsScope::Global)
    );

    // A repository inherits it, then overrides one field.
    let scope = SettingsScope::Repository(repo);
    let inherited = client.settings_worktrees_get(scope).await?;
    assert_eq!(inherited.stored, Default::default());
    assert_eq!(inherited.effective.branch_prefix, "team/");
    assert_eq!(inherited.sources.branch_prefix, SettingSource::Global);
    let over = client
        .settings_worktrees_set(
            scope,
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set(String::new()),
                inactive_days: Patch::Set(InactiveDays::Off),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(over.effective.branch_prefix, "");
    assert_eq!(over.sources.branch_prefix, SettingSource::Repository);
    assert_eq!(over.effective.inactive_days, None);
    assert_eq!(
        over.effective.location.as_deref(),
        Some(ot_platform::abs!("/srv/worktrees"))
    );
    assert_eq!(
        next_change(&mut events).await?.change,
        Change::WorktreeSettingsChanged(scope)
    );

    // Invalid input is refused with INVALID and changes nothing.
    for bad in [
        WorktreeSettingsPatch {
            location: Patch::Set("relative".to_owned()),
            ..WorktreeSettingsPatch::default()
        },
        WorktreeSettingsPatch {
            branch_prefix: Patch::Set("no spaces".to_owned()),
            ..WorktreeSettingsPatch::default()
        },
        WorktreeSettingsPatch {
            inactive_days: Patch::Set(InactiveDays::Days(0)),
            ..WorktreeSettingsPatch::default()
        },
    ] {
        assert!(is_code(
            &client.settings_worktrees_set(scope, bad).await,
            codes::INVALID
        ));
    }
    assert_eq!(client.settings_worktrees_get(scope).await?, over);

    // Reset clears the repository's overrides; unknown repositories are NOT_FOUND.
    let reset = client.settings_worktrees_reset(scope).await?;
    assert_eq!(reset.stored, Default::default());
    assert_eq!(reset.effective.branch_prefix, "team/");
    assert!(is_code(
        &client
            .settings_worktrees_get(SettingsScope::Repository(RepositoryId::new_v7()))
            .await,
        codes::NOT_FOUND
    ));

    // Resetting global returns to the built-in defaults.
    let back = client
        .settings_worktrees_reset(SettingsScope::Global)
        .await?;
    assert_eq!(back.effective, back.defaults);
    Ok(())
}

#[tokio::test]
async fn the_worktrees_flag_is_the_default_location_but_never_overrides_a_saved_one()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let flag = dir.path().join("flagged");
    let flag_text = flag.to_string_lossy().into_owned();
    let otd = Daemon::start_with(dir.path(), FAST, &["--worktrees", &flag_text]).await?;
    let client = otd.unix().await?;

    let global = client.settings_worktrees_get(SettingsScope::Global).await?;
    assert_eq!(
        global.defaults.location.as_deref(),
        Some(flag_text.as_str())
    );
    assert_eq!(
        global.effective.location.as_deref(),
        Some(flag_text.as_str())
    );

    let saved = client
        .settings_worktrees_set(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                location: Patch::Set("/saved".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(saved.effective.location.as_deref(), Some("/saved"));
    assert_eq!(saved.defaults.location.as_deref(), Some(flag_text.as_str()));
    Ok(())
}

#[tokio::test]
async fn scoped_settings_round_trip_over_the_api() -> anyhow::Result<()> {
    use ot_client::domain::SettingKey;
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository(&client, "api").await?;
    let scope = SettingsScope::Repository(repo);
    let key = SettingKey::SourceControlRemote;

    let unset = client.settings_get(scope, key).await?;
    assert!(!unset.is_set);
    assert_eq!(unset.value, json!("origin"));

    client
        .settings_set(SettingsScope::Global, key, json!("fork"))
        .await?;
    let r = client.settings_resolve(key, Some(repo), None).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));

    let set = client.settings_set(scope, key, json!("upstream")).await?;
    assert!(set.is_set);
    let r = client.settings_resolve(key, Some(repo), None).await?;
    assert_eq!(
        (r.value, r.source),
        (json!("upstream"), SettingSource::Repository)
    );

    let cleared = client.settings_clear(scope, key).await?;
    assert!(!cleared.is_set);
    let r = client.settings_resolve(key, Some(repo), None).await?;
    assert_eq!(r.source, SettingSource::Global);

    let bad = client.settings_set(scope, key, json!(3)).await;
    assert!(is_code(&bad, codes::INVALID), "{bad:?}");
    let global_kind = client
        .settings_set(
            SettingsScope::Global,
            SettingKey::ForgeKind,
            json!("github"),
        )
        .await;
    assert!(is_code(&global_kind, codes::INVALID), "{global_kind:?}");
    let missing = client
        .settings_set(
            SettingsScope::Repository(RepositoryId::new_v7()),
            key,
            json!("x"),
        )
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");
    Ok(())
}

#[tokio::test]
async fn a_project_scope_sits_between_its_repositories_and_the_global_one() -> anyhow::Result<()> {
    use ot_client::domain::{NewProject, ProjectId, SettingKey};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository(&client, "api").await?;
    let project = client
        .project_create(NewProject {
            name: "Team".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    client.project_link_repository(project, repo).await?;
    let scope = SettingsScope::Project(project);
    let key = SettingKey::SourceControlRemote;

    assert!(client.settings_set(scope, key, json!("team")).await?.is_set);
    let r = client.settings_resolve(key, Some(repo), None).await?;
    assert_eq!((r.value, r.source), (json!("team"), SettingSource::Project));
    assert_eq!(r.project_id, Some(project));
    let r = client.settings_resolve(key, None, Some(project)).await?;
    assert_eq!((r.value, r.source), (json!("team"), SettingSource::Project));
    let both = client
        .settings_resolve(key, Some(repo), Some(project))
        .await;
    assert!(is_code(&both, codes::INVALID), "{both:?}");

    let state = client
        .settings_worktrees_set(
            scope,
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set("team".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(state.scope, scope);
    assert_eq!(state.sources.branch_prefix, SettingSource::Project);
    let state = client
        .settings_worktrees_get(SettingsScope::Repository(repo))
        .await?;
    assert_eq!(state.effective.branch_prefix, "team/");
    assert_eq!(state.sources.branch_prefix, SettingSource::Project);
    assert!(client.worktrees_cleanup_preview(scope).await?.is_empty());
    let log = client.worktrees_cleanup_log(scope, None, None).await?;
    assert!(log.items.is_empty());

    let overrides = client.settings_overrides().await?;
    assert!(overrides.repositories.is_empty());
    assert_eq!(overrides.projects.len(), 1);
    assert_eq!(overrides.projects[0].project_id, project);
    assert_eq!(overrides.projects[0].keys, [key]);
    assert!(overrides.projects[0].worktrees);

    for refused in [SettingKey::ForgeKind, SettingKey::RepositoriesLocation] {
        let result = client.settings_set(scope, refused, json!("/x")).await;
        assert!(is_code(&result, codes::INVALID), "{result:?}");
        let message = result.err().map(|err| err.to_string()).unwrap_or_default();
        assert!(message.contains(refused.as_str()), "{message}");
    }
    let gone = SettingsScope::Project(ProjectId::new_v7());
    let missing = client.settings_get(gone, key).await;
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");
    let missing = client.settings_worktrees_get(gone).await;
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");
    Ok(())
}

#[tokio::test]
async fn the_repositories_location_is_global_only_and_rides_the_worktree_state()
-> anyhow::Result<()> {
    use ot_client::domain::SettingKey;
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = repository(&client, "api").await?;
    let key = SettingKey::RepositoriesLocation;

    let state = client.settings_worktrees_get(SettingsScope::Global).await?;
    assert_eq!(state.repositories_location.stored, None);
    assert_eq!(
        state.repositories_location.effective,
        "~/.openthrottle/repositories"
    );

    client
        .settings_set(
            SettingsScope::Global,
            key,
            json!(format!(" {} ", ot_platform::abs!("/srv/repos"))),
        )
        .await?;
    for scope in [SettingsScope::Global, SettingsScope::Repository(repo)] {
        let state = client.settings_worktrees_get(scope).await?;
        assert_eq!(
            state.repositories_location.stored.as_deref(),
            Some(ot_platform::abs!("/srv/repos"))
        );
        assert_eq!(
            state.repositories_location.effective,
            ot_platform::abs!("/srv/repos")
        );
    }

    let relative = client
        .settings_set(SettingsScope::Global, key, json!("relative"))
        .await;
    assert!(is_code(&relative, codes::INVALID), "{relative:?}");
    let per_repository = client
        .settings_set(SettingsScope::Repository(repo), key, json!("/x"))
        .await;
    assert!(
        is_code(&per_repository, codes::INVALID),
        "{per_repository:?}"
    );

    client.settings_clear(SettingsScope::Global, key).await?;
    let state = client.settings_worktrees_get(SettingsScope::Global).await?;
    assert_eq!(state.repositories_location.stored, None);
    Ok(())
}

#[tokio::test]
async fn a_setting_is_inspected_and_reset_everywhere_over_the_wire() -> anyhow::Result<()> {
    use ot_client::domain::{ScopedSetting, SettingKey, WorktreeSettingField};

    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let scope = SettingsScope::Repository(repository(&client, "api").await?);
    let key = SettingKey::SourceControlDraft;
    client
        .settings_set(scope, key, serde_json::json!(false))
        .await?;
    client
        .settings_set(
            scope,
            SettingKey::AgentsEnabled,
            serde_json::json!({"codex": false, "grok": false}),
        )
        .await?;
    let patch = WorktreeSettingsPatch {
        dry_run: Patch::Set(true),
        ..WorktreeSettingsPatch::default()
    };
    client.settings_worktrees_set(scope, patch).await?;
    for setting in [
        ScopedSetting::Key(key),
        ScopedSetting::Worktree(WorktreeSettingField::DryRun),
        ScopedSetting::Agent("codex".to_owned()),
    ] {
        let seen = client.settings_inspect(setting.clone(), scope).await?;
        assert_eq!((seen.setting, seen.scope), (setting.clone(), scope));
        assert!(seen.layers[0].in_effect);
        assert_eq!(seen.overrides.len(), 1);
        assert_eq!(client.settings_clear_overrides(setting.clone()).await?, 1);
        let seen = client.settings_inspect(setting, scope).await?;
        assert!(seen.overrides.is_empty() && !seen.layers[0].is_set);
    }
    let gone = SettingsScope::Repository(RepositoryId::new_v7());
    let refused = client.settings_inspect(ScopedSetting::Key(key), gone).await;
    assert!(is_code(&refused, codes::NOT_FOUND));
    Ok(())
}
