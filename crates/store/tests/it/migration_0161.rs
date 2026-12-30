//! Migration 0161 adds the project layer (OT plan 01a2bf4f): `worktree_settings` is rebuilt with a
//! `project_id`, and every settings row that was there before resolves as it did.

use std::path::Path;
use std::str::FromStr;

use ot_api::domain::{
    InactiveDays, SettingKey, SettingSource, SettingsScope, Submodules, WorktreeOverrides,
    WorktreeSettings,
};
use ot_store::Store;
use serde_json::json;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPO: &str = "01a2bf4f-0000-7000-8000-0000000000a1";
const PROJECT: &str = "01a2bf4f-0000-7000-8000-0000000000b1";

#[tokio::test]
async fn existing_settings_survive_and_resolve_as_before() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("t.db");
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(160, &pool).await?;
    for sql in [
        format!(
            "INSERT INTO repositories (id, name, created_at, updated_at) VALUES ('{REPO}', 'api', 1, 1)"
        ),
        format!(
            "INSERT INTO projects (id, name, color, created_at, updated_at)
             VALUES ('{PROJECT}', 'Team', '#112233', 1, 1)"
        ),
        format!(
            "INSERT INTO project_repositories (project_id, repository_id, created_at)
             VALUES ('{PROJECT}', '{REPO}', 1)"
        ),
        format!(
            "INSERT INTO settings (scope, key, value_json, updated_at) VALUES
                 ('global', 'sourceControl.remote', '\"fork\"', 1),
                 ('{REPO}', 'sourceControl.draft', 'false', 1)"
        ),
        "INSERT INTO worktree_settings
             (id, repository_id, location, start_from_remote, submodules, branch_naming,
              branch_prefix, delete_with_deleted, delete_merged, inactive_days,
              delete_merged_branches, dry_run, updated_at)
         VALUES (3, NULL, '/wt', 0, 'top', 'generated', 'team/', 1, 1, 14, 1, 0, 5)"
            .to_owned(),
        format!(
            "INSERT INTO worktree_settings (id, repository_id, inactive_days, updated_at)
             VALUES (7, '{REPO}', 0, 6)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
    }
    migrator.run(&pool).await?;
    let kept: Vec<(i64, Option<String>, Option<String>, i64)> = sqlx::query_as(
        "SELECT id, repository_id, project_id, updated_at FROM worktree_settings ORDER BY id",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        kept,
        [(3, None, None, 5), (7, Some(REPO.to_owned()), None, 6)]
    );
    let seq: i64 =
        sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'worktree_settings'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(seq, 7);

    // The new column's rules: one row per project, never both ids, still one global row.
    let insert = |repository: Option<&'static str>, project: Option<&'static str>| {
        sqlx::query(
            "INSERT INTO worktree_settings (repository_id, project_id, updated_at)
             VALUES (?1, ?2, 1)",
        )
        .bind(repository)
        .bind(project)
        .execute(&pool)
    };
    assert!(insert(None, None).await.is_err());
    assert!(insert(Some(REPO), Some(PROJECT)).await.is_err());
    insert(None, Some(PROJECT)).await?;
    assert!(insert(None, Some(PROJECT)).await.is_err());
    sqlx::query("DELETE FROM worktree_settings WHERE project_id IS NOT NULL")
        .execute(&pool)
        .await?;
    pool.close().await;

    let store = Store::open(&path).await?;
    let repo = REPO.parse()?;
    let remote = store
        .resolve_setting(SettingKey::SourceControlRemote, Some(repo))
        .await?;
    assert_eq!(
        (remote.value, remote.source),
        (json!("fork"), SettingSource::Global)
    );
    let draft = store
        .resolve_setting(SettingKey::SourceControlDraft, Some(repo))
        .await?;
    assert_eq!(
        (draft.value, draft.source),
        (json!(false), SettingSource::Repository)
    );
    let base = store
        .resolve_setting(SettingKey::SourceControlBaseBranch, Some(repo))
        .await?;
    assert_eq!(base.source, SettingSource::Default);

    let global = store.worktree_overrides(SettingsScope::Global).await?;
    assert_eq!(global.location.as_deref(), Some("/wt"));
    assert_eq!(global.submodules, Some(Submodules::Top));
    assert_eq!(global.inactive_days, Some(InactiveDays::Days(14)));
    assert_eq!(global.start_from_remote, Some(false));
    assert_eq!(
        store
            .worktree_overrides(SettingsScope::Repository(repo))
            .await?,
        WorktreeOverrides {
            inactive_days: Some(InactiveDays::Off),
            ..WorktreeOverrides::default()
        }
    );
    let r = store
        .resolve_worktree_settings(
            Some(repo),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &WorktreeSettings::default(),
        )
        .await?;
    assert_eq!(r.settings.inactive_days, None);
    assert_eq!(r.sources.inactive_days, SettingSource::Repository);
    assert_eq!(r.settings.branch_prefix, "team/");
    assert_eq!(r.sources.branch_prefix, SettingSource::Global);
    Ok(())
}
