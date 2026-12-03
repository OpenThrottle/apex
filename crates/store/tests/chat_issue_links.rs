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
