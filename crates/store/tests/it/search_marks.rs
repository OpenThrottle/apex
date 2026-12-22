//! The `search_dirty` marks the triggers write, and the text the index is built from.

use ot_api::domain::{
    ChatAccess, ChatSettledBy, NewChat, NewChatTurn, NewNote, NewPlan, NewTask, NotePatch, Patch,
    PlanId, PlanPatch, SearchSource, TaskPatch, TurnStatus, WorkStatus,
};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        description: Some("the description".to_owned()),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

/// Take every mark, as an indexing pass that finished would, and say what they were.
async fn drain(store: &Store) -> anyhow::Result<Vec<(SearchSource, String)>> {
    let marks = store.search_dirty_batch(1_000).await?;
    for mark in &marks {
        store.clear_search_dirty(mark).await?;
    }
    let mut seen: Vec<_> = marks.into_iter().map(|m| (m.source, m.id)).collect();
    seen.sort();
    Ok(seen)
}

#[tokio::test]
async fn writes_to_indexed_text_mark_the_entity_and_other_writes_do_not() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let task = store.create_task(NewTask::new(plan.id, "Task")).await?;
    let note = store
        .create_note(NewNote {
            content: "Note".to_owned(),
            tags: vec!["a".to_owned()],
            ..NewNote::default()
        })
        .await?;
    let mut expected = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, task.id.to_string()),
        (SearchSource::Note, note.id.to_string()),
    ];
    expected.sort();
    assert_eq!(
        drain(&store).await?,
        expected,
        "created entities are marked"
    );
    assert_eq!(store.search_dirty_count().await?, 0);

    // Status, order, assignee: not indexed, so not marked.
    store
        .update_task(
            task.id,
            TaskPatch {
                status: Some(WorkStatus::InProgress),
                sort_order: Some(5),
                ..TaskPatch::default()
            },
        )
        .await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(drain(&store).await?, []);

    // Title, summary, description are.
    store
        .update_task(
            task.id,
            TaskPatch {
                summary: Patch::Set("new summary".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Task, task.id.to_string())]
    );

    // A new plan title marks the plan and every task of it (their "Plan: <title>" line changed).
    store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("Renamed".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let mut both = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, task.id.to_string()),
    ];
    both.sort();
    assert_eq!(drain(&store).await?, both);

    // A note's tags are part of its text.
    store
        .update_note(
            note.id,
            NotePatch {
                tags: Some(vec!["b".to_owned()]),
                ..NotePatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Note, note.id.to_string())]
    );
    Ok(())
}

#[tokio::test]
async fn deletes_mark_too_and_a_plan_takes_its_tasks_with_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let kept = store.create_task(NewTask::new(plan.id, "One")).await?;
    let dropped = store.create_task(NewTask::new(plan.id, "Two")).await?;
    let note = store
        .create_note(NewNote {
            content: "Note".to_owned(),
            tags: vec!["a".to_owned(), "b".to_owned()],
            ..NewNote::default()
        })
        .await?;
    drain(&store).await?;

    store.delete_task(dropped.id).await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Task, dropped.id.to_string())]
    );
    store.delete_note(note.id).await?;
    assert_eq!(
        drain(&store).await?,
        [(SearchSource::Note, note.id.to_string())],
        "the cascaded tags mark the same note once"
    );
    store.delete_plan(plan.id).await?;
    let mut gone = vec![
        (SearchSource::Plan, plan.id.to_string()),
        (SearchSource::Task, kept.id.to_string()),
    ];
    gone.sort();
    assert_eq!(drain(&store).await?, gone);
    assert!(
        store
            .search_text(SearchSource::Plan, &plan.id.to_string())
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn a_mark_renewed_while_indexing_survives_its_clear() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan")).await?;
    let read = store.search_dirty_batch(10).await?;
    // Edited after the indexer read it, before it cleared it.
    store
        .update_plan(
            plan.id,
            PlanPatch {
                title: Some("Edited".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    store.clear_search_dirty(&read[0]).await?;
    assert_eq!(store.search_dirty_count().await?, 1, "the newer mark stays");
    Ok(())
}

#[tokio::test]
async fn an_entitys_text_is_what_the_index_needs() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("Plan title")).await?;
    store
        .update_plan(
            plan.id,
            PlanPatch {
                summary: Patch::Set("the summary".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let task = store
        .create_task(NewTask {
            description: Some("task description".to_owned()),
            ..NewTask::new(plan.id, "Task title")
        })
        .await?;
    let note = store
        .create_note(NewNote {
            content: "\nFirst line\nsecond line".to_owned(),
            tags: vec!["zoo".to_owned(), "art".to_owned()],
            ..NewNote::default()
        })
        .await?;

    let text = store
        .search_text(SearchSource::Plan, &plan.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no plan text"))?;
    assert_eq!(text.title, "Plan title");
    assert_eq!(text.body, "the summary\n\nthe description");
    assert_eq!(
        (text.plan_id.as_deref(), text.task_id.as_deref()),
        (Some(plan.id.to_string().as_str()), None)
    );

    let text = store
        .search_text(SearchSource::Task, &task.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no task text"))?;
    assert_eq!(text.title, "Task title");
    assert_eq!(text.body, "task description\n\nPlan: Plan title");
    assert_eq!(text.task_id.as_deref(), Some(task.id.to_string().as_str()));

    let text = store
        .search_text(SearchSource::Note, &note.id.to_string())
        .await?
        .ok_or_else(|| anyhow::anyhow!("no note text"))?;
    assert_eq!(text.title, "First line");
    assert_eq!(text.body, "First line\nsecond line\n\nTags: art zoo");
    assert_eq!((text.plan_id, text.task_id), (None, None));

    let ids = store.search_entity_ids(SearchSource::Task).await?;
    assert_eq!(ids, [task.id.to_string()]);
    let _: PlanId = plan.id;
    Ok(())
}

#[tokio::test]
async fn a_search_wake_follows_a_text_write() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let wake = store.search_wake();
    let plan = store.create_plan(new_plan("Plan")).await?;
    tokio::time::timeout(std::time::Duration::from_secs(1), wake.notified()).await?;
    // A status change is not a text change: no wake-up is left over.
    store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), wake.notified())
            .await
            .is_err()
    );
    Ok(())
}

fn new_chat(title: &str) -> NewChat {
    NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
    }
}

fn chat_turn(chat_id: ot_api::domain::ChatId, prompt: &str) -> NewChatTurn {
    NewChatTurn {
        chat_id,
        prompt: prompt.to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue: true,
        subject: None,
        attachments: Vec::new(),
    }
}

#[tokio::test]
async fn a_chat_is_marked_by_its_title_turns_and_deletion_but_not_by_streamed_events()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("Chat")).await?;
    let key = vec![(SearchSource::Chat, chat.id.to_string())];
    assert_eq!(drain(&store).await?, key, "a new chat is marked");

    store.rename_chat(chat.id, "Renamed").await?;
    assert_eq!(drain(&store).await?, key, "a new title");
    store.pin_chat(chat.id, true).await?;
    store.settle_chat(chat.id, ChatSettledBy::User).await?;
    store.set_chat_unread(chat.id, true).await?;
    assert!(
        drain(&store).await?.is_empty(),
        "pin, settle and unread are not indexed text"
    );
    store.archive_chat(chat.id).await?;
    assert_eq!(drain(&store).await?, key, "archiving leaves the index");
    store.unarchive_chat(chat.id).await?;
    assert_eq!(drain(&store).await?, key, "unarchiving returns it");

    let turn = store.append_turn(chat_turn(chat.id, "hello")).await?;
    assert_eq!(drain(&store).await?, key, "a prompt");
    store.start_chat_turn(turn.id).await?;
    drain(&store).await?;
    store
        .append_chat_event(
            chat.id,
            Some(turn.id),
            "text",
            &serde_json::json!({"text": "partial reply"}),
        )
        .await?;
    assert!(
        drain(&store).await?.is_empty(),
        "an event written during a turn does not mark"
    );
    store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    assert_eq!(drain(&store).await?, key, "the turn settling marks");

    store.delete_chat(chat.id).await?;
    assert_eq!(drain(&store).await?, key, "a soft delete");
    store.restore_chat(chat.id).await?;
    assert_eq!(drain(&store).await?, key, "a restore");
    Ok(())
}

#[tokio::test]
async fn a_chats_text_is_its_title_and_turns_in_order_and_a_deleted_chat_has_none()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("Pulsar chat")).await?;
    let first = store
        .append_turn(chat_turn(chat.id, "what is a pulsar"))
        .await?;
    store.start_chat_turn(first.id).await?;
    for text in ["A pulsar is a neutron star.", "It beams radiation."] {
        store
            .append_chat_event(
                chat.id,
                Some(first.id),
                "text",
                &serde_json::json!({"text": text}),
            )
            .await?;
    }
    // Not reply text.
    store
        .append_chat_event(
            chat.id,
            Some(first.id),
            "thinking",
            &serde_json::json!({"text": "hmm"}),
        )
        .await?;
    store
        .finish_chat_turn(first.id, TurnStatus::Completed, None, None)
        .await?;
    store
        .append_turn(chat_turn(chat.id, "and a quasar"))
        .await?;

    let text = store
        .search_text(SearchSource::Chat, &chat.id.to_string())
        .await?
        .expect("indexed");
    assert_eq!(text.title, "Pulsar chat");
    assert_eq!(text.plan_id, None);
    assert_eq!(text.task_id, None);
    assert_eq!(
        text.body,
        "what is a pulsar\n\nA pulsar is a neutron star.\n\nIt beams radiation.\n\nand a quasar"
    );

    // Settled and archived chats stay indexed, an archived one marked so (OT plan 01a29ab9).
    assert!(!text.archived);
    store.settle_chat(chat.id, ChatSettledBy::User).await?;
    assert!(
        store
            .search_text(SearchSource::Chat, &chat.id.to_string())
            .await?
            .is_some()
    );
    store.archive_chat(chat.id).await?;
    let archived = store
        .search_text(SearchSource::Chat, &chat.id.to_string())
        .await?
        .expect("an archived chat is indexed");
    assert!(archived.archived);
    assert_eq!(archived.body, text.body);
    assert_eq!(
        store.search_entity_ids(SearchSource::Chat).await?,
        vec![chat.id.to_string()]
    );
    store.unarchive_chat(chat.id).await?;
    let back = store
        .search_text(SearchSource::Chat, &chat.id.to_string())
        .await?
        .expect("indexed");
    assert!(!back.archived);

    // Archived, then deleted: it leaves the index.
    store.archive_chat(chat.id).await?;
    store.delete_chat(chat.id).await?;
    assert!(
        store
            .search_text(SearchSource::Chat, &chat.id.to_string())
            .await?
            .is_none()
    );
    assert!(
        store
            .search_entity_ids(SearchSource::Chat)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn a_long_chat_keeps_only_its_recent_text() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store.create_chat(new_chat("Long")).await?;
    store
        .append_turn(chat_turn(
            chat.id,
            &format!("OLDEST {}", "a".repeat(60_000)),
        ))
        .await?;
    store.append_turn(chat_turn(chat.id, "NEWEST")).await?;
    let text = store
        .search_text(SearchSource::Chat, &chat.id.to_string())
        .await?
        .expect("indexed");
    assert!(text.body.chars().count() <= 50_000, "{}", text.body.len());
    assert!(text.body.ends_with("NEWEST"));
    assert!(!text.body.contains("OLDEST"));
    Ok(())
}

#[tokio::test]
async fn a_chats_branch_pull_requests_and_project_are_in_its_text_and_mark_it() -> anyhow::Result<()>
{
    use ot_api::domain::{CheckoutKind, NewCheckout, NewProject, NewRepository, ProjectPatch};

    let (_dir, store) = store().await?;
    let repository = store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/w/apex".to_owned(),
            branch: Some("feat/find".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = store
        .create_chat(NewChat {
            targets: vec![checkout.id],
            ..new_chat("Pulsar chat")
        })
        .await?;
    let id = chat.id.to_string();
    let mark = vec![(SearchSource::Chat, id.clone())];
    drain(&store).await?;
    let body = |store: Store| {
        let id = id.clone();
        async move {
            anyhow::Ok(
                store
                    .search_text(SearchSource::Chat, &id)
                    .await?
                    .expect("text")
                    .body,
            )
        }
    };
    assert_eq!(body(store.clone()).await?, "Branch: feat/find");

    store
        .upsert_chat_pull_request(
            chat.id,
            repository.id,
            "https://github.com/acme/apex/pull/7",
            Some(7),
        )
        .await?;
    assert_eq!(drain(&store).await?, mark, "a new pull request marks it");

    let project = store
        .create_project(NewProject {
            name: "Platform".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    store.link_repository(project, repository.id).await?;
    assert_eq!(
        drain(&store).await?,
        mark,
        "its repository joining a project marks it"
    );
    store
        .update_project(
            project,
            ProjectPatch {
                name: Some("Core".to_owned()),
                ..ProjectPatch::default()
            },
        )
        .await?;
    assert_eq!(
        drain(&store).await?,
        mark,
        "the project's new name marks it"
    );
    store
        .repoint_checkout(checkout.id, "/w/apex-2", Some("fix/other".to_owned()))
        .await?;
    assert_eq!(drain(&store).await?, mark, "a new branch marks it");
    assert_eq!(
        body(store.clone()).await?,
        "Branch: fix/other\nPull request: acme/apex#7\nProject: Core"
    );
    Ok(())
}
