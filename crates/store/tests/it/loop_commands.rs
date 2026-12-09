//! A repository's loop commands setting and the approvals of its committed file's lists, against a
//! real SQLite file: set, replace, clear, validation, approve, withdraw, and the repository's
//! delete taking both.

use ot_api::domain::{
    LoopCommandList, LoopCommandsSetting, LoopListKind, NewRepository, Repository, RepositoryId,
};
use ot_store::{Store, StoreError};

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

fn list(commands: &[&str], timeout_minutes: Option<u32>) -> Option<LoopCommandList> {
    Some(LoopCommandList {
        commands: commands.iter().map(|c| (*c).to_owned()).collect(),
        timeout_minutes,
    })
}

#[tokio::test]
async fn the_setting_is_set_replaced_cleared_and_validated() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    let other = repository(&store, "web").await?;
    assert_eq!(
        store.loop_commands_setting(repo.id).await?,
        LoopCommandsSetting::default()
    );

    let stored = store
        .set_loop_commands_setting(
            repo.id,
            LoopCommandsSetting {
                setup: list(&["pnpm i", "", "  "], Some(10)),
                validation: list(&["pnpm test"], None),
                final_validation: list(&[" "], None),
            },
        )
        .await?;
    assert_eq!(stored.setup, list(&["pnpm i"], Some(10)));
    assert_eq!(stored.final_validation, None);
    assert_eq!(store.loop_commands_setting(repo.id).await?, stored);
    // Another repository is untouched.
    assert_eq!(
        store.loop_commands_setting(other.id).await?,
        LoopCommandsSetting::default()
    );

    // A set replaces the whole setting.
    let replaced = store
        .set_loop_commands_setting(
            repo.id,
            LoopCommandsSetting {
                final_validation: list(&["cargo xtask ci"], Some(90)),
                ..LoopCommandsSetting::default()
            },
        )
        .await?;
    assert_eq!(store.loop_commands_setting(repo.id).await?, replaced);
    assert_eq!(replaced.setup, None);

    // A timeout of 0 is refused and changes nothing.
    let zero = store
        .set_loop_commands_setting(
            repo.id,
            LoopCommandsSetting {
                setup: list(&["x"], Some(0)),
                ..LoopCommandsSetting::default()
            },
        )
        .await;
    assert!(matches!(zero, Err(StoreError::Invalid(_))));
    assert_eq!(store.loop_commands_setting(repo.id).await?, replaced);

    store
        .set_loop_commands_setting(repo.id, LoopCommandsSetting::default())
        .await?;
    assert_eq!(
        store.loop_commands_setting(repo.id).await?,
        LoopCommandsSetting::default()
    );

    let missing = store
        .set_loop_commands_setting(RepositoryId::new_v7(), LoopCommandsSetting::default())
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
    Ok(())
}

#[tokio::test]
async fn an_approval_is_one_per_list_and_does_not_touch_the_worktree_ones() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    assert!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Setup)
            .await?
            .is_none()
    );

    store
        .approve_loop_list(repo.id, LoopListKind::Setup, "h1", "a\nb")
        .await?;
    store
        .approve_loop_list(repo.id, LoopListKind::Final, "h3", "c")
        .await?;
    store
        .approve_loop_list(repo.id, LoopListKind::Setup, "h2", "a\nb\nc")
        .await?;
    assert_eq!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Setup)
            .await?
            .as_deref(),
        Some("h2")
    );
    assert_eq!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Validation)
            .await?,
        None
    );
    // The worktree command approvals neither list nor choke on the loop kinds.
    assert!(store.worktree_command_approvals(repo.id).await?.is_empty());

    store
        .withdraw_loop_list(repo.id, LoopListKind::Setup)
        .await?;
    store
        .withdraw_loop_list(repo.id, LoopListKind::Setup)
        .await?;
    assert_eq!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Setup)
            .await?,
        None
    );
    assert_eq!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Final)
            .await?
            .as_deref(),
        Some("h3")
    );

    let missing = store
        .approve_loop_list(RepositoryId::new_v7(), LoopListKind::Setup, "h", "x")
        .await;
    assert!(matches!(missing, Err(StoreError::NotFound(_))));
    Ok(())
}

#[tokio::test]
async fn deleting_the_repository_removes_the_setting_and_the_approvals() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let repo = repository(&store, "api").await?;
    store
        .set_loop_commands_setting(
            repo.id,
            LoopCommandsSetting {
                setup: list(&["make"], None),
                ..LoopCommandsSetting::default()
            },
        )
        .await?;
    store
        .approve_loop_list(repo.id, LoopListKind::Validation, "h", "make test")
        .await?;
    store.delete_repository(repo.id).await?;
    assert_eq!(
        store.loop_commands_setting(repo.id).await?,
        LoopCommandsSetting::default()
    );
    assert_eq!(
        store
            .loop_list_approved_hash(repo.id, LoopListKind::Validation)
            .await?,
        None
    );
    Ok(())
}
