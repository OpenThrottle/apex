//! Notes through a real `otd`.

mod common;

use common::{Daemon, Timing, is_code};
use ot_client::domain::{NewNote, NoteId, NotePatch, Patch};
use ot_client::{OtApiClient, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn tags(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn notes_are_created_read_updated_listed_by_tag_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let first = client
        .note_create(NewNote {
            content: "remember the milk".to_owned(),
            author: Some("visormatt".to_owned()),
            tags: tags(&["todo", " home ", "todo", ""]),
            ..NewNote::default()
        })
        .await?;
    assert_eq!(first.tags, ["home", "todo"], "trimmed, unique, sorted");
    assert_eq!(first.author.as_deref(), Some("visormatt"));
    assert_eq!(first.created_at, first.updated_at);
    assert_eq!(client.note_get(first.id).await?, Some(first.clone()));

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let second = client
        .note_create(NewNote {
            content: "an idea".to_owned(),
            tags: tags(&["idea"]),
            ..NewNote::default()
        })
        .await?;
    assert_eq!(second.author, None);

    let all = client.note_list(None).await?;
    assert_eq!(
        all.iter().map(|n| n.id).collect::<Vec<_>>(),
        [second.id, first.id],
        "newest first"
    );
    let todo = client.note_list(Some("todo".to_owned())).await?;
    assert_eq!(todo, std::slice::from_ref(&first));
    assert_eq!(client.note_list(Some("nope".to_owned())).await?, []);

    // Content and tags change; author is kept when absent and cleared by null.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let edited = client
        .note_update(
            first.id,
            NotePatch {
                content: Some("remember the oat milk".to_owned()),
                tags: Some(tags(&["groceries"])),
                ..NotePatch::default()
            },
        )
        .await?;
    assert_eq!(edited.content, "remember the oat milk");
    assert_eq!(edited.tags, ["groceries"]);
    assert_eq!(edited.author.as_deref(), Some("visormatt"));
    assert!(edited.updated_at > first.updated_at);
    assert_eq!(edited.created_at, first.created_at);
    assert_eq!(client.note_list(Some("todo".to_owned())).await?, []);

    let cleared = client
        .note_update(
            first.id,
            NotePatch {
                author: Patch::Clear,
                ..NotePatch::default()
            },
        )
        .await?;
    assert_eq!((cleared.author, cleared.tags), (None, tags(&["groceries"])));
    let emptied = client
        .note_update(
            first.id,
            NotePatch {
                tags: Some(Vec::new()),
                ..NotePatch::default()
            },
        )
        .await?;
    assert_eq!(emptied.tags, Vec::<String>::new());

    client.note_delete(first.id).await?;
    assert_eq!(client.note_get(first.id).await?, None);
    assert_eq!(client.note_list(None).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn note_methods_reject_bad_input_and_unknown_notes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;

    let blank = client
        .note_create(NewNote {
            content: "  ".to_owned(),
            ..NewNote::default()
        })
        .await;
    assert!(is_code(&blank, codes::INVALID), "{blank:?}");
    let ghost = NoteId::new_v7();
    assert_eq!(client.note_get(ghost).await?, None);
    assert!(is_code(&client.note_delete(ghost).await, codes::NOT_FOUND));
    let update = client.note_update(ghost, NotePatch::default()).await;
    assert!(is_code(&update, codes::NOT_FOUND), "{update:?}");

    // A v1 id is kept, and a clash is not silently overwritten.
    let id: NoteId = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8".parse()?;
    let kept = client
        .note_create(NewNote {
            id: Some(id),
            content: "imported".to_owned(),
            ..NewNote::default()
        })
        .await?;
    assert_eq!(kept.id, id);
    let blank_edit = client
        .note_update(
            id,
            NotePatch {
                content: Some(String::new()),
                ..NotePatch::default()
            },
        )
        .await;
    assert!(is_code(&blank_edit, codes::INVALID), "{blank_edit:?}");
    assert_eq!(
        client.note_get(id).await?.map(|n| n.content),
        Some("imported".to_owned())
    );
    Ok(())
}
