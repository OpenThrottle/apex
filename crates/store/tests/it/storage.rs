//! `Store::storage_usage` and `Store::reclaim`: deleted rows leave free pages that Reclaim gives
//! back, and it refuses while a turn is running.

use ot_api::domain::{
    Attachment, AttachmentId, AttachmentMime, ChatAccess, NewChat, NewChatTurn, UnixMillis,
};
use ot_store::{RECLAIM_BUSY, Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

#[tokio::test]
async fn reclaim_shrinks_a_database_with_deleted_rows() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut ids = Vec::new();
    for _ in 0..300 {
        let attachment = Attachment {
            id: AttachmentId::new_v7(),
            mime: AttachmentMime::Png,
            byte_size: 10,
            file_name: "a.png".to_owned(),
            created_at: UnixMillis(1),
            turn_id: None,
        };
        store
            .insert_attachment(&attachment, &format!("/{}", "x".repeat(4000)))
            .await?;
        ids.push(attachment.id);
    }
    for id in ids {
        assert!(store.delete_unreferenced_attachment(id).await?);
    }
    let usage = store.storage_usage().await?;
    assert!(usage.database_bytes > 0);
    assert!(usage.free_bytes > 0, "{usage:?}");

    let done = store.reclaim().await?;
    assert!(done.bytes_after < done.bytes_before, "{done:?}");
    assert!(done.freed() > 0);
    assert_eq!(store.storage_usage().await?.free_bytes, 0);
    Ok(())
}

#[tokio::test]
async fn reclaim_refuses_while_a_turn_is_running() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let turn = store
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(turn.id).await?;
    match store.reclaim().await {
        Err(StoreError::Invalid(why)) => assert_eq!(why, RECLAIM_BUSY),
        other => anyhow::bail!("expected a refusal, got {other:?}"),
    }
    Ok(())
}
