//! Composer drafts (plan 01a29437): kept across a restart, and their attachments kept from the
//! cleanup of unsent ones.

use std::time::Duration;

use ot_api::domain::{Attachment, RepositoryId};
use ot_api::{
    Base64Bytes, ComposerDraft, ComposerDraftItem, ComposerDraftTarget, ComposerStashContent,
    DraftMarkup, DraftMarkupEntry, MAX_COMPOSER_STASHES, Mark, MarkColor, MarkShape,
    OtApiServer as _,
};
use ot_service::{Config, Service};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1];

async fn open(dir: &std::path::Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        attachment_max_age: Duration::ZERO,
        ..Config::default()
    };
    let service = Service::open(&dir.join("otd.db"), config).await?;
    let location = dir.join("attachments").display().to_string();
    service
        .store()
        .set_setting(
            ot_api::domain::SettingsScope::Global,
            ot_api::domain::SettingKey::AttachmentsLocation,
            &serde_json::json!(location),
        )
        .await?;
    Ok(service)
}

async fn upload(service: &Service) -> anyhow::Result<Attachment> {
    Ok(service
        .attachment_upload("a.png".to_owned(), Base64Bytes(PNG.to_vec()))
        .await?)
}

#[tokio::test]
async fn a_draft_survives_a_restart_and_keeps_its_attachment_from_the_cleanup() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let target = ComposerDraftTarget::New { plan_id: None };
    let service = open(dir.path()).await?;
    let named = upload(&service).await?;
    let loose = upload(&service).await?;
    let item = ComposerDraftItem {
        attachment_id: Some(named.id),
        context: None,
        markup: None,
    };
    service
        .composer_draft_save(target, "half written".to_owned(), vec![item], None)
        .await?;
    drop(service);

    let service = open(dir.path()).await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    service.sweep_attachments().await?;
    assert!(service.attachment_get(named.id).await.is_ok());
    assert!(service.attachment_get(loose.id).await.is_err());
    let draft: Option<ComposerDraft> = service.composer_draft_get(target).await?;
    let draft = draft.ok_or_else(|| anyhow::anyhow!("no draft"))?;
    assert_eq!(draft.text, "half written");
    assert_eq!(draft.items[0].attachment.as_ref(), Some(&named));

    service
        .composer_draft_save(target, String::new(), Vec::new(), None)
        .await?;
    assert_eq!(service.composer_draft_get(target).await?, None);
    service.sweep_attachments().await?;
    assert!(service.attachment_get(named.id).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_new_threads_worktree_choice_is_kept_even_without_text() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let target = ComposerDraftTarget::New { plan_id: None };
    let repository = RepositoryId::new_v7();
    // The checkout, chosen, is not the same as no choice.
    for choice in [Vec::new(), vec![repository]] {
        let service = open(dir.path()).await?;
        service
            .composer_draft_save(target, String::new(), Vec::new(), Some(choice.clone()))
            .await?;
        drop(service);
        let draft = open(dir.path()).await?.composer_draft_get(target).await?;
        assert_eq!(draft.and_then(|draft| draft.worktree), Some(choice));
    }
    let service = open(dir.path()).await?;
    service
        .composer_draft_save(target, String::new(), Vec::new(), None)
        .await?;
    assert_eq!(service.composer_draft_get(target).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_marked_up_chips_original_is_kept_with_the_draft() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let target = ComposerDraftTarget::New { plan_id: None };
    let service = open(dir.path()).await?;
    let original = upload(&service).await?;
    let marked = upload(&service).await?;
    let marks = vec![Mark {
        color: MarkColor::Blue,
        shape: MarkShape::Rect {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        },
    }];
    let item = ComposerDraftItem {
        attachment_id: Some(marked.id),
        context: None,
        markup: Some(DraftMarkup {
            original_attachment_id: original.id,
            marks: marks.clone(),
        }),
    };
    service
        .composer_draft_save(target, String::new(), vec![item], None)
        .await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    service.sweep_attachments().await?;
    let draft = service.composer_draft_get(target).await?;
    let markup = draft.and_then(|draft| draft.items.into_iter().next()?.markup);
    assert_eq!(markup, Some(DraftMarkupEntry { original, marks }));
    Ok(())
}

#[tokio::test]
async fn a_prompt_links_draft_is_kept_apart_from_the_new_threads_and_from_other_links()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let new = ComposerDraftTarget::New { plan_id: None };
    let first = ComposerDraftTarget::Link { slot: 1 };
    let second = ComposerDraftTarget::Link { slot: 2 };
    for (target, text) in [(new, "typed"), (first, "from a link"), (second, "another")] {
        service
            .composer_draft_save(target, text.to_owned(), Vec::new(), None)
            .await?;
    }
    let text = |draft: Option<ComposerDraft>| draft.map(|d| d.text);
    assert_eq!(
        text(service.composer_draft_get(new).await?).as_deref(),
        Some("typed")
    );
    assert_eq!(
        text(service.composer_draft_get(first).await?).as_deref(),
        Some("from a link")
    );
    service
        .composer_draft_save(second, String::new(), Vec::new(), None)
        .await?;
    assert_eq!(service.composer_draft_get(second).await?, None);
    assert_eq!(
        text(service.composer_draft_get(first).await?).as_deref(),
        Some("from a link")
    );
    Ok(())
}

#[tokio::test]
async fn a_draft_of_a_chat_that_does_not_exist_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let target = ComposerDraftTarget::Chat {
        chat_id: ot_api::domain::ChatId::new_v7(),
    };
    assert!(
        service
            .composer_draft_save(target, "x".to_owned(), Vec::new(), None)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn stashes_survive_a_restart_keep_their_attachments_and_stop_at_a_hundred()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let named = upload(&service).await?;
    let content =
        |text: &str, attachment_id: Option<ot_api::domain::AttachmentId>| ComposerStashContent {
            text: text.to_owned(),
            items: attachment_id
                .map(|id| ComposerDraftItem {
                    attachment_id: Some(id),
                    context: None,
                    markup: None,
                })
                .into_iter()
                .collect(),
        };
    service
        .composer_stash_add(content("oldest", Some(named.id)))
        .await?;
    for n in 1..MAX_COMPOSER_STASHES {
        service
            .composer_stash_add(content(&format!("stash {n}"), None))
            .await?;
    }
    let refused = service
        .composer_stash_add(content("one too many", None))
        .await;
    assert!(
        refused.is_err_and(|err| err.message().contains("100 stashes")),
        "the 101st is refused with why"
    );
    drop(service);

    let service = open(dir.path()).await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    service.sweep_attachments().await?;
    let stashes = service.composer_stash_list().await?;
    assert_eq!(stashes.len(), MAX_COMPOSER_STASHES);
    let oldest = stashes
        .last()
        .ok_or_else(|| anyhow::anyhow!("no stashes"))?;
    assert_eq!(oldest.text, "oldest");
    assert_eq!(oldest.items[0].attachment.as_ref(), Some(&named));

    // Swapping at the cap works: the picked one leaves as the current draft arrives.
    let taken = service
        .composer_stash_take(oldest.id, Some(content("current", None)))
        .await?;
    assert_eq!(taken.text, "oldest");
    let stashes = service.composer_stash_list().await?;
    assert_eq!(stashes.len(), MAX_COMPOSER_STASHES);
    assert_eq!(stashes[0].text, "current");
    // One already taken changes nothing.
    assert!(
        service
            .composer_stash_take(taken.id, Some(content("lost?", None)))
            .await
            .is_err()
    );
    assert_eq!(service.composer_stash_list().await?, stashes);
    service.composer_stash_delete(stashes[0].id).await?;
    assert_eq!(
        service.composer_stash_list().await?.len(),
        MAX_COMPOSER_STASHES - 1
    );
    Ok(())
}
