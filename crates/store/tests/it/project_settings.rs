//! The project layer of settings (OT plan 01a2bf4f) against a real SQLite file: a project's value
//! reaches the repositories that follow it, and the rule for which project that is.

use ot_api::domain::{
    ChatAccess, CheckoutKind, DefaultAgent, NewChat, NewCheckout, NewProject, NewRepository, Patch,
    ProjectId, ProjectPatch, RepositoryId, ScopedSetting, SettingKey, SettingSource, SettingsScope,
    WorktreeSettingField, WorktreeSettings, WorktreeSettingsPatch,
};
use ot_api::{ProjectOverrides, SettingsOverrides};
use ot_store::{Change, Store, StoreError};
use serde_json::json;

const REMOTE: SettingKey = SettingKey::SourceControlRemote;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store, name: &str) -> anyhow::Result<RepositoryId> {
    Ok(store
        .register_repository(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id)
}

async fn project(
    store: &Store,
    name: &str,
    repositories: &[RepositoryId],
) -> anyhow::Result<ProjectId> {
    let id = store
        .create_project(NewProject {
            name: name.to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    for repository in repositories {
        store.link_repository(id, *repository).await?;
    }
    Ok(id)
}

fn dry_run(on: bool) -> WorktreeSettingsPatch {
    WorktreeSettingsPatch {
        dry_run: Patch::Set(on),
        ..WorktreeSettingsPatch::default()
    }
}

#[tokio::test]
async fn a_projects_value_reaches_its_repositories_that_set_none() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (own, plain) = (
        repository(&store, "own").await?,
        repository(&store, "plain").await?,
    );
    let outside = repository(&store, "outside").await?;
    let team = project(&store, "Team", &[own, plain]).await?;
    let scope = SettingsScope::Project(team);
    store
        .set_setting(SettingsScope::Global, REMOTE, &json!("fork"))
        .await?;
    store.set_setting(scope, REMOTE, &json!("team")).await?;
    store
        .set_setting(SettingsScope::Repository(own), REMOTE, &json!("up"))
        .await?;

    for (repository, value, source, follows) in [
        (own, "up", SettingSource::Repository, Some(team)),
        (plain, "team", SettingSource::Project, Some(team)),
        (outside, "fork", SettingSource::Global, None),
    ] {
        let r = store.resolve_setting(REMOTE, Some(repository)).await?;
        assert_eq!(
            (r.value, r.source, r.project_id),
            (json!(value), source, follows)
        );
    }
    let r = store.resolve_setting_at(scope, REMOTE).await?;
    assert_eq!((r.value, r.source), (json!("team"), SettingSource::Project));
    let r = store.resolve_setting(REMOTE, None).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));

    store.clear_setting(scope, REMOTE).await?;
    let r = store.resolve_setting(REMOTE, Some(plain)).await?;
    assert_eq!((r.value, r.source), (json!("fork"), SettingSource::Global));
    Ok(())
}

#[tokio::test]
async fn worktree_settings_have_the_same_project_layer() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let default = WorktreeSettings::default();
    let (own, plain) = (
        repository(&store, "own").await?,
        repository(&store, "plain").await?,
    );
    let team = project(&store, "Team", &[own, plain]).await?;
    let scope = SettingsScope::Project(team);
    let patch = WorktreeSettingsPatch {
        branch_prefix: Patch::Set("team".to_owned()),
        ..dry_run(true)
    };
    store.set_worktree_settings(scope, patch).await?;
    store
        .set_worktree_settings(SettingsScope::Repository(own), dry_run(false))
        .await?;

    let r = store
        .resolve_worktree_settings(
            Some(own),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &default,
        )
        .await?;
    assert!(!r.settings.dry_run);
    assert_eq!(r.sources.dry_run, SettingSource::Repository);
    assert_eq!(r.settings.branch_prefix, "team/");
    assert_eq!(r.sources.branch_prefix, SettingSource::Project);
    let r = store
        .resolve_worktree_settings(
            Some(plain),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &default,
        )
        .await?;
    assert!(r.settings.dry_run);
    assert_eq!(r.sources.dry_run, SettingSource::Project);
    // The global scope and row are untouched, and a second write updates the project's one row.
    let r = store
        .resolve_worktree_settings(
            None,
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &default,
        )
        .await?;
    assert_eq!(r.settings, default);
    store.set_worktree_settings(scope, dry_run(false)).await?;
    let stored = store.worktree_overrides(scope).await?;
    assert_eq!(stored.dry_run, Some(false));
    assert_eq!(stored.branch_prefix.as_deref(), Some("team/"));

    let last = store.changes_after(0, 100).await?.pop().map(|e| e.change);
    assert_eq!(last, Some(Change::WorktreeSettingsChanged(scope)));

    store.reset_worktree_settings(scope).await?;
    let r = store
        .resolve_worktree_settings(
            Some(plain),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &default,
        )
        .await?;
    assert_eq!(r.settings, default);
    // The repository's own row is not the project's.
    let r = store
        .resolve_worktree_settings(
            Some(own),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &default,
        )
        .await?;
    assert_eq!(r.sources.dry_run, SettingSource::Repository);
    Ok(())
}

#[tokio::test]
async fn a_repository_in_two_projects_follows_the_first_by_name() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let shared = repository(&store, "shared").await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: shared,
            kind: CheckoutKind::Primary,
            path: "/w/shared".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = store
        .create_chat(NewChat {
            title: "work".to_owned(),
            driver: "claude".to_owned(),
            targets: vec![checkout.id],
            id: None,
            title_set_by_user: false,
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
        })
        .await?
        .id;
    // Made in the other order, and sorted ignoring case.
    let second = project(&store, "Beta", &[shared]).await?;
    let first = project(&store, "alpha", &[shared]).await?;
    for (id, name) in [(second, "beta"), (first, "alpha")] {
        let scope = SettingsScope::Project(id);
        store.set_setting(scope, REMOTE, &json!(name)).await?;
        store
            .update_project(
                id,
                ProjectPatch {
                    title_style: Patch::Set(name.to_owned()),
                    commit_instructions: Patch::Set(name.to_owned()),
                    ..ProjectPatch::default()
                },
            )
            .await?;
    }
    store
        .set_worktree_settings(SettingsScope::Project(second), dry_run(true))
        .await?;

    let mut expected = (first, "alpha", false);
    for renamed in [false, true] {
        if renamed {
            // The rule is by name, so a rename moves the repository to the other project.
            store
                .update_project(
                    first,
                    ProjectPatch {
                        name: Some("zeta".to_owned()),
                        ..ProjectPatch::default()
                    },
                )
                .await?;
            expected = (second, "beta", true);
        }
        let (project, name, dry) = expected;
        assert_eq!(store.project_of_repository(shared).await?, Some(project));
        assert_eq!(store.repositories_following(project).await?, [shared]);
        let r = store.resolve_setting(REMOTE, Some(shared)).await?;
        assert_eq!(r.value, json!(name));
        let r = store
            .resolve_worktree_settings(
                Some(shared),
                ot_store::domain::ProjectWorktreeDefaults::default(),
                &WorktreeSettings::default(),
            )
            .await?;
        assert_eq!(r.settings.dry_run, dry);
        let style = store.chat_title_style(chat).await?;
        assert_eq!(style.as_deref(), Some(name));
        let text = store.chat_commit_instructions(chat).await?;
        assert_eq!(text.as_deref(), Some(name));
        let text = store.repository_commit_instructions(shared).await?;
        assert_eq!(text.as_deref(), Some(name));
    }
    assert!(store.repositories_following(first).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn deleting_a_project_drops_its_settings_only() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let gone = project(&store, "Gone", &[repo]).await?;
    let kept = project(&store, "Kept", &[]).await?;
    for scope in [
        SettingsScope::Project(gone),
        SettingsScope::Project(kept),
        SettingsScope::Repository(repo),
    ] {
        store.set_setting(scope, REMOTE, &json!("x")).await?;
        store.set_worktree_settings(scope, dry_run(true)).await?;
    }
    let listed = store.settings_overrides().await?;
    assert_eq!(listed.projects.len(), 2);
    assert_eq!(listed.repositories.len(), 1);
    assert_eq!(listed.repositories[0].keys, [REMOTE]);
    assert!(listed.repositories[0].worktrees);

    store.delete_project(gone).await?;
    assert_eq!(
        store.settings_overrides().await?,
        SettingsOverrides {
            projects: vec![ProjectOverrides {
                project_id: kept,
                keys: vec![REMOTE],
                worktrees: true,
            }],
            repositories: listed.repositories,
        }
    );
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT (SELECT count(*) FROM settings) + (SELECT count(*) FROM worktree_settings)",
    )
    .fetch_one(store.pool())
    .await?;
    assert_eq!(rows, 4);
    let missing = store
        .set_setting(SettingsScope::Project(gone), REMOTE, &json!("x"))
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound("project"))));
    let missing = store
        .set_worktree_settings(SettingsScope::Project(gone), dry_run(true))
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound("project"))));
    Ok(())
}

#[tokio::test]
async fn global_only_and_repository_only_keys_are_refused_for_a_project() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let scope = SettingsScope::Project(project(&store, "Team", &[]).await?);
    for (key, value) in [
        (SettingKey::ForgeKind, json!("gitlab")),
        (SettingKey::ProjectHostWeights, json!({})),
        (SettingKey::RepositoriesLocation, json!("/srv/r")),
        (SettingKey::DevicesAgentsAllowed, json!(true)),
    ] {
        match store.set_setting(scope, key, &value).await {
            Err(StoreError::Invalid(message)) => {
                assert!(message.contains(key.as_str()), "{message}");
            }
            other => anyhow::bail!("{} was not refused: {other:?}", key.as_str()),
        }
    }
    assert!(store.list_settings(scope).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_new_threads_access_default_follows_the_project() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let key = SettingKey::ChatDefaultAccess;
    let (own, plain) = (
        repository(&store, "own").await?,
        repository(&store, "plain").await?,
    );
    let team = project(&store, "Team", &[own, plain]).await?;
    store
        .set_setting(SettingsScope::Global, key, &json!("auto"))
        .await?;
    store
        .set_setting(SettingsScope::Project(team), key, &json!("supervised"))
        .await?;
    store
        .set_setting(SettingsScope::Repository(own), key, &json!("fullAccess"))
        .await?;
    let defaults = store.access_defaults().await?;
    let mode = |id| defaults.resolve(&[id]).map(|(access, _)| access);
    assert_eq!(mode(own), Some(ChatAccess::FullAccess));
    assert_eq!(mode(plain), Some(ChatAccess::Supervised));
    assert_eq!(mode(RepositoryId::new_v7()), Some(ChatAccess::Auto));
    Ok(())
}

#[tokio::test]
async fn a_default_agent_follows_the_project_and_null_leaves_it_to_the_device() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let key = SettingKey::ChatDefaultAgent;
    let (own, plain, device) = (
        repository(&store, "own").await?,
        repository(&store, "plain").await?,
        repository(&store, "device").await?,
    );
    let team = project(&store, "Team", &[own, plain, device]).await?;
    let codex = json!({ "driver": "codex", "model": "gpt", "effort": "high" });
    match store.set_setting(SettingsScope::Global, key, &codex).await {
        Err(StoreError::Invalid(_)) => {}
        other => anyhow::bail!("a global default agent was not refused: {other:?}"),
    }
    store
        .set_setting(SettingsScope::Project(team), key, &codex)
        .await?;
    store
        .set_setting(
            SettingsScope::Repository(own),
            key,
            &json!({ "driver": "claude" }),
        )
        .await?;
    store
        .set_setting(SettingsScope::Repository(device), key, &json!(null))
        .await?;
    let defaults = store.agent_defaults().await?;
    let of = |id| {
        defaults
            .of(id)
            .map(|d| (d.agent.driver.clone(), d.from_project))
    };
    assert_eq!(of(own), Some(("claude".to_owned(), false)));
    assert_eq!(of(plain), Some(("codex".to_owned(), true)));
    assert_eq!(of(device), None);
    assert_eq!(of(RepositoryId::new_v7()), None);
    assert_eq!(
        defaults.of(plain).map(|d| d.agent.clone()),
        DefaultAgent::from_value(&codex)
    );
    Ok(())
}

#[tokio::test]
async fn an_inspection_shows_every_layer_and_agrees_with_what_applies() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (shared, other) = (
        repository(&store, "shared").await?,
        repository(&store, "other").await?,
    );
    let second = project(&store, "Beta", &[shared]).await?;
    let first = project(&store, "alpha", &[shared]).await?;
    let default = WorktreeSettings::default();
    let field = ScopedSetting::Worktree(WorktreeSettingField::DryRun);
    let repo = SettingsScope::Repository(shared);
    let chain = [repo, SettingsScope::Project(first), SettingsScope::Global];
    // From the default up, each layer takes over as it is set.
    for set in 0..=chain.len() {
        if let Some(at) = set.checked_sub(1) {
            let scope = chain[chain.len() - 1 - at];
            store
                .set_setting(scope, REMOTE, &json!(format!("r{set}")))
                .await?;
            store
                .set_worktree_settings(scope, dry_run(set % 2 == 1))
                .await?;
        }
        for scope in [repo, SettingsScope::Project(first), SettingsScope::Global] {
            let seen = store
                .inspect_setting(scope, ScopedSetting::Key(REMOTE), &default)
                .await?;
            let wins: Vec<_> = seen.layers.iter().filter(|l| l.in_effect).collect();
            assert_eq!(wins.len(), 1);
            let applies = store.resolve_setting_at(scope, REMOTE).await?;
            assert_eq!(
                (&wins[0].value, wins[0].source),
                (&applies.value, applies.source)
            );

            let seen = store
                .inspect_setting(scope, field.clone(), &default)
                .await?;
            let wins: Vec<_> = seen.layers.iter().filter(|l| l.in_effect).collect();
            let applies = store
                .resolve_worktree_settings_at(
                    scope,
                    ot_store::domain::ProjectWorktreeDefaults::default(),
                    &default,
                )
                .await?;
            assert_eq!(wins[0].value, json!(applies.settings.dry_run));
            assert_eq!(wins[0].source, applies.sources.dry_run);
        }
    }
    let seen = store
        .inspect_setting(repo, ScopedSetting::Key(REMOTE), &default)
        .await?;
    let values: Vec<_> = seen
        .layers
        .iter()
        .map(|l| (l.source, l.value.clone()))
        .collect();
    assert_eq!(
        values,
        [
            (SettingSource::Repository, json!("r3")),
            (SettingSource::Project, json!("r2")),
            (SettingSource::Global, json!("r1")),
            (SettingSource::Default, json!("origin")),
        ]
    );
    // The project that applies comes first, whatever order they were made in.
    assert_eq!(seen.projects, [first, second]);

    let lone = SettingsScope::Repository(other);
    let seen = store.inspect_setting(lone, field.clone(), &default).await?;
    assert!(seen.projects.is_empty());
    assert_eq!(seen.layers[1].scope, None, "in no project");
    let gone = SettingsScope::Repository(RepositoryId::new_v7());
    let refused = store.inspect_setting(gone, field.clone(), &default).await;
    assert!(matches!(refused, Err(StoreError::NotFound("repository"))));
    Ok(())
}

#[tokio::test]
async fn clearing_every_override_touches_that_setting_only() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let plain = repository(&store, "plain").await?;
    let team = project(&store, "Team", &[repo, plain]).await?;
    let draft = SettingKey::SourceControlDraft;
    let own = [
        SettingsScope::Project(team),
        SettingsScope::Repository(repo),
    ];
    for scope in [SettingsScope::Global, own[0], own[1]] {
        store.set_setting(scope, REMOTE, &json!("x")).await?;
        store.set_setting(scope, draft, &json!(false)).await?;
        let patch = WorktreeSettingsPatch {
            branch_prefix: Patch::Set("x/".to_owned()),
            ..dry_run(true)
        };
        store.set_worktree_settings(scope, patch).await?;
    }
    let before = store.changes_after(0, 1000).await?.len();

    let mut cleared = store
        .clear_setting_overrides(ScopedSetting::Key(REMOTE))
        .await?;
    cleared.sort_by_key(|scope| matches!(scope, SettingsScope::Repository(_)));
    assert_eq!(cleared, own);
    let field = ScopedSetting::Worktree(WorktreeSettingField::DryRun);
    assert_eq!(store.clear_setting_overrides(field.clone()).await?.len(), 2);
    for scope in own {
        assert_eq!(store.get_setting(scope, REMOTE).await?, None);
        assert_eq!(store.get_setting(scope, draft).await?, Some(json!(false)));
        let row = store.worktree_overrides(scope).await?;
        assert_eq!(
            (row.dry_run, row.branch_prefix.as_deref()),
            (None, Some("x/"))
        );
    }
    // The global values stay.
    let global = SettingsScope::Global;
    assert_eq!(store.get_setting(global, REMOTE).await?, Some(json!("x")));
    assert_eq!(store.worktree_overrides(global).await?.dry_run, Some(true));
    // Open apps hear of each worktree row that changed.
    let changes: Vec<_> = store
        .changes_after(0, 1000)
        .await?
        .into_iter()
        .skip(before)
        .map(|e| e.change)
        .collect();
    assert_eq!(changes.len(), 2);
    for scope in own {
        assert!(changes.contains(&Change::WorktreeSettingsChanged(scope)));
    }
    // A second time there is nothing left.
    assert!(
        store
            .clear_setting_overrides(field.clone())
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn each_agent_is_switched_apart_from_the_others_in_every_scope() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (own, plain, outside) = (
        repository(&store, "own").await?,
        repository(&store, "plain").await?,
        repository(&store, "outside").await?,
    );
    let team = project(&store, "Team", &[own, plain]).await?;
    // Later by name, so its switches reach neither.
    let other = project(&store, "Zebra", &[own]).await?;
    let key = SettingKey::AgentsEnabled;
    for (scope, value) in [
        (SettingsScope::Global, json!({"codex": false})),
        (
            SettingsScope::Project(team),
            json!({"codex": true, "claude": false}),
        ),
        (SettingsScope::Project(other), json!({"grok": false})),
        (SettingsScope::Repository(own), json!({"claude": true})),
    ] {
        store.set_setting(scope, key, &value).await?;
    }

    let off = async |driver: &str, repositories: &[RepositoryId]| -> anyhow::Result<_> {
        let off = store.agent_off(driver, repositories).await?;
        Ok(off.map(|off| off.reason(driver)))
    };
    let project_off = Some("claude is turned off for the project Team".to_owned());
    let global_off = Some("codex is turned off for all repositories".to_owned());
    assert_eq!(off("claude", &[plain]).await?, project_off);
    assert_eq!(off("claude", &[own]).await?, None, "its own switch wins");
    assert_eq!(off("claude", &[outside]).await?, None);
    assert_eq!(
        off("codex", &[plain]).await?,
        None,
        "its project turns it on"
    );
    assert_eq!(off("codex", &[outside]).await?, global_off);
    assert_eq!(
        off("codex", &[]).await?,
        global_off,
        "work in no repository"
    );
    assert_eq!(off("grok", &[own]).await?, None);
    assert_eq!(off("claude", &[own, plain]).await?, project_off);

    // One agent is inspected and reset without the others.
    let claude = ScopedSetting::Agent("claude".to_owned());
    let scope = SettingsScope::Repository(plain);
    let defaults = WorktreeSettings::default();
    let seen = store
        .inspect_setting(scope, claude.clone(), &defaults)
        .await?;
    let drawn: Vec<_> = seen.layers.iter().map(|l| (l.is_set, &l.value)).collect();
    assert_eq!(
        drawn,
        [
            (false, &json!(null)),
            (true, &json!(false)),
            (false, &json!(null)),
            (true, &json!(true)),
        ]
    );
    assert_eq!(store.clear_setting_overrides(claude).await?.len(), 2);
    let left = store.list_settings(SettingsScope::Project(team)).await?;
    assert_eq!(left, [(key, json!({"codex": true}))]);
    let left = store.list_settings(SettingsScope::Repository(own)).await?;
    assert!(left.is_empty(), "nothing is left to store: {left:?}");
    Ok(())
}

#[tokio::test]
async fn a_value_that_is_not_a_map_of_switches_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    for value in [
        json!(["codex"]),
        json!({"codex": "off"}),
        json!({" ": true}),
    ] {
        let refused = store
            .set_setting(SettingsScope::Global, SettingKey::AgentsEnabled, &value)
            .await;
        assert!(matches!(refused, Err(StoreError::Invalid(_))), "{value}");
    }
    Ok(())
}
