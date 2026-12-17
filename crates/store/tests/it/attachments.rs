//! The `attachments` table (migration 0078): an image is unreferenced until a turn sends it, only
//! unreferenced old ones are offered to the cleanup pass, and removing the turn unreferences it.

use ot_api::domain::{
    Attachment, AttachmentId, AttachmentMime, ChatAccess, ChatTurnId, NewChat, NewChatTurn,
    UnixMillis,
};
use ot_store::{Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn upload(store: &Store, created_at: i64) -> anyhow::Result<Attachment> {
    let attachment = Attachment {
        id: AttachmentId::new_v7(),
        mime: AttachmentMime::Png,
        byte_size: 12,
        file_name: "a.png".to_owned(),
        created_at: UnixMillis(created_at),
        turn_id: None,
    };
    store
        .insert_attachment(&attachment, &format!("/a/{}.png", attachment.id))
        .await?;
    Ok(attachment)
}

async fn turn(store: &Store) -> anyhow::Result<(ot_api::domain::ChatId, ChatTurnId)> {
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
            prompt: "look".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    Ok((chat.id, turn.id))
}

async fn unreferenced(store: &Store, before: i64) -> anyhow::Result<Vec<AttachmentId>> {
    Ok(store
        .unreferenced_attachments(UnixMillis(before), 100)
        .await?
        .into_iter()
        .map(|stored| stored.attachment.id)
        .collect())
}

#[tokio::test]
async fn only_old_unsent_images_are_offered_for_cleanup() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let old = upload(&store, 1_000).await?;
    let sent = upload(&store, 1_000).await?;
    let fresh = upload(&store, 5_000).await?;
    let (_chat, turn_id) = turn(&store).await?;
    store.attach_to_turn(&[sent.id], turn_id).await?;

    let stored = store
        .get_attachment(sent.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(stored.attachment.turn_id, Some(turn_id));
    assert_eq!(stored.path, format!("/a/{}.png", sent.id));

    assert_eq!(unreferenced(&store, 2_000).await?, [old.id]);
    assert_eq!(unreferenced(&store, 6_000).await?, [old.id, fresh.id]);

    // A sent image is never deleted by the cleanup, even if it is asked to.
    assert!(!store.delete_unreferenced_attachment(sent.id).await?);
    assert!(store.delete_unreferenced_attachment(old.id).await?);
    assert!(store.get_attachment(old.id).await?.is_none());
    assert!(!store.delete_unreferenced_attachment(old.id).await?);

    // Removing the turn (a queued one here) unreferences the image again.
    store.remove_queued_turn(turn_id).await?;
    assert_eq!(unreferenced(&store, 6_000).await?, [sent.id, fresh.id]);
    Ok(())
}

#[tokio::test]
async fn attaching_to_a_missing_turn_or_image_changes_nothing() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let image = upload(&store, 1_000).await?;
    let missing_turn = store
        .attach_to_turn(&[image.id], ChatTurnId::new_v7())
        .await;
    assert!(matches!(missing_turn, Err(StoreError::NotFound(_))));

    let (_chat, turn_id) = turn(&store).await?;
    let missing_image = store
        .attach_to_turn(&[image.id, AttachmentId::new_v7()], turn_id)
        .await;
    assert!(matches!(missing_image, Err(StoreError::NotFound(_))));
    assert_eq!(unreferenced(&store, 2_000).await?, [image.id]);
    Ok(())
}

#[tokio::test]
async fn a_text_attachment_is_stored_and_read_back() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let attachment = Attachment {
        id: AttachmentId::new_v7(),
        mime: AttachmentMime::Text,
        byte_size: 5,
        file_name: "notes.txt".to_owned(),
        created_at: UnixMillis(1),
        turn_id: None,
    };
    store.insert_attachment(&attachment, "/a/notes.txt").await?;
    let stored = store.get_attachment(attachment.id).await?;
    assert_eq!(stored.map(|s| s.attachment), Some(attachment));
    Ok(())
}
