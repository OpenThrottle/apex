//! Migration 0049 replaces `chats.pr_url` with `chat_pull_requests` (OT plan a2a61f62): a chat's
//! pull request moves to the repository of its first target checkout, and one whose first target
//! is gone is dropped.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const REPOSITORY: &str = "01a2a61f-0000-7000-8000-000000000001";
const CHECKOUT: &str = "01a2a61f-0000-7000-8000-0000000000c1";
const SECOND_CHECKOUT: &str = "01a2a61f-0000-7000-8000-0000000000c2";
const GONE: &str = "01a2a61f-0000-7000-8000-0000000000ff";

#[tokio::test]
async fn a_chats_pr_url_moves_to_its_first_targets_repository() -> anyhow::Result<()> {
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
    migrator.run_to(48, &pool).await?;

    sqlx::query(
        "INSERT INTO repositories (id, name, created_at, updated_at) VALUES (?1, 'app', 1, 1)",
    )
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    for (id, folder) in [(CHECKOUT, "/w/app"), (SECOND_CHECKOUT, "/w/app-wt")] {
        let kind = if id == CHECKOUT {
            "primary"
        } else {
            "worktree"
        };
        sqlx::query(
            "INSERT INTO repository_checkouts (id, repository_id, kind, path, display_name, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'app', 1, 1)",
        )
        .bind(id)
        .bind(REPOSITORY)
        .bind(kind)
        .bind(folder)
        .execute(&pool)
        .await?;
    }
    // (chat id, targets, pr_url)
    let chats = [
        (
            "01a2a61f-0000-7000-8000-00000000a001",
            format!(r#"["{SECOND_CHECKOUT}","{CHECKOUT}"]"#),
            Some("https://github.com/acme/app/pull/7"),
        ),
        (
            "01a2a61f-0000-7000-8000-00000000a002",
            format!(r#"["{GONE}"]"#),
            Some("https://github.com/acme/app/pull/8"),
        ),
        (
            "01a2a61f-0000-7000-8000-00000000a003",
            "[]".to_owned(),
            Some("https://github.com/acme/app/pull/9"),
        ),
        (
            "01a2a61f-0000-7000-8000-00000000a004",
            format!(r#"["{CHECKOUT}"]"#),
            None,
        ),
    ];
    for (id, targets, pr_url) in &chats {
        sqlx::query(
            "INSERT INTO chats (id, title, driver, access, targets, pr_url, created_at, updated_at)
             VALUES (?1, 'c', 'claude', 'supervised', ?2, ?3, 5, 5)",
        )
        .bind(id)
        .bind(targets)
        .bind(pr_url)
        .execute(&pool)
        .await?;
    }
    pool.close().await;

    let store = Store::open(&path).await?;
    let first = "01a2a61f-0000-7000-8000-00000000a001".parse()?;
    let chat = store
        .get_chat(first)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(chat.pull_requests.len(), 1);
    assert_eq!(
        chat.first_pull_request_url(),
        Some("https://github.com/acme/app/pull/7")
    );
    assert_eq!(chat.pull_requests[0].repository_id, REPOSITORY.parse()?);
    assert_eq!(chat.pull_requests[0].number, None);

    for skipped in [
        "01a2a61f-0000-7000-8000-00000000a002",
        "01a2a61f-0000-7000-8000-00000000a003",
        "01a2a61f-0000-7000-8000-00000000a004",
    ] {
        let chat = store
            .get_chat(skipped.parse()?)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?;
        assert!(chat.pull_requests.is_empty(), "{skipped}");
    }
    Ok(())
}
