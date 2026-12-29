//! Migration 0163 rebuilds `worktree_settings` for two more branch naming modes and their
//! instructions (OT plan 01a2bf4f): every row, a project's too, is kept.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use ot_store::domain::{
    BranchNaming, Patch, SettingsScope, WorktreeOverrides, WorktreeSettingsPatch,
};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPO: &str = "01a2bf4f-0000-7000-8000-0000000000a1";
const PROJECT: &str = "01a2bf4f-0000-7000-8000-0000000000b1";

#[tokio::test]
async fn existing_rows_survive_and_the_new_modes_are_stored() -> anyhow::Result<()> {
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
    migrator.run_to(162, &pool).await?;
    for sql in [
        format!(
            "INSERT INTO repositories (id, name, created_at, updated_at) VALUES ('{REPO}', 'api', 1, 1)"
        ),
        format!(
            "INSERT INTO projects (id, name, color, created_at, updated_at)
             VALUES ('{PROJECT}', 'Team', '#112233', 1, 1)"
        ),
        "INSERT INTO worktree_settings (id, branch_naming, branch_prefix, updated_at)
         VALUES (3, 'staticPrefix', 'team/', 5)"
            .to_owned(),
        format!(
            "INSERT INTO worktree_settings (id, project_id, branch_naming, updated_at)
             VALUES (4, '{PROJECT}', 'generated', 6)"
        ),
        format!(
            "INSERT INTO worktree_settings (id, repository_id, dry_run, updated_at)
             VALUES (7, '{REPO}', 1, 7)"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
    }
    migrator.run(&pool).await?;
    let seq: i64 =
        sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'worktree_settings'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(seq, 7);
    pool.close().await;

    let store = Store::open(&path).await?;
    let project = SettingsScope::Project(PROJECT.parse()?);
    let repository = SettingsScope::Repository(REPO.parse()?);
    let global = store.worktree_overrides(SettingsScope::Global).await?;
    assert_eq!(global.branch_naming, Some(BranchNaming::StaticPrefix));
    assert_eq!(global.branch_prefix.as_deref(), Some("team/"));
    assert_eq!(global.branch_instructions, None);
    assert_eq!(
        store.worktree_overrides(project).await?.branch_naming,
        Some(BranchNaming::Generated)
    );
    assert_eq!(
        store.worktree_overrides(repository).await?,
        WorktreeOverrides {
            dry_run: Some(true),
            ..WorktreeOverrides::default()
        }
    );
    for mode in BranchNaming::ALL {
        let patch = WorktreeSettingsPatch {
            branch_naming: Patch::Set(mode),
            branch_instructions: Patch::Set("é".repeat(500)),
            ..WorktreeSettingsPatch::default()
        };
        store.set_worktree_settings(project, patch).await?;
        let stored = store.worktree_overrides(project).await?;
        assert_eq!(stored.branch_naming, Some(mode));
        assert_eq!(stored.branch_instructions, Some("é".repeat(500)));
    }
    Ok(())
}
