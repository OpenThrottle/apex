use std::path::Path;

use ot_agents::secrets::{MemorySecretStore, SecretStore};
use ot_api::domain::{
    Automation, AutomationDraft, AutomationId, IssueTrackerKind, NewAutomation, NewIssue,
    NewRepository,
};
use ot_issues::FakeTracker;

use super::*;
use crate::{Clock, Config, ManualClock};

const MINUTE: i64 = 60 * 1000;
/// 2027-01-01T00:00:00Z, when each rig begins.
const START: i64 = 1_798_761_600_000;
const OFFLINE: &str = "gh api failed: error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com";

pub(crate) struct Rig {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) service: Service,
    pub(crate) clock: Arc<ManualClock>,
    pub(crate) fake: Arc<FakeTracker>,
    pub(crate) repository: RepositoryId,
}

async fn open(
    dir: &Path,
    clock: &Arc<ManualClock>,
    fake: &Arc<FakeTracker>,
) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
        forge: crate::ForgeChoice::Fake(None),
        clock: Arc::clone(clock) as Arc<dyn Clock>,
        item_watch_every: None,
        worktrees_root: dir.join("worktrees"),
        run_scheduler: false,
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config)
        .await?
        .with_fake_tracker(Arc::clone(fake)))
}

impl Rig {
    pub(crate) async fn start() -> anyhow::Result<Self> {
        Self::with(FakeTracker::new(IssueTrackerKind::GitHub)).await
    }

    async fn with(fake: FakeTracker) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let clock = Arc::new(ManualClock::new(UnixMillis(START)));
        let fake = Arc::new(fake);
        let service = open(dir.path(), &clock, &fake).await?;
        let repository = service
            .store
            .register_repository(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        Ok(Self {
            dir,
            service,
            clock,
            fake,
            repository,
        })
    }

    pub(crate) async fn restart(&mut self) -> anyhow::Result<()> {
        self.service = open(self.dir.path(), &self.clock, &self.fake).await?;
        Ok(())
    }

    pub(crate) fn draft(&self, spec: serde_json::Value) -> anyhow::Result<AutomationDraft> {
        Ok(serde_json::from_value(serde_json::json!({
            "name": "Triage",
            "prompt": "Triage it",
            "driver": "claude",
            "access": "supervised",
            "destination": "newChat",
            "workspace": {"kind": "newWorktree", "repositoryId": self.repository},
            "spec": spec,
            "timezone": "UTC",
            "misfire": "skip",
            "timeoutMinutes": 15,
        }))?)
    }

    pub(crate) async fn automation(&self, spec: serde_json::Value) -> anyhow::Result<Automation> {
        let new = NewAutomation {
            id: None,
            draft: self.draft(spec)?,
            enabled: true,
            imported_cron: None,
            idempotency_key: None,
        };
        Ok(self
            .service
            .store
            .create_automation(new, self.service.now())
            .await?)
    }

    /// An hour's worth of nothing but the clock: `minutes` from now.
    pub(crate) fn wait(&self, minutes: i64) {
        self.clock
            .set(UnixMillis(self.service.now().0 + minutes * MINUTE));
        self.fake.set_clock(self.service.now().0);
    }

    /// Wait a minute, then look.
    pub(crate) async fn pass(&self) {
        self.wait(1);
        self.service.watch_items().await;
    }

    /// An issue opened now by `author`.
    pub(crate) fn open_issue(&self, author: &str) -> String {
        let issue = NewIssue {
            title: "It breaks".to_owned(),
            ..NewIssue::default()
        };
        let now = self.service.now().0;
        self.fake.set_clock(now);
        self.fake.seed_by(&issue, IssueUser::named(author), now)
    }

    async fn label(&self, key: &str, label: &str) -> anyhow::Result<()> {
        self.fake.set_clock(self.service.now().0);
        self.fake
            .set_labels(key, &[label.to_owned()], &CancellationToken::new())
            .await?;
        Ok(())
    }

    fn open_pull_request(&self, number: u64, draft: bool) {
        let pull = RepositoryPullRequest {
            number,
            draft: Some(draft),
            ..RepositoryPullRequest::default()
        };
        self.fake
            .open_pull_request_by(pull, IssueUser::named("bob"), self.service.now().0);
    }

    pub(crate) async fn items(&self, id: AutomationId) -> anyhow::Result<Vec<(String, String)>> {
        Ok(self
            .service
            .store
            .automation_items(id)
            .await?
            .into_iter()
            .map(|item| (item.key, item.state))
            .collect())
    }

    async fn watch(&self) -> anyhow::Result<ItemWatch> {
        let mut watches = self.service.store.item_watches().await?;
        anyhow::ensure!(watches.len() == 1, "one watch: {watches:?}");
        Ok(watches.remove(0))
    }
}

fn item(key: &str, state: &str) -> (String, String) {
    (key.to_owned(), state.to_owned())
}

pub(crate) fn issues(authors: &str) -> serde_json::Value {
    serde_json::json!({"kind": "issueOpened", "authors": {"kind": authors}})
}

fn labelled(label: &str) -> serde_json::Value {
    serde_json::json!({"kind": "issueOpened", "authors": {"kind": "anyone"}, "labels": [label]})
}

pub(crate) fn pulls() -> serde_json::Value {
    serde_json::json!({"kind": "pullRequestOpened", "authors": {"kind": "anyone"}})
}

#[tokio::test]
async fn automations_on_one_repository_share_a_request_and_judge_for_themselves()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let me = rig.fake.signed_in_user(&CancellationToken::new()).await?.id;
    let mine = rig.automation(issues("me")).await?;
    let named = rig
        .automation(serde_json::json!({
            "kind": "issueOpened", "authors": {"kind": "meAnd", "names": ["OctoCat"]},
        }))
        .await?;
    let anyone = rig.automation(issues("anyone")).await?;
    let off = rig.automation(issues("anyone")).await?;
    rig.service
        .store
        .set_automation_enabled(off.id, false, rig.service.now())
        .await?;
    rig.wait(1);
    let (own, cat, stranger) = (
        rig.open_issue(&me.to_uppercase()),
        rig.open_issue("octocat"),
        rig.open_issue("mallory"),
    );
    rig.pass().await;
    assert_eq!(rig.fake.change_asks().len(), 1);
    rig.pass().await;
    assert_eq!(rig.fake.change_asks().len(), 2);

    let (yes, no) = ("waiting", "unmatched");
    for (automation, states) in [
        (mine, [yes, no, no]),
        (named, [yes, yes, no]),
        (anyone, [yes; 3]),
    ] {
        assert_eq!(
            rig.items(automation.id).await?,
            [
                item(&own, states[0]),
                item(&cat, states[1]),
                item(&stranger, states[2])
            ]
        );
    }
    assert!(rig.items(off.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_item_from_before_or_while_off_never_counts() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let store = rig.service.store.clone();
    let before = rig.open_issue("bob");
    rig.wait(1);
    let id = rig.automation(labelled("bug")).await?.id;
    rig.wait(1);
    let known = rig.open_issue("bob");
    rig.pass().await;
    assert_eq!(rig.items(id).await?, [item(&known, "unmatched")]);

    store
        .set_automation_enabled(id, false, rig.service.now())
        .await?;
    rig.wait(1);
    let while_off = rig.open_issue("bob");
    rig.pass().await;
    store
        .set_automation_enabled(id, true, rig.service.now())
        .await?;
    rig.wait(1);
    for key in [&before, &while_off] {
        rig.label(key, "bug").await?;
    }
    rig.pass().await;
    assert_eq!(rig.items(id).await?, [item(&known, "unmatched")]);

    // Turning on what is on does not begin the watch again.
    let since = rig.watch().await?.watching_since;
    store
        .set_automation_enabled(id, true, rig.service.now())
        .await?;
    assert_eq!(rig.watch().await?.watching_since, since);
    // One it knew before it was turned off still counts.
    rig.label(&known, "bug").await?;
    rig.pass().await;
    assert_eq!(rig.items(id).await?, [item(&known, "waiting")]);
    Ok(())
}

#[tokio::test]
async fn an_item_opened_while_otd_was_stopped_counts_and_matches_once() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let id = rig.automation(labelled("bug")).await?.id;
    rig.pass().await;
    let key = rig.open_issue("bob");
    rig.label(&key, "Bug").await?;
    rig.wait(3 * 24 * 60);
    rig.restart().await?;
    rig.pass().await;
    assert_eq!(rig.items(id).await?, [item(&key, "waiting")]);

    let pool = rig.service.store.clone();
    let cancel = CancellationToken::new();
    for state in ["close", "reopen"] {
        let moves = rig.fake.transitions(&key, &cancel).await?;
        let to = moves.first().ok_or_else(|| anyhow::anyhow!(state))?;
        rig.fake.transition(&key, &to.id, &cancel).await?;
        rig.pass().await;
    }
    rig.label(&key, "other").await?;
    rig.pass().await;
    rig.label(&key, "bug").await?;
    rig.restart().await?;
    let watch = rig.watch().await?;
    let seen = SeenItem {
        key: key.clone(),
        opened_at: watch.watching_since,
        matches: true,
    };
    let again = pool
        .record_item_check(&watch, &[seen], rig.service.now())
        .await?;
    assert_eq!(again, 0, "it matched already");
    rig.pass().await;
    assert_eq!(rig.items(id).await?, [item(&key, "waiting")]);
    Ok(())
}

#[tokio::test]
async fn a_later_label_matches_also_where_it_is_no_change_and_a_closed_issue_does_not()
-> anyhow::Result<()> {
    for fake in [
        FakeTracker::new(IssueTrackerKind::GitHub),
        FakeTracker::new(IssueTrackerKind::GitHub).without_label_changes(),
    ] {
        let rig = Rig::with(fake).await?;
        let id = rig.automation(labelled("bug")).await?.id;
        rig.wait(1);
        let (open, closed) = (rig.open_issue("bob"), rig.open_issue("bob"));
        rig.pass().await;
        rig.wait(60);
        rig.service.watch_items().await;
        let cancel = CancellationToken::new();
        let moves = rig.fake.transitions(&closed, &cancel).await?;
        rig.fake.transition(&closed, &moves[0].id, &cancel).await?;
        rig.label(&open, "bug").await?;
        rig.label(&closed, "bug").await?;
        rig.pass().await;
        assert_eq!(
            rig.items(id).await?,
            [item(&open, "waiting"), item(&closed, "unmatched")]
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_draft_matches_once_it_is_ready() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let id = rig.automation(pulls()).await?.id;
    rig.wait(1);
    rig.open_pull_request(70, true);
    rig.open_pull_request(71, true);
    rig.pass().await;
    let drafts = [item("70", "unmatched"), item("71", "unmatched")];
    assert_eq!(rig.items(id).await?, drafts);
    rig.wait(60);
    rig.fake
        .change_pull_request(70, |pull| pull.draft = Some(false))?;
    rig.fake.change_pull_request(71, |pull| {
        pull.draft = Some(false);
        pull.state = ot_api::domain::RepositoryPullRequestState::Closed;
    })?;
    rig.pass().await;
    assert_eq!(
        rig.items(id).await?,
        [item("70", "waiting"), item("71", "unmatched")]
    );
    Ok(())
}

#[tokio::test]
async fn another_trigger_or_repository_begins_afresh_and_other_edits_do_not() -> anyhow::Result<()>
{
    let rig = Rig::start().await?;
    let store = rig.service.store.clone();
    let id = rig.automation(labelled("bug")).await?.id;
    rig.wait(1);
    let key = rig.open_issue("bob");
    rig.pass().await;
    let began = rig.watch().await?;

    rig.wait(1);
    store
        .update_automation(id, rig.draft(labelled("urgent"))?, rig.service.now())
        .await?;
    assert_eq!(rig.watch().await?.watching_since, began.watching_since);
    assert_eq!(rig.items(id).await?, [item(&key, "unmatched")]);
    // An answer judged by what the automation said before is not recorded.
    let seen = SeenItem {
        key: key.clone(),
        opened_at: began.watching_since,
        matches: true,
    };
    store
        .record_item_check(&began, &[seen], rig.service.now())
        .await?;
    assert_eq!(rig.items(id).await?, [item(&key, "unmatched")]);

    for spec in [pulls(), labelled("bug")] {
        rig.wait(1);
        store
            .update_automation(id, rig.draft(spec)?, rig.service.now())
            .await?;
        assert_eq!(rig.watch().await?.watching_since, rig.service.now());
        assert!(rig.items(id).await?.is_empty());
    }
    rig.wait(1);
    let mut draft = rig.draft(labelled("bug"))?;
    let other = store
        .register_repository(NewRepository {
            name: "other".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    if let ot_api::domain::Workspace::NewWorktree { repository_id, .. } = &mut draft.workspace {
        *repository_id = other.id;
    }
    store
        .update_automation(id, draft, rig.service.now())
        .await?;
    assert_eq!(rig.watch().await?.watching_since, rig.service.now());
    Ok(())
}

#[tokio::test]
async fn failures_back_off_and_are_told_once_until_a_success() -> anyhow::Result<()> {
    let mut rig = Rig::start().await?;
    let first = rig.automation(pulls()).await?;
    rig.automation(pulls()).await?;
    let broken = Some("gh api failed: HTTP 500");
    rig.fake.fail_pull_request_pages(broken);
    let mut asked_at = Vec::new();
    for minute in 0..=60 {
        let before = rig.fake.change_asks().len();
        rig.service.watch_items().await;
        if rig.fake.change_asks().len() > before {
            asked_at.push(minute);
        }
        let notices = rig.service.host_notices();
        assert_eq!(notices.len(), usize::from(minute >= 30), "minute {minute}");
        rig.wait(1);
    }
    assert_eq!(asked_at, [0, 1, 3, 7, 15, 30, 45, 60]);
    let notices = rig.service.host_notices();
    assert_eq!(notices[0].kind, HostNoticeKind::AutomationWatch);
    assert_eq!(notices[0].title, "Cannot check app for new pull requests");
    assert!(notices[0].text.contains("HTTP 500"), "{}", notices[0].text);
    assert_eq!(notices[0].automation_id, Some(first.id));
    for watch in rig.service.store.item_watches().await? {
        assert_eq!(watch.error.as_deref(), broken);
        assert_eq!(watch.checked_at, Some(UnixMillis(START + 60 * MINUTE)));
        assert!(watch.notified);
    }

    // A restart asks at once, and does not tell it again.
    rig.restart().await?;
    rig.pass().await;
    assert!(rig.service.host_notices().is_empty());

    // A success ends it, and what was opened meanwhile is found.
    rig.open_pull_request(70, false);
    rig.fake.fail_pull_request_pages(None);
    rig.pass().await;
    assert_eq!(rig.items(first.id).await?, [item("70", "waiting")]);
    for watch in rig.service.store.item_watches().await? {
        assert!(watch.error.is_none() && watch.failing_since.is_none() && !watch.notified);
    }

    rig.fake.fail_pull_request_pages(broken);
    for _ in 0..=31 {
        rig.pass().await;
    }
    assert_eq!(rig.service.host_notices().len(), 1, "told again");
    rig.fake.fail_pull_request_pages(None);
    for _ in 0..15 {
        rig.pass().await;
    }
    assert!(rig.service.host_notices().is_empty(), "it works again");
    Ok(())
}

#[tokio::test]
async fn being_offline_is_shown_and_never_told() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation(pulls()).await?;
    rig.fake.fail_pull_request_pages(Some(OFFLINE));
    for _ in 0..120 {
        rig.pass().await;
        assert!(rig.service.host_notices().is_empty());
    }
    let watch = rig.watch().await?;
    let error = watch.error.unwrap_or_default();
    assert!(error.contains("could not reach"), "{error}");
    assert_eq!(watch.failing_since, None);
    let status = rig.service.item_watch_status(&automation).await?;
    let status = status.unwrap_or_default();
    assert!(status.offline && status.error.is_some(), "{status:?}");
    Ok(())
}

#[test]
fn a_display_name_is_not_an_account() {
    let jira = IssueUser {
        id: "557058:abc".to_owned(),
        login: "Ada Lovelace".to_owned(),
        name: None,
        avatar_url: None,
    };
    let ada = ["ada lovelace".to_owned()];
    assert!(!is_named(&ada, &jira, false));
    assert!(is_named(&["557058:ABC".to_owned()], &jira, false));
    // Azure: the sign-in name counts, and the display name standing in for it does not.
    let azure = |login: &str| IssueUser {
        login: login.to_owned(),
        name: Some("Ada Lovelace".to_owned()),
        ..jira.clone()
    };
    assert!(is_named(
        &["ada@example.com".to_owned()],
        &azure("Ada@example.com"),
        true
    ));
    assert!(!is_named(&ada, &azure("Ada Lovelace"), true));
}

#[test]
fn a_failure_says_what_to_do_and_knows_offline() {
    let signed_out = IssueError::Failed("gh api failed: HTTP 401: Bad credentials".to_owned());
    let problem = Problem::of(signed_out, "issues", Some(ForgeKind::GitHub));
    assert!(
        problem.reason.contains("gh auth login") && !problem.offline,
        "{problem:?}"
    );
    for raw in [
        OFFLINE,
        "dial tcp: lookup gitlab.com: no such host",
        "could not reach Linear: error sending request: failed to lookup address information",
        "could not reach Jira: error sending request: No route to host (os error 65)",
    ] {
        let problem = Problem::of(IssueError::Failed(raw.to_owned()), "issues", None);
        assert!(problem.offline, "{raw}");
    }
    assert!(!Problem::new(&"x".repeat(2000)).offline);
    assert_eq!(
        Problem::new(&"x".repeat(2000)).reason.chars().count(),
        MAX_REASON + 1
    );
}

#[tokio::test]
async fn the_editor_gets_the_account_and_the_labels_or_what_to_do() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    for trigger in [
        AutomationRunTrigger::Issue,
        AutomationRunTrigger::PullRequest,
    ] {
        let info = rig
            .service
            .item_source_info(rig.repository, trigger)
            .await?;
        assert_eq!(info.service, IssueTrackerKind::GitHub);
        assert!(info.account.is_some() && info.authors_by_login);
        let labels = info.labels.unwrap_or_default();
        assert!(labels.contains(&"bug".to_owned()), "{labels:?}");
        assert_eq!((info.account_problem, info.labels_problem), (None, None));
    }
    let clock = AutomationRunTrigger::Schedule;
    assert!(
        rig.service
            .item_source_info(rig.repository, clock)
            .await
            .is_err()
    );

    let away = Rig::with(FakeTracker::unreachable(IssueTrackerKind::GitHub)).await?;
    let info = away
        .service
        .item_source_info(away.repository, AutomationRunTrigger::Issue)
        .await?;
    assert!(info.account.is_none() && info.labels.is_none());
    assert!(info.account_problem.is_some() && info.labels_problem.is_some());
    Ok(())
}

#[tokio::test]
async fn a_service_with_no_list_of_labels_is_no_problem() -> anyhow::Result<()> {
    let fake = FakeTracker::new(IssueTrackerKind::AzureDevOps).with_capabilities(
        ot_api::domain::IssueCapabilities {
            set_labels: false,
            ..ot_issues::all_capabilities()
        },
    );
    let rig = Rig::with(fake).await?;
    let info = rig
        .service
        .item_source_info(rig.repository, AutomationRunTrigger::Issue)
        .await?;
    assert_eq!((info.labels, info.labels_problem), (None, None));
    assert!(info.account.is_some());
    Ok(())
}
