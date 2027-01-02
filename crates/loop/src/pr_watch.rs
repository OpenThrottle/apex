//! The pull request watch (OT plan 700f39eb): asks the forge about each unmerged pull request a
//! chat or a plan run opened, and records the ones that merged.
//!
//! It is a job (`pr_watch`) that otd queues on an interval. Each pass reads the unmerged pull
//! requests from the store, asks the forge about each by number from the repository's primary
//! checkout (once for all the threads linked to it), and records a merge once on every linked
//! thread and run (`set_chat_pr_merged`, `set_run_pr_merged`), which tells clients.
//!
//! A failed check, review or conflict on an open pull request is recorded once per pull request
//! (subject `pr:<url>`) and wakes at most one thread: among those not deleted or archived with
//! the switch on, the one linked explicitly (newest link first), else the most recently active
//! one linked by its branch. An imported thread is never woken through a branch link. A run is
//! only told about (OT plan 01a2d3cf).
//!
//! Watching ends by age, not by a closed state: a closed pull request can be reopened and
//! merged. A forge that cannot be resolved or asked, or a repository with no folder, skips that
//! pull request until the next pass; it never fails the job.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ot_git::Git;
use ot_jobs::{Handler, HandlerError, Job, Jobs, JobsError};
use ot_store::domain::{ChatId, CheckoutKind, RepositoryId, RunId, UnixMillis, pr_number};
use ot_store::{Store, StoreError, UnmergedChatPullRequest};
use tokio_util::sync::CancellationToken;

use crate::forge::{
    BoxFuture, Forge, ForgeError, ForgeRegistry, PullRequest, PullRequestActivity, PullRequestState,
};
use crate::restack::Restacker;

/// The job kind of a pull request watch.
pub const PR_WATCH: &str = "pr_watch";

/// How long a pull request is watched by default: a month after its chat last recorded it, or its
/// run settled.
pub const PR_WATCH_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How the watch decides what to ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrWatchConfig {
    /// A pull request whose newest chat link, or whose run's settling, is older than this is no
    /// longer asked about.
    pub max_age: Duration,
}

impl Default for PrWatchConfig {
    fn default() -> Self {
        Self {
            max_age: PR_WATCH_MAX_AGE,
        }
    }
}

/// What kind of activity a watched pull request showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrWatchEventKind {
    /// A check newly failed.
    FailedCheck,
    /// A review or comment from someone other than the agent.
    Review,
    /// The pull request newly conflicts with its base.
    Conflict,
}

impl PrWatchEventKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::FailedCheck => "check",
            Self::Review => "review",
            Self::Conflict => "conflict",
        }
    }
}

/// One piece of activity on a watched pull request, seen once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrWatchEvent {
    pub kind: PrWatchEventKind,
    /// What makes it one event: the same key is never reported twice.
    pub key: String,
    /// The pull request's address.
    pub url: String,
    /// What to tell the agent: the event with its links and, for a check, its summary.
    pub message: String,
}

/// Whose pull request an event is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrWatchSubject {
    /// A thread's pull request.
    Chat(ChatId),
    /// A plan run's pull request. Runs are only told about, never woken.
    Run(RunId),
}

/// Where the watch sends what it finds. otd's sends a thread a message.
pub trait PrWatchSink: Send + Sync + std::fmt::Debug {
    /// Send the thread `message` as a new turn, queued behind a running one.
    fn wake(&self, chat_id: ChatId, message: String) -> BoxFuture<'_, Result<(), String>>;

    /// Tell the user about an event, whether or not it woke anything.
    fn notify<'a>(
        &'a self,
        subject: PrWatchSubject,
        event: &'a PrWatchEvent,
        woke: bool,
    ) -> BoxFuture<'a, ()>;
}

/// The most of a review's text a wake message carries.
const BODY_LIMIT: usize = 1500;

/// Queueing pull request watches.
#[derive(Clone, Debug)]
pub struct PullRequestWatches {
    jobs: Jobs,
}

impl PullRequestWatches {
    #[must_use]
    pub const fn new(jobs: Jobs) -> Self {
        Self { jobs }
    }

    /// Queue a watch.
    pub async fn enqueue(&self) -> Result<Job, JobsError> {
        self.jobs.enqueue(PR_WATCH, &serde_json::json!({})).await
    }

    /// Queue a watch unless one is already waiting (it will ask about the same pull requests).
    /// Returns whether it queued one.
    pub async fn enqueue_if_idle(&self) -> Result<bool, JobsError> {
        if self.jobs.has_queued(PR_WATCH).await? {
            return Ok(false);
        }
        self.enqueue().await?;
        Ok(true)
    }
}

/// What one watch did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchReport {
    /// Pull requests the forge was asked about.
    pub asked: usize,
    /// Merges recorded.
    pub merged: usize,
    /// New activity events recorded on open pull requests.
    pub events: usize,
    /// Wake messages sent to threads.
    pub woken: usize,
    /// Open pull requests stacked on a merged one that were moved onto the default branch.
    pub restacked: usize,
    /// Stacked pull requests left as they were, with the reason on the run.
    pub restack_refused: usize,
    /// Pull requests not asked about or not recorded: no forge, no folder, a forge error, or (for
    /// a chat) an answer about another pull request.
    pub skipped: usize,
}

/// Why a watch stopped.
#[derive(Debug, thiserror::Error)]
pub enum WatchError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The job's lease was lost.
    #[error("cancelled")]
    Cancelled,
}

/// Runs `pr_watch` jobs.
#[derive(Clone, Debug)]
pub struct PullRequestWatcher {
    store: Store,
    forges: Arc<ForgeRegistry>,
    config: PrWatchConfig,
    restacker: Restacker,
    sink: Option<Arc<dyn PrWatchSink>>,
}

impl PullRequestWatcher {
    #[must_use]
    pub fn new(store: Store, forges: Arc<ForgeRegistry>, config: PrWatchConfig) -> Self {
        let restacker = Restacker::new(store.clone(), Arc::clone(&forges), Git::new("git"));
        Self {
            store,
            forges,
            config,
            restacker,
            sink: None,
        }
    }

    /// Send what the watch finds on open pull requests (failed checks, reviews, conflicts) to
    /// `sink`. Without one the watch only records merges.
    #[must_use]
    pub fn with_sink(mut self, sink: Arc<dyn PrWatchSink>) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Ask the forge about every unmerged pull request inside the watch's age, and record the
    /// merged ones.
    pub async fn watch(&self, cancel: &CancellationToken) -> Result<WatchReport, WatchError> {
        let mut report = WatchReport::default();
        let max_age = i64::try_from(self.config.max_age.as_millis()).unwrap_or(i64::MAX);
        let since = UnixMillis(UnixMillis::now().0.saturating_sub(max_age));

        let chats = self.store.unmerged_chat_pull_requests(since).await?;
        for links in by_pull_request(chats) {
            if cancel.is_cancelled() {
                return Err(WatchError::Cancelled);
            }
            let Some(first) = links.first() else {
                continue;
            };
            let Some(number) = links
                .iter()
                .find_map(|link| link.number)
                .or_else(|| pr_number(&first.url))
            else {
                tracing::debug!(url = %first.url, "pr_watch: no number");
                report.skipped += 1;
                continue;
            };
            let Some((answer, forge, dir)) = self
                .ask(first.repository_id, number, cancel, &mut report)
                .await?
            else {
                continue;
            };
            // A chat may name a pull request in another repository than the one asked.
            if !same_url(&answer.url, &first.url) {
                tracing::debug!(
                    url = %first.url,
                    answered = %answer.url,
                    "pr_watch: the forge answered about another pull request"
                );
                report.skipped += 1;
                continue;
            }
            if answer.state == PullRequestState::Merged {
                for link in &links {
                    if self
                        .store
                        .set_chat_pr_merged(
                            link.chat_id,
                            link.repository_id,
                            &link.url,
                            UnixMillis::now(),
                        )
                        .await?
                    {
                        report.merged += 1;
                    }
                }
            } else if answer.state == PullRequestState::Open {
                let wake = self.chat_to_wake(&links).await?;
                // With nobody to wake, the event is still told, as the first linked chat's.
                let subject = PrWatchSubject::Chat(wake.unwrap_or(first.chat_id));
                let key = format!("pr:{}", normalized_url(&first.url));
                self.activity(
                    &forge,
                    &dir,
                    number,
                    &answer.url,
                    subject,
                    wake,
                    &key,
                    cancel,
                    &mut report,
                )
                .await?;
            }
        }

        for run in self.store.unmerged_run_pull_requests(since).await? {
            if cancel.is_cancelled() {
                return Err(WatchError::Cancelled);
            }
            let Some(repository_id) = run.repository_id else {
                tracing::debug!(run_id = %run.run_id, "pr_watch: the run has no repository");
                report.skipped += 1;
                continue;
            };
            let Some((answer, forge, dir)) = self
                .ask(repository_id, run.pr_number, cancel, &mut report)
                .await?
            else {
                continue;
            };
            if answer.state == PullRequestState::Open {
                let subject = PrWatchSubject::Run(run.run_id);
                let key = format!("run:{}", run.run_id);
                self.activity(
                    &forge,
                    &dir,
                    run.pr_number,
                    &answer.url,
                    subject,
                    None,
                    &key,
                    cancel,
                    &mut report,
                )
                .await?;
            }
            if answer.state == PullRequestState::Merged
                && let Some(merged) = self
                    .store
                    .set_run_pr_merged(run.run_id, &answer.url, UnixMillis::now())
                    .await?
            {
                report.merged += 1;
                let restacked = self
                    .restacker
                    .restack_children(&merged, repository_id, cancel)
                    .await?;
                report.restacked += restacked.restacked;
                report.restack_refused += restacked.refused;
            }
        }
        Ok(report)
    }

    /// Ask the forge of `repository_id` about pull request `number`, from its primary checkout.
    /// `None` (counted as skipped) when there is no forge or folder, or the forge cannot answer.
    async fn ask(
        &self,
        repository_id: RepositoryId,
        number: i64,
        cancel: &CancellationToken,
        report: &mut WatchReport,
    ) -> Result<Option<(PullRequest, Arc<dyn Forge>, PathBuf)>, WatchError> {
        let Some((forge, dir)) = self.forge_and_folder(repository_id).await? else {
            report.skipped += 1;
            return Ok(None);
        };
        report.asked += 1;
        match forge.pull_request(&dir, number, cancel).await {
            Ok(answer) => Ok(Some((answer, forge, dir))),
            Err(ForgeError::Cancelled) => Err(WatchError::Cancelled),
            Err(ForgeError::Failed(why)) => {
                tracing::debug!(%repository_id, number, %why, "pr_watch: the forge could not answer");
                report.skipped += 1;
                Ok(None)
            }
        }
    }

    /// Look at an open pull request's activity and act on what is new since the last pass: a
    /// failed check, a review or comment from someone else, a new conflict. The first look only
    /// records what is already there. Each event is recorded before it is acted on, so it is
    /// acted on once. `wake` is the one chat that gets a message; without one (a run, or no chat
    /// that takes a wake) there is only the notification.
    #[allow(clippy::too_many_arguments)]
    async fn activity(
        &self,
        forge: &Arc<dyn Forge>,
        dir: &std::path::Path,
        number: i64,
        url: &str,
        subject: PrWatchSubject,
        wake: Option<ChatId>,
        key: &str,
        cancel: &CancellationToken,
        report: &mut WatchReport,
    ) -> Result<(), WatchError> {
        let Some(sink) = self.sink.as_ref() else {
            return Ok(());
        };
        let activity = match forge.pull_request_activity(dir, number, cancel).await {
            Ok(activity) => activity,
            Err(ForgeError::Cancelled) => return Err(WatchError::Cancelled),
            Err(ForgeError::Failed(why)) => {
                tracing::debug!(number, %why, "pr_watch: the forge could not give activity");
                return Ok(());
            }
        };
        let events = events_of(&activity, url);
        let now = UnixMillis::now();
        let first = !self.store.pr_watch_seen(key).await?;
        if first {
            self.store
                .record_pr_watch_event(key, ot_store::PR_WATCH_BASELINE_KEY, "baseline", true, now)
                .await?;
            for event in &events {
                self.store
                    .record_pr_watch_event(key, &event.key, event.kind.as_str(), true, now)
                    .await?;
            }
            return Ok(());
        }
        for event in events {
            if !self
                .store
                .record_pr_watch_event(key, &event.key, event.kind.as_str(), false, now)
                .await?
            {
                continue;
            }
            report.events += 1;
            let mut woke = false;
            if let Some(chat_id) = wake {
                match sink.wake(chat_id, event.message.clone()).await {
                    Ok(()) => {
                        woke = true;
                        report.woken += 1;
                        self.store.mark_pr_watch_woke(key, &event.key).await?;
                    }
                    Err(why) => {
                        tracing::warn!(%chat_id, %why, "pr_watch: could not wake the thread");
                    }
                }
            }
            sink.notify(subject, &event, woke).await;
        }
        Ok(())
    }

    /// The one thread an event on a pull request wakes, among those linked to it (`links`): one
    /// linked explicitly (branch `''`), newest link first, else the most recently active one
    /// linked by its branch. An imported thread is never woken through a branch link. `None` when
    /// no thread qualifies.
    async fn chat_to_wake(
        &self,
        links: &[UnmergedChatPullRequest],
    ) -> Result<Option<ChatId>, WatchError> {
        let mut candidates: Vec<_> = links
            .iter()
            .filter(|link| link.branch.is_empty() || !link.imported)
            .collect();
        candidates.sort_by_key(|link| {
            let explicit = link.branch.is_empty();
            let newest = if explicit {
                link.linked_at
            } else {
                link.active_at
            };
            std::cmp::Reverse((explicit, newest.0, link.chat_id.to_string()))
        });
        for link in candidates {
            if self.chat_can_wake(link.chat_id).await? {
                return Ok(Some(link.chat_id));
            }
        }
        Ok(None)
    }

    /// Whether a thread takes a wake message: it is there, not archived, and its switch is on.
    async fn chat_can_wake(&self, chat_id: ChatId) -> Result<bool, WatchError> {
        let Some(chat) = self.store.get_chat(chat_id).await? else {
            return Ok(false);
        };
        if chat.deleted_at.is_some() || chat.archived_at.is_some() {
            return Ok(false);
        }
        Ok(self.store.chat_wake_on_pr(chat_id).await?)
    }

    async fn forge_and_folder(
        &self,
        repository_id: RepositoryId,
    ) -> Result<Option<(Arc<dyn Forge>, PathBuf)>, WatchError> {
        let Some(repository) = self.store.get_repository(repository_id).await? else {
            tracing::debug!(%repository_id, "pr_watch: the repository is gone");
            return Ok(None);
        };
        let Some(forge) = self.forges.for_status(&repository).await else {
            tracing::debug!(%repository_id, "pr_watch: no forge for the repository");
            return Ok(None);
        };
        let checkouts = self.store.list_checkouts(Some(repository_id)).await?;
        let Some(primary) = checkouts
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
        else {
            tracing::debug!(%repository_id, "pr_watch: no primary checkout");
            return Ok(None);
        };
        let dir = PathBuf::from(primary.path);
        if !dir.is_dir() {
            tracing::debug!(%repository_id, path = %dir.display(), "pr_watch: the folder is missing");
            return Ok(None);
        }
        Ok(Some((forge, dir)))
    }
}

/// The events `activity` shows, each with its message. A review or comment by the signed-in
/// user is the agent's own and not news.
fn events_of(activity: &PullRequestActivity, url: &str) -> Vec<PrWatchEvent> {
    let mut events = Vec::new();
    for check in &activity.failed_checks {
        let mut message = format!("A check failed on pull request {url}: {}", check.name);
        if let Some(summary) = &check.summary {
            message.push_str(&format!(" ({summary})"));
        }
        message.push('.');
        if let Some(link) = &check.url {
            message.push_str(&format!(" Details: {link}"));
        }
        message.push_str("\n\nLook at why it failed, fix it and push.");
        events.push(PrWatchEvent {
            kind: PrWatchEventKind::FailedCheck,
            key: format!("check:{}@{}", check.name, activity.head_sha),
            url: url.to_owned(),
            message,
        });
    }
    for note in &activity.reviews {
        if activity
            .viewer
            .as_deref()
            .is_some_and(|viewer| viewer.eq_ignore_ascii_case(&note.author))
        {
            continue;
        }
        let what = match note.verdict.as_deref() {
            Some("APPROVED") => "approved",
            Some("CHANGES_REQUESTED") => "requested changes on",
            Some(_) => "reviewed",
            None => "commented on",
        };
        let mut message = format!("{} {what} pull request {url}.", note.author);
        if !note.body.trim().is_empty() {
            let body: String = note.body.trim().chars().take(BODY_LIMIT).collect();
            message.push_str(&format!("\n\n{body}"));
        }
        if let Some(link) = &note.url {
            message.push_str(&format!("\n\n{link}"));
        }
        events.push(PrWatchEvent {
            kind: PrWatchEventKind::Review,
            key: note.id.clone(),
            url: url.to_owned(),
            message,
        });
    }
    if activity.conflicting {
        events.push(PrWatchEvent {
            kind: PrWatchEventKind::Conflict,
            key: format!("conflict:{}", activity.head_sha),
            url: url.to_owned(),
            message: format!(
                "Pull request {url} now conflicts with its base branch. Bring the base in, \
                 resolve the conflicts and push."
            ),
        });
    }
    events
}

/// Whether two pull request addresses are the same, ignoring case and a trailing slash.
fn same_url(a: &str, b: &str) -> bool {
    normalized_url(a) == normalized_url(b)
}

/// A pull request's address as compared: without a trailing slash, in lower case.
fn normalized_url(url: &str) -> String {
    url.trim_end_matches('/').to_ascii_lowercase()
}

/// The chats' links grouped by repository and address, in the order first seen.
fn by_pull_request(links: Vec<UnmergedChatPullRequest>) -> Vec<Vec<UnmergedChatPullRequest>> {
    let mut places = HashMap::new();
    let mut groups: Vec<Vec<UnmergedChatPullRequest>> = Vec::new();
    for link in links {
        let pull_request = (link.repository_id.to_string(), normalized_url(&link.url));
        let at = *places.entry(pull_request).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        if let Some(group) = groups.get_mut(at) {
            group.push(link);
        }
    }
    groups
}

impl Handler for PullRequestWatcher {
    async fn handle(&self, job: Job, cancel: CancellationToken) -> Result<(), HandlerError> {
        if job.kind != PR_WATCH {
            return Err(HandlerError::fatal(format!(
                "unknown job kind {:?}",
                job.kind
            )));
        }
        match self.watch(&cancel).await {
            Ok(report) => {
                if report.merged > 0 {
                    tracing::info!(
                        job_id = %job.id,
                        asked = report.asked,
                        merged = report.merged,
                        skipped = report.skipped,
                        "pull request watch recorded merges"
                    );
                }
                Ok(())
            }
            Err(WatchError::Cancelled) => Err(HandlerError::retry("lease lost; watch stopped")),
            Err(WatchError::Store(err)) => Err(HandlerError::retry(err.to_string())),
        }
    }
}
