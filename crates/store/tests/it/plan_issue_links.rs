//! Issues linked to a plan against a real SQLite file: the upsert, unlinking, cascades, and plans
//! in an issue's linked work ahead of its threads.

use ot_store::Store;
use ot_store::domain::{
    ChatAccess, IssueState, IssueSummary, IssueTrackerKind, LinkedWorkEntry, NewChat, NewPlan,
    NewRepository, NewTask, TaskPatch, WorkStatus,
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

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        author: "visormatt".to_owned(),
        category: "feature".to_owned(),
        ..NewPlan::default()
    }
}

async fn open() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

#[tokio::test]
async fn links_upsert_list_and_unlink() -> anyhow::Result<()> {
    let (_dir, store) = open().await?;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let plan = store.create_plan(new_plan("Fix the crash")).await?;

    let links = store
        .link_plan_issue(plan.id, repo.id, &issue("42", "Crash"))
        .await?;
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].display_key, "#42");
    assert_eq!(links[0].tracker, IssueTrackerKind::GitHub);
    let first_linked = links[0].linked_at;
    store
        .link_plan_issue(plan.id, repo.id, &issue("7", "Docs"))
        .await?;
    let links = store
        .link_plan_issue(plan.id, repo.id, &issue("42", "Crash on launch"))
        .await?;
    assert_eq!(
        links.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["42", "7"],
        "linking again keeps the first link's place"
    );
    assert_eq!(links[0].title, "Crash on launch");
    assert_eq!(links[0].linked_at, first_linked);

    let links = store.unlink_plan_issue(plan.id, repo.id, "42").await?;
    assert_eq!(
        links.iter().map(|l| l.key.as_str()).collect::<Vec<_>>(),
        ["7"]
    );
    let links = store.unlink_plan_issue(plan.id, repo.id, "42").await?;
    assert_eq!(links.len(), 1, "unlinking again is a no-op");

    // An issue can have several plans.
    let other = store.create_plan(new_plan("Another go")).await?;
    store
        .link_plan_issue(other.id, repo.id, &issue("7", "Docs"))
        .await?;
    assert_eq!(store.plan_issue_links(other.id).await?.len(), 1);

    // Deleting a plan takes its links; deleting the repository takes the rest.
    store.delete_plan(plan.id).await?;
    assert!(store.plan_issue_links(plan.id).await?.is_empty());
    store.delete_repository(repo.id).await?;
    assert!(store.plan_issue_links(other.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn linked_work_lists_plans_before_threads() -> anyhow::Result<()> {
    let (_dir, store) = open().await?;
    let repo = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "A thread".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::default(),
            targets: Vec::new(),
        })
        .await?;
    // The thread is linked before either plan, and still comes after them.
    store
        .link_chat_issue(chat.id, repo.id, &issue("42", "Crash"))
        .await?;

    let older = store.create_plan(new_plan("Older plan")).await?;
    let statuses = [
        WorkStatus::Completed,
        WorkStatus::Skipped,
        WorkStatus::Promoted,
        WorkStatus::Canceled,
        WorkStatus::InProgress,
        WorkStatus::Pending,
        WorkStatus::Backlog,
    ];
    for (i, status) in statuses.into_iter().enumerate() {
        let task = store
            .create_task(NewTask::new(older.id, format!("t{i}")))
            .await?;
        if status != WorkStatus::Pending {
            store
                .update_task(task.id, TaskPatch::status(status))
                .await?;
        }
    }
    store
        .link_plan_issue(older.id, repo.id, &issue("42", "Crash"))
        .await?;
    let newer = store.create_plan(new_plan("Newer plan")).await?;
    store
        .link_plan_issue(newer.id, repo.id, &issue("42", "Crash"))
        .await?;
    store
        .link_plan_issue(newer.id, repo.id, &issue("7", "Docs"))
        .await?;

    let keys = ["42", "7", "99"].map(str::to_owned);
    let work = store.linked_work(repo.id, &keys).await?;
    assert_eq!(work.len(), 3);
    assert!(work[2].entries.is_empty());

    let entries = &work[0].entries;
    assert_eq!(entries.len(), 3);
    let LinkedWorkEntry::Plan {
        plan_id,
        title,
        status,
        completed_tasks,
        total_tasks,
        linked_at,
    } = &entries[0]
    else {
        panic!("a plan first: {entries:?}");
    };
    assert_eq!((*plan_id, title.as_str()), (older.id, "Older plan"));
    assert_eq!(*status, WorkStatus::Pending);
    assert_eq!((*completed_tasks, *total_tasks), (4, 7));
    assert!(linked_at.is_some());
    let LinkedWorkEntry::Plan {
        plan_id,
        completed_tasks,
        total_tasks,
        ..
    } = &entries[1]
    else {
        panic!("the newer plan second: {entries:?}");
    };
    assert_eq!(*plan_id, newer.id);
    assert_eq!((*completed_tasks, *total_tasks), (0, 0));
    assert!(
        matches!(&entries[2], LinkedWorkEntry::Thread { chat_id, .. } if *chat_id == chat.id),
        "the thread last: {entries:?}"
    );

    assert!(matches!(
        work[1].entries.as_slice(),
        [LinkedWorkEntry::Plan { plan_id, .. }] if *plan_id == newer.id
    ));
    Ok(())
}
