//! A merged pull request is recorded once, for a chat's and for a plan run's (OT plan 700f39eb),
//! and the `pr_watch` reads list only the unmerged ones inside their cut-off.

use ot_api::Change;
use ot_api::domain::{
    CheckoutId, CheckoutKind, NewChat, NewCheckout, NewPlan, NewRepository, PlanId, Repository,
    RunStatus, UnixMillis,
};
use ot_store::{ChatStreamItem, Store, UnmergedChatPullRequest};

const APP_PR: &str = "https://github.com/acme/app/pull/1";

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

async fn repository(store: &Store) -> anyhow::Result<(Repository, CheckoutId)> {
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/acme/app".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/w/app".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repository, checkout.id))
}

fn chat(targets: Vec<CheckoutId>) -> NewChat {
    NewChat {
        id: None,
        title: "t".to_owned(),
        title_set_by_user: true,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access: ot_api::domain::ChatAccess::Supervised,
        targets,
    }
}

async fn plan(store: &Store) -> anyhow::Result<PlanId> {
    Ok(store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "feature".to_owned(),
            ..NewPlan::default()
        })
        .await?
        .id)
}

fn drain_list_changes(list: &mut tokio::sync::broadcast::Receiver<ChatStreamItem>) -> usize {
    let mut heard = 0;
    while let Ok(item) = list.try_recv() {
        if matches!(item, ChatStreamItem::ListChanged(_)) {
            heard += 1;
        }
    }
    heard
}

#[tokio::test]
async fn a_chats_merge_is_recorded_and_published_once() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (app, checkout) = repository(&store).await?;
    let chat = store.create_chat(chat(vec![checkout])).await?;
    store
        .upsert_chat_pull_request(chat.id, app.id, APP_PR, Some(1))
        .await?;
    let mut list = store.subscribe_chat_list();

    assert!(
        store
            .set_chat_pr_merged(chat.id, app.id, APP_PR, UnixMillis(5))
            .await?
    );
    assert_eq!(drain_list_changes(&mut list), 1);
    let read = store.chat_pull_requests(chat.id).await?;
    assert_eq!(read[0].merged_at, Some(UnixMillis(5)));

    // Again: nothing changes and nothing is published.
    assert!(
        !store
            .set_chat_pr_merged(chat.id, app.id, APP_PR, UnixMillis(9))
            .await?
    );
    assert_eq!(drain_list_changes(&mut list), 0);
    assert_eq!(
        store.chat_pull_requests(chat.id).await?[0].merged_at,
        Some(UnixMillis(5))
    );

    // Another address for the row is not this merge.
    assert!(
        !store
            .set_chat_pr_merged(
                chat.id,
                app.id,
                "https://github.com/acme/app/pull/2",
                UnixMillis(9)
            )
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn a_new_address_clears_the_merge_and_a_fork_copies_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (app, checkout) = repository(&store).await?;
    let chat = store.create_chat(chat(vec![checkout])).await?;
    store
        .upsert_chat_pull_request(chat.id, app.id, APP_PR, Some(1))
        .await?;
    store
        .set_chat_pr_merged(chat.id, app.id, APP_PR, UnixMillis(5))
        .await?;

    store.set_chat_resume_session(chat.id, "session-1").await?;
    let fork = store.fork_chat(chat.id).await?;
    assert_eq!(fork.pull_requests[0].merged_at, Some(UnixMillis(5)));

    // The same address again keeps it.
    store
        .upsert_chat_pull_request(chat.id, app.id, APP_PR, Some(1))
        .await?;
    assert_eq!(
        store.chat_pull_requests(chat.id).await?[0].merged_at,
        Some(UnixMillis(5))
    );
    // A turn's agent opening another one clears it.
    store
        .set_chat_pr_url(chat.id, "https://github.com/acme/app/pull/2")
        .await?;
    let read = store.chat_pull_requests(chat.id).await?;
    assert_eq!(read[0].url, "https://github.com/acme/app/pull/2");
    assert_eq!(read[0].merged_at, None);
    Ok(())
}

#[tokio::test]
async fn the_unmerged_chat_read_honours_the_cut_off_and_skips_merged_rows() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (app, checkout) = repository(&store).await?;
    let merged = store.create_chat(chat(vec![checkout])).await?;
    let open = store.create_chat(chat(vec![checkout])).await?;
    store
        .upsert_chat_pull_request(merged.id, app.id, APP_PR, Some(1))
        .await?;
    store
        .upsert_chat_pull_request(open.id, app.id, "https://github.com/acme/app/pull/3", None)
        .await?;
    store
        .set_chat_pr_merged(merged.id, app.id, APP_PR, UnixMillis(5))
        .await?;

    let unmerged = store.unmerged_chat_pull_requests(UnixMillis(0)).await?;
    let linked_at = unmerged
        .first()
        .map_or(UnixMillis(0), |link| link.linked_at);
    let active_at = store
        .get_chat(open.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no chat"))?
        .updated_at;
    assert_eq!(
        unmerged,
        [UnmergedChatPullRequest {
            chat_id: open.id,
            repository_id: app.id,
            url: "https://github.com/acme/app/pull/3".to_owned(),
            number: None,
            branch: String::new(),
            linked_at,
            imported: false,
            active_at,
        }]
    );
    let future = UnixMillis(UnixMillis::now().0 + 60_000);
    assert!(store.unmerged_chat_pull_requests(future).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_runs_merge_is_recorded_once_and_the_read_skips_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let (app, _) = repository(&store).await?;
    let plan_id = plan(&store).await?;
    let run = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    store.set_run_checkout(run.id, "/w/app/.wt/feat").await?;
    // An open run is not watched yet.
    store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "c".to_owned())
        .await?;
    let no_pr = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "d".to_owned())
        .await?;

    // One without a pull request never is.
    store
        .settle_run(no_pr.id, RunStatus::Completed, None, None, None, None)
        .await?;
    assert!(
        store
            .unmerged_run_pull_requests(UnixMillis(0))
            .await?
            .is_empty()
    );
    assert_eq!(
        store
            .set_run_pr_merged(no_pr.id, APP_PR, UnixMillis(5))
            .await?,
        None
    );

    store
        .settle_run(run.id, RunStatus::Completed, None, Some(7), None, None)
        .await?;
    let unmerged = store.unmerged_run_pull_requests(UnixMillis(0)).await?;
    assert_eq!(unmerged.len(), 1);
    assert_eq!(
        (
            unmerged[0].run_id,
            unmerged[0].plan_id,
            unmerged[0].pr_number
        ),
        (run.id, plan_id, 7)
    );
    assert_eq!(unmerged[0].repository_id, Some(app.id));
    let future = UnixMillis(UnixMillis::now().0 + 60_000);
    assert!(store.unmerged_run_pull_requests(future).await?.is_empty());

    let since = store.latest_event_id().await?;
    let mut changes = store.subscribe_changes();
    let merged = store
        .set_run_pr_merged(run.id, APP_PR, UnixMillis(5))
        .await?
        .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
    assert_eq!(merged.pr_url.as_deref(), Some(APP_PR));
    assert_eq!(merged.pr_merged_at, Some(UnixMillis(5)));
    assert_eq!(
        store
            .set_run_pr_merged(run.id, APP_PR, UnixMillis(9))
            .await?,
        None
    );
    assert!(
        store
            .unmerged_run_pull_requests(UnixMillis(0))
            .await?
            .is_empty()
    );

    // One `PlanRunsChanged` was published and replays by `since`; the repeat recorded none.
    let heard = changes.try_recv()?;
    assert_eq!(heard.change, Change::PlanRunsChanged(plan_id));
    assert!(changes.try_recv().is_err());
    let replayed = store.changes_after(since, 10).await?;
    assert_eq!(
        replayed
            .iter()
            .map(|event| event.change)
            .collect::<Vec<_>>(),
        [Change::PlanRunsChanged(plan_id)]
    );
    Ok(())
}

/// A run that opened a pull request keeps the forge's address from the moment it settles, so its
/// draft PR can be linked before it merges; one that opened none keeps no address.
#[tokio::test]
async fn a_settled_run_keeps_the_address_of_the_pull_request_it_opened() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan_id = plan(&store).await?;
    let opened = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
        .await?;
    let none = store
        .register_run(plan_id, "claude".to_owned(), "m".to_owned(), "c".to_owned())
        .await?;

    let settled = store
        .settle_run(
            opened.id,
            RunStatus::Completed,
            Some("abc"),
            Some(1),
            Some(APP_PR),
            None,
        )
        .await?;
    assert_eq!(
        (settled.pr_number, settled.pr_url.as_deref()),
        (Some(1), Some(APP_PR))
    );
    assert_eq!(settled.pr_merged_at, None);
    let read = store
        .get_run(opened.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("run gone"))?;
    assert_eq!(read.pr_url.as_deref(), Some(APP_PR));

    let settled = store
        .settle_run(none.id, RunStatus::Failed, None, None, None, Some("boom"))
        .await?;
    assert_eq!((settled.pr_number, settled.pr_url), (None, None));

    // The merge still records its time; the address is the same one.
    let merged = store
        .set_run_pr_merged(opened.id, APP_PR, UnixMillis(5))
        .await?
        .ok_or_else(|| anyhow::anyhow!("not recorded"))?;
    assert_eq!(merged.pr_url.as_deref(), Some(APP_PR));
    assert_eq!(merged.pr_merged_at, Some(UnixMillis(5)));
    Ok(())
}
