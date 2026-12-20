//! The thread list's derived states, counts, title filter, project filter and sorts against a real
//! SQLite file: `chat_states` (migration 0063), `Store::query_chats` and `Store::count_chat_states`.

use ot_api::domain::{
    Chat, ChatAccess, ChatActivityKind, ChatCounts, ChatId, ChatListView, ChatSettledBy, ChatSort,
    ChatState, CheckoutId, CheckoutKind, NewChat, NewChatTurn, NewCheckout, NewProject,
    NewRepository, ProjectId, TurnStatus,
};
use ot_store::{ChatPageQuery, Store};
use serde_json::json;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn chat(store: &Store, title: &str, targets: Vec<CheckoutId>) -> anyhow::Result<Chat> {
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: title.to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets,
        })
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    Ok(chat)
}

async fn turn(store: &Store, chat: ChatId) -> anyhow::Result<ot_api::domain::ChatTurn> {
    Ok(store
        .append_turn(NewChatTurn {
            chat_id: chat,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?)
}

/// A chat whose one turn is running.
async fn working(store: &Store, title: &str) -> anyhow::Result<(Chat, ot_api::domain::ChatTurn)> {
    let chat = chat(store, title, Vec::new()).await?;
    let turn = turn(store, chat.id).await?;
    let turn = store.start_chat_turn(turn.id).await?;
    Ok((chat, turn))
}

/// A chat whose one turn ended as `status` (so the chat is unread).
async fn ended(
    store: &Store,
    title: &str,
    status: TurnStatus,
    outcome: &str,
) -> anyhow::Result<Chat> {
    let (chat, turn) = working(store, title).await?;
    store
        .finish_chat_turn(turn.id, status, Some(outcome), None)
        .await?;
    Ok(chat)
}

fn counts(active: u32, needs_you: u32, working: u32, idle: u32, archived: u32) -> ChatCounts {
    ChatCounts {
        active,
        needs_you,
        working,
        to_review: 0,
        idle,
        snoozed: 0,
        archived,
    }
}

async fn titles(store: &Store, query: ChatPageQuery) -> anyhow::Result<Vec<String>> {
    Ok(store
        .query_chats(ChatPageQuery { limit: 50, ..query })
        .await?
        .items
        .into_iter()
        .map(|chat| chat.title)
        .collect())
}

#[tokio::test]
async fn every_state_is_derived_and_counted_without_a_stored_status() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    chat(&store, "idle, never run", Vec::new()).await?;
    working(&store, "working").await?;
    // A tool prompt open on a running turn.
    let (asking, ask_turn) = working(&store, "approval").await?;
    store
        .record_permission_request(
            ask_turn.id,
            "r1",
            "Bash",
            &json!({"command": "ls"}),
            None,
            None,
        )
        .await?;
    // A turn that failed and was not looked at, one that did too and was read, and a lost one.
    let failed = ended(&store, "failed, unread", TurnStatus::Failed, "boom").await?;
    let read = ended(&store, "failed, read", TurnStatus::Failed, "boom").await?;
    store.set_chat_unread(read.id, false).await?;
    let lost = ended(&store, "lost", TurnStatus::Interrupted, "").await?;
    // A finished turn is idle even while unread.
    ended(&store, "done", TurnStatus::Completed, "all good").await?;
    // Archived and settled chats.
    let archived = chat(&store, "archived", Vec::new()).await?;
    store.archive_chat(archived.id).await?;
    let settled = chat(&store, "settled", Vec::new()).await?;
    store.settle_chat(settled.id, ChatSettledBy::User).await?;
    // A deleted chat is nowhere.
    let deleted = chat(&store, "deleted", Vec::new()).await?;
    store.delete_chat(deleted.id).await?;

    assert_eq!(
        store.count_chat_states(None, None, None).await?,
        // active: everything but archived and deleted; the settled one is idle.
        counts(8, 3, 1, 4, 1),
    );
    let in_state = |state| ChatPageQuery {
        view: ChatListView::Active,
        state: Some(state),
        sort: ChatSort::Title,
        ..ChatPageQuery::default()
    };
    assert_eq!(
        titles(&store, in_state(ChatState::NeedsYou)).await?,
        ["approval", "failed, unread", "lost"]
    );
    assert_eq!(
        titles(&store, in_state(ChatState::Working)).await?,
        ["working"]
    );
    assert_eq!(
        titles(&store, in_state(ChatState::Idle)).await?,
        ["done", "failed, read", "idle, never run"],
        "the settled chat is in the settled view, not the active one"
    );
    let settled_idle = ChatPageQuery {
        view: ChatListView::Settled,
        state: Some(ChatState::Idle),
        ..ChatPageQuery::default()
    };
    assert_eq!(titles(&store, settled_idle).await?, ["settled"]);

    // The row says why: the question or prompt, the failure, the outcome.
    let rows = store
        .chat_items(vec![
            store.get_chat(asking.id).await?.expect("chat"),
            store.get_chat(failed.id).await?.expect("chat"),
            store.get_chat(lost.id).await?.expect("chat"),
        ])
        .await?;
    let activity = |n: usize| rows[n].detail.activity.clone().expect("activity");
    assert_eq!(activity(0).kind, ChatActivityKind::Approval);
    assert_eq!(
        (activity(0).tool.as_deref(), activity(0).text.as_str()),
        (Some("Bash"), "ls")
    );
    assert_eq!(
        (
            activity(1).kind,
            activity(1).text.as_str(),
            activity(1).lost
        ),
        (ChatActivityKind::Failure, "boom", false)
    );
    assert!(activity(2).lost);
    assert_eq!(rows[1].detail.latest_turn, Some(TurnStatus::Failed));
    Ok(())
}

#[tokio::test]
async fn looking_at_a_failed_thread_clears_needs_you_and_a_waiting_child_lifts_its_parent()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let failed = ended(&store, "failed", TurnStatus::Failed, "boom").await?;
    assert_eq!(
        store.count_chat_states(None, None, None).await?,
        counts(1, 1, 0, 0, 0)
    );
    store.set_chat_unread(failed.id, false).await?;
    assert_eq!(
        store.count_chat_states(None, None, None).await?,
        counts(1, 0, 0, 1, 0)
    );

    // A delegated chat asks a question: the parent, idle itself, needs the user too.
    let parent = chat(&store, "parent", Vec::new()).await?;
    let child = store
        .create_child_chat(
            NewChat {
                id: None,
                title: "child".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            },
            parent.id,
        )
        .await?;
    let child_turn = turn(&store, child.id).await?;
    store.start_chat_turn(child_turn.id).await?;
    store
        .record_permission_request(
            child_turn.id,
            "q1",
            "Bash",
            &json!({"command": "rm x"}),
            None,
            None,
        )
        .await?;
    // Both the child and its parent need the user.
    assert_eq!(
        store.count_chat_states(None, None, None).await?,
        counts(3, 2, 0, 1, 0)
    );
    let item = store
        .chat_items(vec![store.get_chat(parent.id).await?.expect("chat")])
        .await?
        .remove(0);
    assert!(item.attention.is_waiting());
    assert_eq!(
        item.detail.activity.map(|a| a.kind),
        Some(ChatActivityKind::Approval)
    );
    Ok(())
}

#[tokio::test]
async fn the_title_filter_narrows_pages_and_counts_alike_and_escapes_wildcards()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    working(&store, "Fix the Login bug").await?;
    chat(&store, "fix the logout bug", Vec::new()).await?;
    chat(&store, "100% done", Vec::new()).await?;
    chat(&store, "plan_b", Vec::new()).await?;
    let archived = chat(&store, "Fix archived", Vec::new()).await?;
    store.archive_chat(archived.id).await?;

    let query = |title: &str, state| ChatPageQuery {
        title: Some(title.to_owned()),
        state,
        sort: ChatSort::Title,
        ..ChatPageQuery::default()
    };
    assert_eq!(
        titles(&store, query("fix the lo", None)).await?,
        ["Fix the Login bug", "fix the logout bug"],
        "case-insensitive, sorted by title ignoring case"
    );
    // The counts follow the title filter, whatever the page's state filter.
    assert_eq!(
        store.count_chat_states(Some("fix"), None, None).await?,
        counts(2, 0, 1, 1, 1)
    );
    assert_eq!(
        titles(&store, query("fix", Some(ChatState::Working))).await?,
        ["Fix the Login bug"]
    );
    // `%` and `_` are literal.
    assert_eq!(titles(&store, query("%", None)).await?, ["100% done"]);
    assert_eq!(titles(&store, query("n_b", None)).await?, ["plan_b"]);
    assert_eq!(
        store.count_chat_states(Some("%"), None, None).await?,
        counts(1, 0, 0, 1, 0)
    );
    // Blank is no filter.
    assert_eq!(
        store
            .count_chat_states(Some("  "), None, None)
            .await?
            .active,
        4
    );
    Ok(())
}

#[tokio::test]
async fn the_project_filter_follows_the_chats_checkouts_into_a_projects_repositories()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut checkouts = Vec::new();
    for (n, name) in ["apex", "web"].into_iter().enumerate() {
        let repository = store
            .register_repository(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: format!("/w/{n}"),
                branch: Some(format!("branch-{n}")),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        checkouts.push((repository, checkout));
    }
    let project: ProjectId = store
        .create_project(NewProject {
            name: "Platform".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    store.link_repository(project, checkouts[0].0.id).await?;

    let (in_project, _) = working(&store, "in the project").await?;
    // `working` makes a chat with no targets: make the targeted ones by hand.
    drop(in_project);
    let apex = chat(&store, "apex work", vec![checkouts[0].1.id]).await?;
    chat(&store, "web work", vec![checkouts[1].1.id]).await?;
    let archived = chat(&store, "apex archived", vec![checkouts[0].1.id]).await?;
    store.archive_chat(archived.id).await?;

    assert_eq!(store.count_chat_states(None, None, None).await?.active, 3);
    assert_eq!(
        store.count_chat_states(None, Some(project), None).await?,
        counts(1, 0, 0, 1, 1),
        "only the chats working in the project's repositories, archived ones counted apart"
    );
    assert_eq!(
        store
            .count_chat_states(Some("web"), Some(project), None)
            .await?,
        counts(0, 0, 0, 0, 0),
        "the title and the project filters both apply"
    );
    let in_project = ChatPageQuery {
        project_id: Some(project),
        ..ChatPageQuery::default()
    };
    assert_eq!(titles(&store, in_project).await?, ["apex work"]);

    // The row names where it works: the project, else the repository, and the branch.
    let item = store.chat_items(vec![apex]).await?.remove(0);
    let place = item.detail.place.expect("place");
    assert_eq!(
        (place.project.as_deref(), place.branch.as_deref()),
        (Some("Platform"), Some("branch-0"))
    );
    let other = store
        .chat_items(vec![
            store
                .query_chats(ChatPageQuery {
                    title: Some("web".to_owned()),
                    limit: 5,
                    ..ChatPageQuery::default()
                })
                .await?
                .items
                .remove(0),
        ])
        .await?
        .remove(0);
    assert_eq!(
        other.detail.place.and_then(|p| p.project).as_deref(),
        Some("web")
    );
    Ok(())
}

#[tokio::test]
async fn the_repository_filter_keeps_the_chats_with_a_checkout_of_it_alone_and_with_a_project()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut repos = Vec::new();
    for (n, name) in ["apex", "web"].into_iter().enumerate() {
        let repository = store
            .register_repository(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let mut checkouts = Vec::new();
        for (k, kind) in [CheckoutKind::Primary, CheckoutKind::Worktree]
            .into_iter()
            .enumerate()
        {
            checkouts.push(
                store
                    .register_checkout(NewCheckout {
                        repository_id: repository.id,
                        kind,
                        path: format!("/w/{n}/{k}"),
                        branch: Some(format!("branch-{n}-{k}")),
                        display_name: None,
                        foreign_skill_injection_enabled: false,
                        managed: false,
                    })
                    .await?
                    .id,
            );
        }
        repos.push((repository.id, checkouts));
    }
    let (apex, web) = (repos[0].0, repos[1].0);
    let project: ProjectId = store
        .create_project(NewProject {
            name: "Platform".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project
        .id;
    store.link_repository(project, web).await?;

    chat(&store, "apex primary", vec![repos[0].1[0]]).await?;
    chat(&store, "apex worktree", vec![repos[0].1[1]]).await?;
    chat(&store, "both", vec![repos[1].1[0], repos[0].1[0]]).await?;
    chat(&store, "web only", vec![repos[1].1[1]]).await?;
    chat(&store, "nowhere", Vec::new()).await?;
    let archived = chat(&store, "apex archived", vec![repos[0].1[1]]).await?;
    store.archive_chat(archived.id).await?;

    let in_repo = |repository, project| ChatPageQuery {
        repository_id: Some(repository),
        project_id: project,
        sort: ChatSort::Title,
        ..ChatPageQuery::default()
    };
    assert_eq!(
        titles(&store, in_repo(apex, None)).await?,
        ["apex primary", "apex worktree", "both"],
        "any target that is a checkout of the repository, primary or worktree"
    );
    assert_eq!(
        store.count_chat_states(None, None, Some(apex)).await?,
        counts(3, 0, 0, 3, 1),
        "the counts follow the filter, archived ones counted apart"
    );
    assert_eq!(
        store
            .count_chat_states(Some("worktree"), None, Some(apex))
            .await?,
        counts(1, 0, 0, 1, 0),
        "the title and the repository filters both apply"
    );

    // Combined with a project (which links only web): the chats in both.
    assert_eq!(
        titles(&store, in_repo(apex, Some(project))).await?,
        ["both"]
    );
    assert_eq!(
        store
            .count_chat_states(None, Some(project), Some(apex))
            .await?,
        counts(1, 0, 0, 1, 0)
    );
    assert_eq!(
        titles(&store, in_repo(web, Some(project))).await?,
        ["both", "web only"]
    );
    Ok(())
}

#[tokio::test]
async fn each_sort_pages_with_its_own_cursor_pinned_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let mut made = Vec::new();
    for title in ["delta", "Alpha", "charlie", "Bravo", "echo"] {
        made.push(chat(&store, title, Vec::new()).await?);
    }
    // Touch the oldest so "updated" differs from "created", and pin one.
    let (touched, turn) = {
        let turn = turn(&store, made[0].id).await?;
        (made[0].clone(), turn)
    };
    store.start_chat_turn(turn.id).await?;
    store.pin_chat(made[4].id, true).await?;

    let page = |sort| ChatPageQuery {
        sort,
        ..ChatPageQuery::default()
    };
    // Updated: pinned, then the chat that just ran, then the rest newest first.
    assert_eq!(
        titles(&store, page(ChatSort::Updated)).await?,
        ["echo", "delta", "Bravo", "charlie", "Alpha"]
    );
    // Created: pinned, then newest created first.
    assert_eq!(
        titles(&store, page(ChatSort::Created)).await?,
        ["echo", "Bravo", "charlie", "Alpha", "delta"]
    );
    // Title: pinned, then A to Z ignoring case.
    assert_eq!(
        titles(&store, page(ChatSort::Title)).await?,
        ["echo", "Alpha", "Bravo", "charlie", "delta"]
    );

    // Keyset paging under the title sort, two at a time, loses and repeats nothing.
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let rows = store
            .query_chats(ChatPageQuery {
                after,
                limit: 2,
                sort: ChatSort::Title,
                ..ChatPageQuery::default()
            })
            .await?;
        seen.extend(rows.items.into_iter().map(|c| c.title));
        after = rows.next;
        if after.is_none() {
            break;
        }
    }
    assert_eq!(seen, ["echo", "Alpha", "Bravo", "charlie", "delta"]);

    // A cursor of one sort is refused under another.
    let first = store
        .query_chats(ChatPageQuery {
            limit: 1,
            sort: ChatSort::Title,
            ..ChatPageQuery::default()
        })
        .await?;
    let err = store
        .query_chats(ChatPageQuery {
            after: first.next,
            limit: 1,
            sort: ChatSort::Created,
            ..ChatPageQuery::default()
        })
        .await;
    assert!(err.is_err());
    drop(touched);
    Ok(())
}
