//! Worktree settings (OT plan 4ae66d2c) against a real SQLite file: precedence, NULL meaning inherit,
//! rejected input, change events, and the `managed` backfill of migration 0021.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{
    BranchNaming, CheckoutKind, InactiveDays, NewCheckout, NewRepository, Patch,
    ProjectWorktreeDefaults, Repository, SettingSource, SettingsScope, Submodules,
    WorktreeSettings, WorktreeSettingsPatch,
};
use ot_store::{Change, Store, StoreError};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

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

#[tokio::test]
async fn a_repository_overrides_global_which_overrides_the_default() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    let default = WorktreeSettings::default();

    let none = store
        .resolve_worktree_settings(Some(repo.id), ProjectWorktreeDefaults::default(), &default)
        .await?;
    assert_eq!(none.settings, default);
    assert_eq!(none.sources.branch_prefix, SettingSource::Default);

    store
        .set_worktree_settings(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set("team".to_owned()),
                submodules: Patch::Set(Submodules::Top),
                inactive_days: Patch::Set(InactiveDays::Days(30)),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    store
        .set_worktree_settings(
            SettingsScope::Repository(repo.id),
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set("mine/".to_owned()),
                inactive_days: Patch::Set(InactiveDays::Off),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;

    let resolved = store
        .resolve_worktree_settings(Some(repo.id), ProjectWorktreeDefaults::default(), &default)
        .await?;
    assert_eq!(resolved.settings.branch_prefix, "mine/");
    assert_eq!(resolved.sources.branch_prefix, SettingSource::Repository);
    assert_eq!(resolved.settings.inactive_days, None);
    assert_eq!(resolved.sources.inactive_days, SettingSource::Repository);
    // Left NULL on the repository: the global value applies.
    assert_eq!(resolved.settings.submodules, Submodules::Top);
    assert_eq!(resolved.sources.submodules, SettingSource::Global);
    // Set nowhere: the default.
    assert_eq!(resolved.sources.location, SettingSource::Default);

    // A repository without a row follows the global row; the global scope resolves alone.
    let follows = store
        .resolve_worktree_settings(Some(other.id), ProjectWorktreeDefaults::default(), &default)
        .await?;
    assert_eq!(
        follows.settings.branch_prefix, "team/",
        "prefix was normalized"
    );
    assert_eq!(follows.settings.inactive_days, Some(30));
    let global = store
        .resolve_worktree_settings(None, ProjectWorktreeDefaults::default(), &default)
        .await?;
    assert_eq!(global.sources.branch_prefix, SettingSource::Global);

    // Clearing a field inherits again, and an empty prefix is a value, not an inherit.
    let stored = store
        .set_worktree_settings(
            SettingsScope::Repository(repo.id),
            WorktreeSettingsPatch {
                branch_prefix: Patch::Set(String::new()),
                inactive_days: Patch::Clear,
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(stored.branch_prefix.as_deref(), Some(""));
    assert_eq!(stored.inactive_days, None);
    assert_eq!(stored.submodules, None);
    let resolved = store
        .resolve_worktree_settings(Some(repo.id), ProjectWorktreeDefaults::default(), &default)
        .await?;
    assert_eq!(resolved.settings.branch_prefix, "");
    assert_eq!(resolved.settings.inactive_days, Some(30));
    assert_eq!(resolved.sources.inactive_days, SettingSource::Global);

    // The flag replaces the built-in default, never a stored value.
    store
        .set_worktree_settings(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                location: Patch::Set("/saved".to_owned()),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    let flagged = WorktreeSettings::built_in("/flag");
    let global = store
        .resolve_worktree_settings(None, ProjectWorktreeDefaults::default(), &flagged)
        .await?;
    assert_eq!(global.settings.location.as_deref(), Some("/saved"));
    assert_eq!(global.settings.branch_naming, BranchNaming::Generated);

    // Both naming modes are stored (the CHECK takes `generated` since OT plan f2995bf7).
    for naming in BranchNaming::ALL {
        let stored = store
            .set_worktree_settings(
                SettingsScope::Repository(repo.id),
                WorktreeSettingsPatch {
                    branch_naming: Patch::Set(naming),
                    ..WorktreeSettingsPatch::default()
                },
            )
            .await?;
        assert_eq!(stored.branch_naming, Some(naming));
        let resolved = store
            .resolve_worktree_settings(Some(repo.id), ProjectWorktreeDefaults::default(), &default)
            .await?;
        assert_eq!(resolved.settings.branch_naming, naming);
    }

    // Reset: the repository goes back to the global values, then global to the defaults.
    store
        .reset_worktree_settings(SettingsScope::Repository(repo.id))
        .await?;
    assert_eq!(
        store
            .worktree_overrides(SettingsScope::Repository(repo.id))
            .await?,
        Default::default()
    );
    store.reset_worktree_settings(SettingsScope::Global).await?;
    let back = store
        .resolve_worktree_settings(Some(repo.id), ProjectWorktreeDefaults::default(), &flagged)
        .await?;
    assert_eq!(back.settings, flagged);
    Ok(())
}

#[tokio::test]
async fn invalid_input_is_refused_and_nothing_is_written() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let before = store.latest_event_id().await?;
    for patch in [
        WorktreeSettingsPatch {
            location: Patch::Set("relative/dir".to_owned()),
            ..WorktreeSettingsPatch::default()
        },
        WorktreeSettingsPatch {
            branch_prefix: Patch::Set("bad prefix".to_owned()),
            ..WorktreeSettingsPatch::default()
        },
        WorktreeSettingsPatch {
            inactive_days: Patch::Set(InactiveDays::Days(0)),
            ..WorktreeSettingsPatch::default()
        },
    ] {
        let err = store
            .set_worktree_settings(SettingsScope::Repository(repo.id), patch)
            .await
            .expect_err("invalid");
        assert!(matches!(err, StoreError::Invalid(_)), "{err:?}");
    }
    assert_eq!(
        store
            .worktree_overrides(SettingsScope::Repository(repo.id))
            .await?,
        Default::default()
    );
    assert_eq!(store.latest_event_id().await?, before, "no event either");

    let missing = ot_api::domain::RepositoryId::new_v7();
    assert!(matches!(
        store
            .set_worktree_settings(
                SettingsScope::Repository(missing),
                WorktreeSettingsPatch::default()
            )
            .await,
        Err(StoreError::NotFound("repository"))
    ));
    Ok(())
}

#[tokio::test]
async fn every_change_is_a_durable_event_and_a_delete_takes_the_row_along() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let cursor = store.latest_event_id().await?;
    store
        .set_worktree_settings(SettingsScope::Global, WorktreeSettingsPatch::default())
        .await?;
    store
        .set_worktree_settings(
            SettingsScope::Repository(repo.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    store
        .reset_worktree_settings(SettingsScope::Repository(repo.id))
        .await?;
    let seen: Vec<Change> = store
        .changes_after(cursor, 10)
        .await?
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(
        seen,
        [
            Change::WorktreeSettingsChanged(SettingsScope::Global),
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repo.id)),
            Change::WorktreeSettingsChanged(SettingsScope::Repository(repo.id)),
        ]
    );

    store
        .set_worktree_settings(
            SettingsScope::Repository(repo.id),
            WorktreeSettingsPatch {
                dry_run: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    store.delete_repository(repo.id).await?;
    let rows = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM worktree_settings WHERE repository_id IS NOT NULL",
    )
    .fetch_one(store.pool())
    .await?;
    assert_eq!(rows, 0, "ON DELETE CASCADE");
    Ok(())
}

#[tokio::test]
async fn the_database_allows_one_global_row_and_one_per_repository() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let insert = |repository: Option<String>| {
        let pool = store.pool().clone();
        async move {
            sqlx::query("INSERT INTO worktree_settings (repository_id, updated_at) VALUES (?1, 1)")
                .bind(repository)
                .execute(&pool)
                .await
        }
    };
    insert(None).await?;
    assert!(insert(None).await.is_err(), "a second global row");
    insert(Some(repo.id.to_string())).await?;
    assert!(insert(Some(repo.id.to_string())).await.is_err());
    assert!(
        sqlx::query("INSERT INTO worktree_settings (repository_id, submodules, updated_at) VALUES (NULL, 'deep', 1)")
            .execute(store.pool())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn registering_keeps_a_managed_checkout_managed() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let new = |managed| NewCheckout {
        repository_id: repo.id,
        kind: CheckoutKind::Worktree,
        path: "/w/api-ot".to_owned(),
        branch: None,
        display_name: None,
        foreign_skill_injection_enabled: false,
        managed,
    };
    assert!(store.register_checkout(new(true)).await?.managed);
    assert!(store.register_checkout(new(false)).await?.managed);
    Ok(())
}

#[tokio::test]
async fn the_migration_marks_worktrees_a_run_points_at_as_managed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(20, &pool).await?;

    let id = |n: u8| format!("00000000-0000-0000-0000-{n:012}");
    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'r', 1, 1)",
    )
    .bind(id(1))
    .execute(&pool)
    .await?;
    // 10: a worktree a run uses; 11: a worktree nobody uses; 12: a primary a run uses.
    for (n, kind) in [(10, "worktree"), (11, "worktree"), (12, "primary")] {
        sqlx::query(
            "INSERT INTO repository_checkouts
                 (id, repository_id, kind, path, display_name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'c', 1, 1)",
        )
        .bind(id(n))
        .bind(id(1))
        .bind(kind)
        .bind(format!("/w/{n}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query("INSERT INTO plans (id, title, author, category, created_at, updated_at) VALUES (?1, 'p', 'a', 'c', 1, 1)")
        .bind(id(2))
        .execute(&pool)
        .await?;
    for (n, checkout) in [(20, 10), (21, 12)] {
        sqlx::query("INSERT INTO plan_runs (id, plan_id, driver, checkout_id, created_at, updated_at) VALUES (?1, ?2, 'stub', ?3, 1, 1)")
            .bind(id(n))
            .bind(id(2))
            .bind(id(checkout))
            .execute(&pool)
            .await?;
    }

    migrator.run(&pool).await?;
    let managed: Vec<(String, i64)> =
        sqlx::query_as("SELECT path, managed FROM repository_checkouts ORDER BY path")
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        managed,
        [
            ("/w/10".to_owned(), 1),
            ("/w/11".to_owned(), 0),
            ("/w/12".to_owned(), 0),
        ]
    );
    Ok(())
}
