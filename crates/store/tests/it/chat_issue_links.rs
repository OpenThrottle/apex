//! Issues linked to a chat against a real SQLite file: the upsert, sending, unlinking and what a
//! soft delete keeps.

use ot_store::Store;
use ot_store::domain::{
    ChatAccess, IssueState, IssueSummary, IssueTrackerKind, NewChat, NewRepository,
};

fn issue(key: &str, title: &str) -> IssueSummary {
    IssueSummary {
        tracker: IssueTrackerKind::GitHub,
        key: key.to_owned(),
        title: title.to_owned(),
        state: IssueState::open(),
        assignees: Vec::new(),
        labels: Vec::new(),
        url: format!("https://github.com/o/r/issues/{key}"),
        updated_at: None,
        created_at: None,
        opened_by: None,
        priority: None,
        project: None,
        cycle: None,
        estimate: None,
        parent: None,
    }
}

#[tokio::test]
async fn links_upsert_list_send_and_unlink() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: Vec::new(),
        })
        .await?;
    let links = store
        .link_chat_issue(chat.id, repo.id, &issue("42", "Crash"))
        .await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].display_key, "#42");
    assert!(!links[0].sent);
    let first_linked = links[0].linked_at;
    store
        .link_chat_issue(chat.id, repo.id, &issue("7", "Docs"))
        .await?;
    let links = store
        .link_chat_issue(chat.id, repo.id, &issue("42", "Crash on launch"))
        .await?;
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].key, "42");
    assert_eq!(links[0].title, "Crash on launch");
    assert_eq!(links[0].linked_at, first_linked);

    store
        .mark_chat_issue_links_sent(chat.id, &[(repo.id, "42".to_owned())])
        .await?;
    let unsent = store.unsent_chat_issue_links(chat.id).await?;
    assert_eq!(
        unsent.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["7"]
    );
    let links = store
        .link_chat_issue(chat.id, repo.id, &issue("42", "Again"))
        .await?;
    assert!(links[0].sent, "linking again keeps it sent");

    let links = store.unlink_chat_issue(chat.id, repo.id, "42").await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].key, "7");

    // A soft delete keeps the links.
    store.delete_chat(chat.id).await?;
    assert_eq!(store.chat_issue_links(chat.id).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn linked_work_reads_every_thread_of_each_key_in_one_call() -> anyhow::Result<()> {
    use ot_store::domain::{LinkedThreadPullRequestState, LinkedWorkEntry, UnixMillis};

    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let new_chat = |title: &str| NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: false,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::default(),
        targets: Vec::new(),
    };
    let first = store.create_chat(new_chat("First try")).await?;
    let second = store.create_chat(new_chat("Second try")).await?;
    store
        .link_chat_issue(first.id, repo.id, &issue("42", "Crash"))
        .await?;
    store
        .link_chat_issue(second.id, repo.id, &issue("42", "Crash"))
        .await?;
    store
        .link_chat_issue(second.id, repo.id, &issue("7", "Docs"))
        .await?;
    let third = store.create_chat(new_chat("No pull request")).await?;
    store
        .link_chat_issue(third.id, repo.id, &issue("5", "Lint"))
        .await?;
    let url = "https://github.com/o/r/pull/9";
    store
        .upsert_chat_pull_request(first.id, repo.id, url, Some(9))
        .await?;
    store
        .set_chat_pr_merged(first.id, repo.id, url, UnixMillis(5))
        .await?;
    store
        .upsert_chat_pull_request(second.id, repo.id, "https://github.com/o/r/pull/10", None)
        .await?;

    let keys = ["99", "42", "7", "5"].map(str::to_owned);
    let work = store.linked_work(repo.id, &keys).await?;
    assert_eq!(
        work.iter().map(|w| w.key.as_str()).collect::<Vec<_>>(),
        ["99", "42", "7", "5"]
    );
    // An issue with no links has no entries.
    assert!(work[0].entries.is_empty());

    // Two threads, one with a merged pull request and one with an open one.
    assert_eq!(work[1].entries.len(), 2);
    let LinkedWorkEntry::Thread {
        chat_id,
        title,
        state,
        pull_request,
        linked_at,
    } = &work[1].entries[0]
    else {
        panic!("a thread");
    };
    assert_eq!((*chat_id, title.as_str()), (first.id, "First try"));
    // The link time and the pull request's time come with it, for the issue's activity.
    assert!(linked_at.is_some());
    assert_eq!(*state, ot_store::domain::ChatState::Idle);
    let merged = pull_request.as_ref().expect("a pull request");
    assert_eq!(merged.url, url);
    assert_eq!(merged.state, LinkedThreadPullRequestState::Merged);
    assert!(merged.opened_at.is_some());
    let LinkedWorkEntry::Thread {
        title: second_title,
        pull_request: open,
        ..
    } = &work[1].entries[1]
    else {
        panic!("a thread");
    };
    assert_eq!(second_title, "Second try");
    assert_eq!(
        open.as_ref().map(|pr| pr.state),
        Some(LinkedThreadPullRequestState::Open)
    );

    // One thread, no pull request.
    assert_eq!(work[3].entries.len(), 1);
    let LinkedWorkEntry::Thread { pull_request, .. } = &work[3].entries[0] else {
        panic!("a thread");
    };
    assert!(pull_request.is_none());

    // Another repository's keys do not match, and a deleted chat drops out.
    store.delete_chat(first.id).await?;
    let work = store.linked_work(repo.id, &keys[1..2]).await?;
    assert_eq!(work[0].entries.len(), 1);
    assert!(store.linked_work(repo.id, &[]).await?.is_empty());
    Ok(())
}
