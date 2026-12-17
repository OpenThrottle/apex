//! Project context items against a real SQLite file (plan 3ec070a7): the queries, the cascades and
//! which items a plan gets.

use std::time::Duration;

use ot_api::domain::{
    AvatarMime, CONTEXT_IMAGE_MAX_BYTES, CONTEXT_TEXT_MAX_BYTES, Chat, ChatAccess, ChatId,
    ContextItem, ContextItemId, ContextItemPatch, ContextKind, ContextOverrideMode, ContextSource,
    NewChat, NewChatTurn, NewContextItem, NewContextSource, NewPlan, NewProject, NewRepository,
    Patch, PlanContextOverride, PlanId, PlanPatch, ProjectId, RepositoryId,
};
use ot_store::{Change, ContextImage, Store, StoreError, TranscriptTurn};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0];
const JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0];

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn project(store: &Store) -> anyhow::Result<ProjectId> {
    Ok(store
        .create_project(NewProject {
            name: "p".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id)
}

async fn plan(store: &Store, project_id: Option<ProjectId>) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            project_id,
            ..NewPlan::default()
        })
        .await?
        .id)
}

async fn chat(store: &Store) -> anyhow::Result<Chat> {
    Ok(store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?)
}

fn new_item(
    project_id: ProjectId,
    kind: ContextKind,
    title: &str,
    source: NewContextSource,
) -> NewContextItem {
    NewContextItem {
        owner: project_id.into(),
        kind,
        title: title.to_owned(),
        source,
        feeds_plans: true,
    }
}

fn authored(body: &str) -> NewContextSource {
    NewContextSource::Authored {
        body: body.to_owned(),
    }
}

async fn spec(store: &Store, project: ProjectId, title: &str) -> Result<ContextItem, StoreError> {
    store
        .create_context_item(new_item(project, ContextKind::Spec, title, authored("b")))
        .await
}

async fn thread(
    store: &Store,
    project: ProjectId,
    chat_id: ChatId,
) -> Result<ContextItem, StoreError> {
    let source = NewContextSource::Thread { chat_id };
    store
        .create_context_item(new_item(project, ContextKind::Thread, "thread", source))
        .await
}

fn ids(items: &[ContextItem]) -> Vec<ContextItemId> {
    items.iter().map(|item| item.id).collect()
}

fn invalid<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<String> {
    match result {
        Err(StoreError::Invalid(why)) => Ok(why),
        other => anyhow::bail!("expected Invalid, got {other:?}"),
    }
}

fn missing<T: std::fmt::Debug>(result: Result<T, StoreError>) -> anyhow::Result<&'static str> {
    match result {
        Err(StoreError::NotFound(what)) => Ok(what),
        other => anyhow::bail!("expected NotFound, got {other:?}"),
    }
}

async fn count(store: &Store, sql: &'static str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(store.pool()).await?)
}

#[tokio::test]
async fn items_of_every_source_are_created_read_updated_and_deleted() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let repository_id = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id;
    let chat_id = chat(&store).await?.id;

    let a = spec(&store, p, "  Spec ").await?;
    assert_eq!(a.title, "Spec");
    assert!(a.feeds_plans);
    let file = NewContextSource::RepoFile {
        repository_id,
        path: "docs/a.md".to_owned(),
    };
    let b = store
        .create_context_item(new_item(p, ContextKind::Design, "file", file))
        .await?;
    let url = NewContextSource::Url {
        url: "https://example.com/a".to_owned(),
    };
    let c = store
        .create_context_item(new_item(p, ContextKind::Spec, "url", url))
        .await?;
    let d = thread(&store, p, chat_id).await?;
    assert_eq!(
        [a.sort_order, b.sort_order, c.sort_order, d.sort_order],
        [1000, 2000, 3000, 4000]
    );
    assert_eq!(store.get_context_item(b.id).await?, Some(b.clone()));
    let all = store.list_context_items(p).await?;
    assert_eq!(all, [a.clone(), b.clone(), c.clone(), d.clone()]);

    // Each source's own fields.
    let a = store
        .update_context_item(
            a.id,
            ContextItemPatch {
                title: Some(" New ".to_owned()),
                feeds_plans: Some(false),
                body: Patch::Clear,
                ..ContextItemPatch::default()
            },
        )
        .await?;
    assert_eq!((a.title.as_str(), a.feeds_plans), ("New", false));
    assert_eq!(
        a.source,
        ContextSource::Authored {
            body: String::new(),
            has_image: false
        }
    );
    let b = store
        .update_context_item(
            b.id,
            ContextItemPatch {
                path: Some("docs/b.md".to_owned()),
                ..ContextItemPatch::default()
            },
        )
        .await?;
    let moved = ContextSource::RepoFile {
        repository_id: Some(repository_id),
        path: "docs/b.md".to_owned(),
    };
    assert_eq!(b.source, moved);

    store.delete_context_item(c.id).await?;
    assert_eq!(store.get_context_item(c.id).await?, None);
    assert_eq!(
        missing(store.delete_context_item(c.id).await)?,
        "context item"
    );
    let patch = ContextItemPatch::default();
    assert_eq!(
        missing(store.update_context_item(c.id, patch).await)?,
        "context item"
    );
    Ok(())
}

#[tokio::test]
async fn bad_items_are_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let big = authored(&"x".repeat(CONTEXT_TEXT_MAX_BYTES + 1));
    let why = invalid(
        store
            .create_context_item(new_item(p, ContextKind::Spec, "t", big))
            .await,
    )?;
    assert!(why.starts_with("body:"), "{why}");
    assert_eq!(
        missing(spec(&store, ProjectId::new_v7(), "t").await)?,
        "project"
    );
    assert_eq!(
        missing(store.list_context_items(ProjectId::new_v7()).await)?,
        "project"
    );
    let file = |repository_id| NewContextSource::RepoFile {
        repository_id,
        path: "a".to_owned(),
    };
    let nowhere = new_item(p, ContextKind::Spec, "t", file(RepositoryId::new_v7()));
    assert_eq!(
        missing(store.create_context_item(nowhere).await)?,
        "repository"
    );
    assert_eq!(missing(thread(&store, p, ChatId::new_v7()).await)?, "chat");

    let a = spec(&store, p, "a").await?;
    let patch = ContextItemPatch {
        url: Some("https://example.com".to_owned()),
        ..ContextItemPatch::default()
    };
    let why = invalid(store.update_context_item(a.id, patch).await)?;
    assert!(why.starts_with("url:"), "{why}");
    assert_eq!(store.list_context_items(p).await?, [a]);
    Ok(())
}

#[tokio::test]
async fn a_new_url_drops_the_old_snapshot() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let source = NewContextSource::Url {
        url: "https://example.com/a".to_owned(),
    };
    let item = store
        .create_context_item(new_item(p, ContextKind::Spec, "url", source))
        .await?;
    sqlx::query("UPDATE project_context_items SET snapshot = 'text', fetched_at = 5")
        .execute(store.pool())
        .await?;
    let snapshot = async |url: &str| {
        let patch = ContextItemPatch {
            url: Some(url.to_owned()),
            ..ContextItemPatch::default()
        };
        match store.update_context_item(item.id, patch).await?.source {
            ContextSource::Url {
                snapshot,
                fetched_at,
                ..
            } => anyhow::Ok((snapshot, fetched_at.map(|at| at.0))),
            other => anyhow::bail!("{other:?}"),
        }
    };
    let kept = (Some("text".to_owned()), Some(5));
    assert_eq!(snapshot("https://example.com/a").await?, kept);
    assert_eq!(snapshot("https://example.com/b").await?, (None, None));
    Ok(())
}

#[tokio::test]
async fn a_snapshot_is_stored_for_the_url_it_came_from() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let source = NewContextSource::Url {
        url: "https://example.com/a".to_owned(),
    };
    let item = store
        .create_context_item(new_item(p, ContextKind::Spec, "url", source))
        .await?;
    let item = store
        .set_context_snapshot(item.id, "https://example.com/a", "text")
        .await?;
    assert!(matches!(
        &item.source,
        ContextSource::Url { snapshot: Some(text), fetched_at: Some(_), .. } if text == "text"
    ));
    assert_eq!(store.get_context_item(item.id).await?, Some(item.clone()));

    // A page fetched before the URL changed is another page's.
    let late = store
        .set_context_snapshot(item.id, "https://example.com/old", "old")
        .await?;
    assert_eq!(late, item);
    let huge = "x".repeat(CONTEXT_TEXT_MAX_BYTES + 1);
    let refused = store
        .set_context_snapshot(item.id, "https://example.com/a", &huge)
        .await;
    assert!(matches!(refused, Err(StoreError::Invalid(_))));
    let unknown = store
        .set_context_snapshot(ContextItemId::new_v7(), "https://example.com/a", "text")
        .await;
    assert!(matches!(unknown, Err(StoreError::NotFound(_))));
    Ok(())
}

#[tokio::test]
async fn a_summary_goes_stale_and_outlives_its_chat() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let chat_id = chat(&store).await?.id;
    let item = thread(&store, p, chat_id).await?;
    let write = async |summary: Patch<String>| {
        let patch = ContextItemPatch {
            summary,
            ..ContextItemPatch::default()
        };
        store.update_context_item(item.id, patch).await
    };
    let state = |item: ContextItem| match item.source {
        ContextSource::Thread {
            summary,
            summarized_at,
            stale,
            ..
        } => Ok((summary, summarized_at, stale)),
        other => Err(anyhow::anyhow!("{other:?}")),
    };

    let (summary, at, stale) = state(write(Patch::Set("one".to_owned())).await?)?;
    assert_eq!((summary.as_deref(), stale), (Some("one"), false));
    assert!(at.is_some());

    tokio::time::sleep(Duration::from_millis(3)).await;
    store
        .send_chat_turn(NewChatTurn {
            chat_id,
            prompt: "more".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    // A stale summary edited by hand is still stale.
    let edited = state(write(Patch::Set("two".to_owned())).await?)?;
    assert_eq!(edited, (Some("two".to_owned()), at, true));

    // Deleted, softly and for good.
    store.delete_chat(chat_id).await?;
    let kept = store.get_context_item(item.id).await?;
    assert_eq!(kept.map(state).transpose()?, Some(edited));
    sqlx::query("DELETE FROM chats")
        .execute(store.pool())
        .await?;
    let kept = store.get_context_item(item.id).await?;
    let gone = (Some("two".to_owned()), at, false);
    assert_eq!(kept.map(state).transpose()?, Some(gone));

    assert_eq!(state(write(Patch::Clear).await?)?, (None, None, false));
    Ok(())
}

#[tokio::test]
async fn a_chat_transcript_has_only_what_was_said() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat_id = chat(&store).await?.id;
    let mut turns = Vec::new();
    for prompt in ["one", "two", "never sent"] {
        let new = NewChatTurn {
            chat_id,
            prompt: prompt.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        };
        turns.push(store.append_turn(new).await?.id);
    }
    for id in &turns[..2] {
        store.start_chat_turn(*id).await?;
    }
    for (kind, text) in [("text", "a"), ("thinking", "hidden"), ("text", "b")] {
        let payload = serde_json::json!({"type": kind, "text": text});
        store
            .append_chat_event(chat_id, Some(turns[0]), kind, &payload)
            .await?;
    }
    let turn = |prompt: &str, reply: &str| TranscriptTurn {
        prompt: prompt.to_owned(),
        reply: reply.to_owned(),
    };
    assert_eq!(
        store.chat_transcript(chat_id).await?,
        [turn("one", "a\n\nb"), turn("two", "")]
    );
    Ok(())
}

#[tokio::test]
async fn items_are_reordered_whole() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let a = spec(&store, p, "a").await?.id;
    let b = spec(&store, p, "b").await?.id;
    let c = spec(&store, p, "c").await?.id;
    let items = store.reorder_context_items(p, &[c, a, b]).await?;
    assert_eq!(ids(&items), [c, a, b]);
    let orders: Vec<i64> = items.iter().map(|item| item.sort_order).collect();
    assert_eq!(orders, [1000, 2000, 3000]);

    for bad in [
        vec![a, b],
        vec![a, b, b],
        vec![a, b, c, c],
        vec![a, b, ContextItemId::new_v7()],
    ] {
        invalid(store.reorder_context_items(p, &bad).await)?;
    }
    assert_eq!(store.list_context_items(p).await?, items);
    Ok(())
}

#[tokio::test]
async fn only_an_authored_design_takes_a_small_image() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let design = |source| new_item(p, ContextKind::Design, "d", source);
    let d = store.create_context_item(design(authored(""))).await?;
    let has_image = |item: &ContextItem| {
        matches!(
            item.source,
            ContextSource::Authored {
                has_image: true,
                ..
            }
        )
    };
    assert_eq!(store.get_context_image(d.id).await?, None);

    let mut largest = PNG.to_vec();
    largest.resize(CONTEXT_IMAGE_MAX_BYTES, 0);
    assert!(has_image(&store.set_context_image(d.id, &largest).await?));
    assert!(has_image(&store.set_context_image(d.id, JPEG).await?));
    let stored = Some(ContextImage {
        mime: AvatarMime::Jpeg,
        bytes: JPEG.to_vec(),
    });
    assert_eq!(store.get_context_image(d.id).await?, stored);

    let mut too_large = largest;
    too_large.push(0);
    for bad in [&too_large, &b"GIF89a.."[..], &b"<svg/>"[..], &b""[..]] {
        let why = invalid(store.set_context_image(d.id, bad).await)?;
        assert!(why.starts_with("image:"), "{why}");
    }
    let s = spec(&store, p, "s").await?;
    let url = NewContextSource::Url {
        url: "https://example.com".to_owned(),
    };
    let reference = store.create_context_item(design(url)).await?;
    for other in [s.id, reference.id] {
        invalid(store.set_context_image(other, PNG).await)?;
    }
    assert_eq!(store.get_context_image(d.id).await?, stored);

    assert!(!has_image(&store.clear_context_image(d.id).await?));
    assert_eq!(store.get_context_image(d.id).await?, None);
    store.clear_context_image(d.id).await?;
    let unknown = ContextItemId::new_v7();
    missing(store.get_context_image(unknown).await)?;
    missing(store.set_context_image(unknown, PNG).await)?;
    missing(store.clear_context_image(unknown).await)?;
    Ok(())
}

#[tokio::test]
async fn a_plan_gets_the_defaults_less_its_excludes_plus_its_includes() -> anyhow::Result<()> {
    use ContextOverrideMode::{Exclude, Include};
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let a = spec(&store, p, "a").await?.id;
    let off = NewContextItem {
        feeds_plans: false,
        ..new_item(p, ContextKind::Spec, "off", authored("b"))
    };
    let b = store.create_context_item(off).await?.id;
    let c = spec(&store, p, "c").await?.id;
    let one = plan(&store, Some(p)).await?;
    let other = plan(&store, Some(p)).await?;
    let effective = async |plan| anyhow::Ok(ids(&store.effective_context(plan).await?));

    assert_eq!(effective(one).await?, [a, c]);
    store.set_plan_context_override(one, a, Exclude).await?;
    assert_eq!(effective(one).await?, [c]);
    store.set_plan_context_override(one, b, Include).await?;
    // In project order, not the order they were pinned in.
    assert_eq!(effective(one).await?, [b, c]);
    assert_eq!(effective(other).await?, [a, c], "another plan's own");
    let overrides =
        [(a, Exclude), (b, Include)].map(|(item_id, mode)| PlanContextOverride { item_id, mode });
    assert_eq!(store.plan_context_overrides(one).await?, overrides);
    store.reorder_context_items(p, &[c, b, a]).await?;
    assert_eq!(effective(one).await?, [c, b]);

    // Setting one again replaces it; clearing returns to the default.
    store.set_plan_context_override(one, b, Exclude).await?;
    assert_eq!(effective(one).await?, [c]);
    store.clear_plan_context_override(one, a).await?;
    store.clear_plan_context_override(one, b).await?;
    assert_eq!(effective(one).await?, [c, a]);

    // No project, then back in it.
    store.set_plan_context_override(one, b, Include).await?;
    let to = async |project_id| {
        let patch = PlanPatch {
            project_id,
            ..PlanPatch::default()
        };
        store.update_plan(one, patch).await
    };
    to(Patch::Clear).await?;
    assert!(effective(one).await?.is_empty());
    assert!(store.plan_context_overrides(one).await?.is_empty());
    invalid(store.set_plan_context_override(one, a, Exclude).await)?;
    to(Patch::Set(p)).await?;
    assert_eq!(effective(one).await?, [c, b, a]);

    let elsewhere = spec(&store, project(&store).await?, "x").await?.id;
    invalid(
        store
            .set_plan_context_override(one, elsewhere, Include)
            .await,
    )?;
    let nothing = plan(&store, None).await?;
    assert!(effective(nothing).await?.is_empty());
    let unknown = PlanId::new_v7();
    assert_eq!(missing(store.effective_context(unknown).await)?, "plan");
    missing(store.set_plan_context_override(unknown, a, Exclude).await)?;
    missing(store.clear_plan_context_override(unknown, a).await)?;
    let item = ContextItemId::new_v7();
    missing(store.set_plan_context_override(one, item, Exclude).await)?;
    Ok(())
}

#[tokio::test]
async fn deleting_a_project_takes_its_items_images_and_overrides() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let kept = project(&store).await?;
    let survivor = spec(&store, kept, "k").await?;
    let design = new_item(p, ContextKind::Design, "d", authored(""));
    let d = store.create_context_item(design).await?.id;
    store.set_context_image(d, PNG).await?;
    let plan_id = plan(&store, Some(p)).await?;
    let exclude = ContextOverrideMode::Exclude;
    store.set_plan_context_override(plan_id, d, exclude).await?;

    store.delete_project(p).await?;
    assert_eq!(store.get_context_item(d).await?, None);
    assert!(store.effective_context(plan_id).await?.is_empty());
    for sql in [
        "SELECT count(*) FROM project_context_images",
        "SELECT count(*) FROM plan_context_overrides",
    ] {
        assert_eq!(count(&store, sql).await?, 0, "{sql}");
    }
    assert_eq!(store.list_context_items(kept).await?, [survivor]);
    Ok(())
}

#[tokio::test]
async fn changes_are_recorded_and_published() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let plan_id = plan(&store, Some(p)).await?;
    let start = store.latest_event_id().await?;
    let mut live = store.subscribe_changes();

    let design = new_item(p, ContextKind::Design, "d", authored(""));
    let d = store.create_context_item(design).await?.id;
    let patch = ContextItemPatch {
        feeds_plans: Some(false),
        ..ContextItemPatch::default()
    };
    store.update_context_item(d, patch).await?;
    store.reorder_context_items(p, &[d]).await?;
    store.set_context_image(d, PNG).await?;
    store.clear_context_image(d).await?;
    store.clear_context_image(d).await?; // a no-op: no event
    let include = ContextOverrideMode::Include;
    store.set_plan_context_override(plan_id, d, include).await?;
    store.clear_plan_context_override(plan_id, d).await?;
    store.clear_plan_context_override(plan_id, d).await?; // a no-op: no event
    store.delete_context_item(d).await?;

    let (item, plan) = (
        Change::ProjectContextChanged(p),
        Change::PlanContextChanged(plan_id),
    );
    let expected = [item, item, item, item, item, plan, plan, item];
    let recorded = store.changes_after(start, 100).await?;
    let recorded: Vec<Change> = recorded.into_iter().map(|e| e.change).collect();
    assert_eq!(recorded, expected);
    let mut published = Vec::new();
    while let Ok(event) = live.try_recv() {
        published.push(event.change);
    }
    assert_eq!(published, expected);
    Ok(())
}

fn plan_item(plan_id: PlanId, title: &str) -> NewContextItem {
    NewContextItem {
        owner: plan_id.into(),
        kind: ContextKind::Design,
        title: title.to_owned(),
        source: authored("own"),
        feeds_plans: true,
    }
}

const BOARD: &str = "<html><head><title>Tabs board</title><style>.x{color:red}</style></head>\
    <body><h1>Pinned tabs</h1><p>Split&nbsp;view &amp; more</p><script>var secret=1</script></body></html>";
const BOARD_ID: &str = "9b0c6a5f0e6d4c5c9d1a2f3e4b5a69788796a5b4c3d2e1f00112233445566778";

fn visual_item(owner: impl Into<ot_api::domain::ContextOwner>, title: &str) -> NewContextItem {
    NewContextItem {
        owner: owner.into(),
        kind: ContextKind::Design,
        title: title.to_owned(),
        source: NewContextSource::Visual {
            visual_id: BOARD_ID.to_owned(),
        },
        feeds_plans: false,
    }
}

#[tokio::test]
async fn a_plans_own_item_reaches_only_that_plan_even_without_a_project() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let (with, without, other) = (
        plan(&store, Some(p)).await?,
        plan(&store, None).await?,
        plan(&store, Some(p)).await?,
    );
    let shared = spec(&store, p, "Shared").await?;
    let mine = store.create_context_item(plan_item(with, "Mine")).await?;
    let alone = store
        .create_context_item(plan_item(without, "Alone"))
        .await?;
    assert_eq!(mine.owner.plan_id(), Some(with));
    assert!(!mine.feeds_plans, "a plan's own item never feeds plans");

    assert_eq!(
        ids(&store.effective_context(with).await?),
        [mine.id, shared.id]
    );
    assert_eq!(ids(&store.effective_context(without).await?), [alone.id]);
    assert_eq!(ids(&store.effective_context(other).await?), [shared.id]);
    // Out of the project's list, and of what a project reorders.
    assert_eq!(ids(&store.list_context_items(p).await?), [shared.id]);
    // No override applies to it, and it cannot be made to feed plans.
    let why = invalid(
        store
            .set_plan_context_override(other, mine.id, ContextOverrideMode::Include)
            .await,
    )?;
    assert!(why.starts_with("itemId"), "{why}");
    let patch = ContextItemPatch {
        feeds_plans: Some(true),
        ..ContextItemPatch::default()
    };
    assert!(invalid(store.update_context_item(mine.id, patch).await)?.starts_with("feedsPlans"));
    assert_eq!(
        missing(
            store
                .create_context_item(plan_item(PlanId::new_v7(), "x"))
                .await
        )?,
        "plan"
    );

    // Deleting a plan deletes its own items.
    store.delete_plan(with).await?;
    assert!(store.get_context_item(mine.id).await?.is_none());
    assert!(store.get_context_item(alone.id).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn promote_moves_the_item_to_the_project_and_keeps_it_in_the_plan() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let (with, other, without) = (
        plan(&store, Some(p)).await?,
        plan(&store, Some(p)).await?,
        plan(&store, None).await?,
    );
    let mine = store.create_context_item(plan_item(with, "Mine")).await?;
    let alone = store
        .create_context_item(plan_item(without, "Alone"))
        .await?;

    // A plan with no project has nowhere to promote to; nor can a plan promote another's item.
    assert!(invalid(store.promote_context_item(without, alone.id).await)?.starts_with("planId"));
    assert!(invalid(store.promote_context_item(other, mine.id).await)?.starts_with("itemId"));
    assert_eq!(ids(&store.effective_context(without).await?), [alone.id]);

    let promoted = store.promote_context_item(with, mine.id).await?;
    assert_eq!(promoted.owner.project_id(), Some(p));
    assert!(!promoted.feeds_plans);
    assert_eq!(ids(&store.list_context_items(p).await?), [mine.id]);
    assert_eq!(ids(&store.effective_context(with).await?), [mine.id]);
    assert!(
        store.effective_context(other).await?.is_empty(),
        "other plans do not get it"
    );
    assert_eq!(
        store.plan_context_overrides(with).await?,
        [PlanContextOverride {
            item_id: mine.id,
            mode: ContextOverrideMode::Include
        }]
    );
    // It is the project's now: the other plan may include it.
    store
        .set_plan_context_override(other, mine.id, ContextOverrideMode::Include)
        .await?;
    // And promoting it again is refused: it is not the plan's own any more.
    assert!(invalid(store.promote_context_item(with, mine.id).await)?.starts_with("itemId"));
    Ok(())
}

#[tokio::test]
async fn a_visual_item_names_a_kept_visual_and_is_indexed_by_its_text() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let p = project(&store).await?;
    let pl = plan(&store, None).await?;
    assert_eq!(
        missing(store.create_context_item(visual_item(p, "x")).await)?,
        "visual"
    );
    assert!(
        store
            .insert_visual(BOARD_ID, BOARD, ot_api::domain::UnixMillis(1))
            .await?
    );

    // Its own title, or the visual's.
    let named = store
        .create_context_item(visual_item(p, " Boards "))
        .await?;
    assert_eq!(named.title, "Boards");
    assert_eq!(
        named.source,
        ContextSource::Visual {
            visual_id: BOARD_ID.to_owned()
        }
    );
    let untitled = store.create_context_item(visual_item(p, "")).await?;
    assert_eq!(untitled.title, "Tabs board");
    assert_eq!(store.get_context_item(named.id).await?, Some(named.clone()));

    // A plan's own visual reaches its plan, with no project.
    let own = store.create_context_item(visual_item(pl, "Own")).await?;
    assert_eq!(ids(&store.effective_context(pl).await?), [own.id]);

    // Searchable by its title and visible text, not its markup, scripts or styles.
    let text = store
        .search_text(ot_api::domain::SearchSource::Context, &named.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no text"))?;
    assert_eq!(text.title, "Boards");
    assert_eq!(text.body, "Pinned tabs Split view & more");
    assert!(
        store
            .search_text(ot_api::domain::SearchSource::Context, &own.id.to_string())
            .await?
            .is_none(),
        "a plan's own item is not in the project's search"
    );

    // A visual is a design only, and names a visual.
    for kind in [ContextKind::Spec, ContextKind::Thread] {
        let new = NewContextItem {
            kind,
            ..visual_item(p, "x")
        };
        assert!(invalid(store.create_context_item(new).await)?.starts_with("source"));
    }
    let blank = NewContextItem {
        source: NewContextSource::Visual {
            visual_id: "nope".to_owned(),
        },
        ..visual_item(p, "x")
    };
    assert!(invalid(store.create_context_item(blank).await)?.starts_with("visualId"));
    Ok(())
}
