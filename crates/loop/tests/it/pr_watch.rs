//! The pull request watch (OT plan 700f39eb) against a temporary store and a fake forge: it records
//! a merged chat or run pull request once, and skips what it cannot or should not ask about.

use std::sync::Arc;
use std::time::Duration;

use ot_loop::{
    BoxFuture, FailedCheck, FakeForge, ForgeRegistry, PrWatchConfig, PrWatchEvent, PrWatchSink,
    PrWatchSubject, PullRequestActivity, PullRequestReviewNote, PullRequestState,
    PullRequestWatcher, WatchReport,
};
use ot_store::domain::{
    ChatAccess, ChatId, CheckoutKind, NewChat, NewCheckout, NewPlan, NewRepository, PlanId,
    Repository, RunId, RunStatus,
};
use ot_store::{Change, ChatStreamItem, Store};
use tokio_util::sync::CancellationToken;

const CHAT_PR: &str = "https://github.com/acme/app/pull/4";
const RUN_PR: &str = "https://github.com/acme/app/pull/7";

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    repository: Repository,
    forge: Arc<FakeForge>,
}

impl Fixture {
    fn watcher(&self, config: PrWatchConfig) -> PullRequestWatcher {
        let registry = Arc::new(ForgeRegistry::fake_with(
            self.store.clone(),
            self.forge.clone(),
        ));
        PullRequestWatcher::new(self.store.clone(), registry, config)
    }

    async fn watch(&self) -> anyhow::Result<WatchReport> {
        Ok(self
            .watcher(PrWatchConfig::default())
            .watch(&CancellationToken::new())
            .await?)
    }

    async fn chat_with_pull_request(
        &self,
        url: &str,
        number: Option<i64>,
    ) -> anyhow::Result<ChatId> {
        let checkout = self
            .store
            .list_checkouts(Some(self.repository.id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no checkout"))?;
        let chat = self
            .store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: vec![checkout.id],
            })
            .await?;
        self.store
            .upsert_chat_pull_request(chat.id, self.repository.id, url, number)
            .await?;
        Ok(chat.id)
    }

    async fn settled_run(&self, pr_number: i64) -> anyhow::Result<(PlanId, RunId)> {
        let plan = self
            .store
            .create_plan(NewPlan {
                title: "p".to_owned(),
                author: "visormatt".to_owned(),
                category: "feature".to_owned(),
                repository_id: Some(self.repository.id.to_string()),
                ..NewPlan::default()
            })
            .await?;
        let run = self
            .store
            .register_run(plan.id, "claude".to_owned(), "m".to_owned(), "b".to_owned())
            .await?;
        self.store
            .settle_run(
                run.id,
                RunStatus::Completed,
                None,
                Some(pr_number),
                None,
                None,
            )
            .await?;
        Ok((plan.id, run.id))
    }
}

async fn fixture_with(forge: FakeForge) -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let primary = dir.path().join("app");
    std::fs::create_dir_all(&primary)?;
    let repository = store
        .register_repository(NewRepository {
            name: "app".to_owned(),
            remote_url: Some("https://github.com/acme/app".to_owned()),
            ..NewRepository::default()
        })
        .await?;
    store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: primary.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(Fixture {
        _dir: dir,
        store,
        repository,
        forge: Arc::new(forge),
    })
}

async fn fixture() -> anyhow::Result<Fixture> {
    fixture_with(FakeForge::default()).await
}

fn list_changes(list: &mut tokio::sync::broadcast::Receiver<ChatStreamItem>) -> usize {
    let mut heard = 0;
    while let Ok(item) = list.try_recv() {
        if matches!(item, ChatStreamItem::ListChanged(_)) {
            heard += 1;
        }
    }
    heard
}

#[tokio::test]
async fn an_open_pull_request_records_nothing() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let chat = fx.chat_with_pull_request(CHAT_PR, None).await?;
    fx.forge
        .set_numbered_pull_request(4, PullRequestState::Open, CHAT_PR);
    let (_, run) = fx.settled_run(7).await?;
    fx.forge
        .set_numbered_pull_request(7, PullRequestState::Closed, RUN_PR);

    let report = fx.watch().await?;
    assert_eq!((report.asked, report.merged), (2, 0));
    assert_eq!(fx.store.chat_pull_requests(chat).await?[0].merged_at, None);
    let run = fx
        .store
        .get_run(run)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!((run.pr_url, run.pr_merged_at), (None, None));
    Ok(())
}

#[tokio::test]
async fn a_merged_chat_pull_request_is_recorded_and_told_once() -> anyhow::Result<()> {
    let fx = fixture().await?;
    // No number stored: it comes from the URL.
    let chat = fx.chat_with_pull_request(CHAT_PR, None).await?;
    fx.forge
        .set_numbered_pull_request(4, PullRequestState::Merged, CHAT_PR);
    let mut list = fx.store.subscribe_chat_list();

    let report = fx.watch().await?;
    assert_eq!((report.asked, report.merged), (1, 1));
    assert!(
        fx.store.chat_pull_requests(chat).await?[0]
            .merged_at
            .is_some()
    );
    assert_eq!(list_changes(&mut list), 1);

    // A second pass does not ask again, and tells nobody.
    let again = fx.watch().await?;
    assert_eq!(again, WatchReport::default());
    assert_eq!(list_changes(&mut list), 0);
    assert_eq!(fx.forge.asked(), [4]);
    Ok(())
}

#[tokio::test]
async fn a_merged_run_pull_request_is_recorded_with_one_plan_runs_change() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let (plan, run) = fx.settled_run(7).await?;
    fx.forge
        .set_numbered_pull_request(7, PullRequestState::Merged, RUN_PR);
    let since = fx.store.latest_event_id().await?;

    let report = fx.watch().await?;
    assert_eq!((report.asked, report.merged), (1, 1));
    let read = fx
        .store
        .get_run(run)
        .await?
        .ok_or_else(|| anyhow::anyhow!("gone"))?;
    assert_eq!(read.pr_url.as_deref(), Some(RUN_PR));
    assert!(read.pr_merged_at.is_some());

    assert_eq!(fx.watch().await?, WatchReport::default());
    let changes: Vec<_> = fx
        .store
        .changes_after(since, 10)
        .await?
        .into_iter()
        .map(|event| event.change)
        .collect();
    assert_eq!(changes, [Change::PlanRunsChanged(plan)]);
    Ok(())
}

#[tokio::test]
async fn an_unreachable_forge_is_a_skip_not_a_failure() -> anyhow::Result<()> {
    let fx = fixture_with(FakeForge::unreachable()).await?;
    let chat = fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    fx.settled_run(7).await?;

    let report = fx.watch().await?;
    assert_eq!((report.asked, report.merged, report.skipped), (2, 0, 2));
    assert_eq!(fx.store.chat_pull_requests(chat).await?[0].merged_at, None);
    Ok(())
}

#[tokio::test]
async fn an_answer_about_another_pull_request_is_skipped() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let chat = fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    // Number 4 in the asked repository is someone else's pull request.
    fx.forge.set_numbered_pull_request(
        4,
        PullRequestState::Merged,
        "https://github.com/acme/other/pull/4",
    );

    let report = fx.watch().await?;
    assert_eq!((report.asked, report.merged, report.skipped), (1, 0, 1));
    assert_eq!(fx.store.chat_pull_requests(chat).await?[0].merged_at, None);
    Ok(())
}

#[tokio::test]
async fn pull_requests_past_the_cut_off_are_not_asked() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    fx.settled_run(7).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    let report = fx
        .watcher(PrWatchConfig {
            max_age: Duration::from_millis(1),
        })
        .watch(&CancellationToken::new())
        .await?;
    assert_eq!(report, WatchReport::default());
    assert!(fx.forge.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_cancelled_watch_stops() -> anyhow::Result<()> {
    let fx = fixture().await?;
    fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = fx.watcher(PrWatchConfig::default()).watch(&cancel).await;
    assert!(matches!(stopped, Err(ot_loop::WatchError::Cancelled)));
    Ok(())
}

/// Records what the watch sends: the messages that woke a thread and every notification.
#[derive(Debug, Default)]
struct Recorder {
    woken: std::sync::Mutex<Vec<(ChatId, String)>>,
    notified: std::sync::Mutex<Vec<(PrWatchSubject, String, bool)>>,
}

impl PrWatchSink for Recorder {
    fn wake(&self, chat_id: ChatId, message: String) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.woken
                .lock()
                .map_err(|e| e.to_string())?
                .push((chat_id, message));
            Ok(())
        })
    }

    fn notify<'a>(
        &'a self,
        subject: PrWatchSubject,
        event: &'a PrWatchEvent,
        woke: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let Ok(mut notified) = self.notified.lock() {
                notified.push((subject, event.key.clone(), woke));
            }
        })
    }
}

impl Recorder {
    fn woken(&self) -> Vec<(ChatId, String)> {
        self.woken.lock().map(|w| w.clone()).unwrap_or_default()
    }

    fn notified(&self) -> Vec<(PrWatchSubject, String, bool)> {
        self.notified.lock().map(|n| n.clone()).unwrap_or_default()
    }
}

impl Fixture {
    async fn watch_with(&self, sink: &Arc<Recorder>) -> anyhow::Result<WatchReport> {
        let watcher = self
            .watcher(PrWatchConfig::default())
            .with_sink(sink.clone());
        Ok(watcher.watch(&CancellationToken::new()).await?)
    }
}

fn activity(head: &str) -> PullRequestActivity {
    PullRequestActivity {
        head_sha: head.to_owned(),
        viewer: Some("agent-user".to_owned()),
        ..PullRequestActivity::default()
    }
}

fn red(name: &str) -> FailedCheck {
    FailedCheck {
        name: name.to_owned(),
        summary: Some("failure".to_owned()),
        url: Some("https://ci.invalid/run/1".to_owned()),
    }
}

fn note(id: &str, author: &str) -> PullRequestReviewNote {
    PullRequestReviewNote {
        id: id.to_owned(),
        author: author.to_owned(),
        verdict: Some("CHANGES_REQUESTED".to_owned()),
        body: "please rename this".to_owned(),
        url: Some("https://github.com/acme/app/pull/4#r1".to_owned()),
    }
}

#[tokio::test]
async fn each_failed_check_review_and_conflict_wakes_the_thread_once() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let chat = fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    fx.forge
        .set_numbered_pull_request(4, PullRequestState::Open, CHAT_PR);
    let sink = Arc::new(Recorder::default());

    // First look: a red check and a review already there are not news.
    let mut before = activity("aaa");
    before.failed_checks.push(red("old"));
    before.reviews.push(note("review:0", "bob"));
    fx.forge.set_activity(4, before.clone());
    let first = fx.watch_with(&sink).await?;
    assert_eq!((first.events, first.woken), (0, 0));

    // Second cycle: a new failure, a review from someone else, the agent's own comment, a
    // conflict.
    let mut after = before;
    after.failed_checks.push(red("tests"));
    after.reviews.push(note("review:1", "alice"));
    after.reviews.push(note("comment:2", "agent-user"));
    after.conflicting = true;
    fx.forge.set_activity(4, after);
    let second = fx.watch_with(&sink).await?;
    assert_eq!((second.events, second.woken), (3, 3));
    let woken = sink.woken();
    assert_eq!(woken.len(), 3);
    assert!(woken.iter().all(|(id, _)| *id == chat));
    assert!(woken[0].1.contains("tests") && woken[0].1.contains("https://ci.invalid/run/1"));
    assert!(woken[1].1.contains("alice") && woken[1].1.contains("please rename this"));
    assert!(woken[2].1.contains("conflicts"));

    // Third cycle, nothing changed: no event twice.
    let third = fx.watch_with(&sink).await?;
    assert_eq!((third.events, third.woken), (0, 0));
    assert_eq!(sink.woken().len(), 3);
    assert_eq!(sink.notified().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_thread_with_the_switch_off_is_told_but_not_woken() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let chat = fx.chat_with_pull_request(CHAT_PR, Some(4)).await?;
    fx.store.set_chat_wake_on_pr(chat, false).await?;
    fx.forge
        .set_numbered_pull_request(4, PullRequestState::Open, CHAT_PR);
    let sink = Arc::new(Recorder::default());
    fx.forge.set_activity(4, activity("aaa"));
    fx.watch_with(&sink).await?;

    let mut next = activity("aaa");
    next.failed_checks.push(red("tests"));
    fx.forge.set_activity(4, next);
    let report = fx.watch_with(&sink).await?;
    assert_eq!((report.events, report.woken), (1, 0));
    assert!(sink.woken().is_empty());
    assert_eq!(
        sink.notified(),
        [(
            PrWatchSubject::Chat(chat),
            "check:tests@aaa".to_owned(),
            false
        )]
    );

    // Turning it back on does not replay what was already told.
    fx.store.set_chat_wake_on_pr(chat, true).await?;
    let again = fx.watch_with(&sink).await?;
    assert_eq!(again.events, 0);
    assert!(sink.woken().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_plan_run_pull_request_never_starts_a_turn() -> anyhow::Result<()> {
    let fx = fixture().await?;
    let (_, run) = fx.settled_run(7).await?;
    fx.forge
        .set_numbered_pull_request(7, PullRequestState::Open, RUN_PR);
    let sink = Arc::new(Recorder::default());
    fx.forge.set_activity(7, activity("aaa"));
    fx.watch_with(&sink).await?;

    let mut next = activity("aaa");
    next.failed_checks.push(red("tests"));
    next.reviews.push(note("review:1", "alice"));
    next.conflicting = true;
    fx.forge.set_activity(7, next);
    let report = fx.watch_with(&sink).await?;
    assert_eq!((report.events, report.woken), (3, 0));
    assert!(sink.woken().is_empty());
    let notified = sink.notified();
    assert_eq!(notified.len(), 3);
    assert!(
        notified
            .iter()
            .all(|(subject, _, woke)| *subject == PrWatchSubject::Run(run) && !woke)
    );
    Ok(())
}
