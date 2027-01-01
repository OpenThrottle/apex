//! The watch for new issues and pull requests (plan a499dbeb, A3 to A5, A9, A14): every
//! `item_watch_every` it asks each watched repository once what was opened or changed, whatever
//! number of automations watch it, and records for each automation the items that count.
//!
//! An item that matches is left `waiting` in `automation_items`; `item_runs` starts its run.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use futures_util::StreamExt as _;
use jsonrpsee::core::RpcResult;
use ot_api::domain::{
    AutomationRunTrigger, AutomationSpec, ForgeKind, IssueSummary, IssueTrackerKind, IssueUser,
    ItemAuthors, RepositoryId, RepositoryPullRequest, UnixMillis,
};
use ot_api::{ApiError, HostNotice, HostNoticeKind, ItemSourceInfo};
use ot_issues::{
    IssueError, IssueTracker, PullRequestForge, forge_remedy, labels_offered, timestamp_ms,
};
use ot_store::{ItemWatch, SeenItem, WatchFailure};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Service;

/// How far before the last check the next one asks from, for a service whose clock is behind ours.
const CLOCK_SLACK_MS: i64 = 5 * 60 * 1000;
/// The wait after a first failure, doubled by each one after it up to [`MAX_BACKOFF_MS`].
const BACKOFF_MS: i64 = 60 * 1000;
const MAX_BACKOFF_MS: i64 = 15 * 60 * 1000;
/// How long a repository fails before the user is told.
const TELL_AFTER_MS: i64 = 30 * 60 * 1000;
/// How early a pass may come and still count as on time, since passes are a minute apart too.
const EARLY_MS: i64 = 5 * 1000;
/// How long one repository may take, every page included.
const ASK_LIMIT: Duration = Duration::from_secs(5 * 60);
/// How long the editor waits for the account and the labels.
const EDITOR_LIMIT: Duration = Duration::from_secs(60);
/// How many repositories are asked at once.
pub(crate) const AT_ONCE: usize = 4;
/// The longest reason kept of a failure, in characters.
const MAX_REASON: usize = 500;

/// What one request answers: a repository's issues, or its pull requests.
type Group = (RepositoryId, AutomationRunTrigger);

/// What the watch remembers between passes. A restart forgets it, and so asks at once.
#[derive(Debug, Default)]
pub(crate) struct ItemWatchState {
    backoff: Mutex<HashMap<Group, Backoff>>,
}

#[derive(Clone, Copy, Debug)]
struct Backoff {
    failures: u32,
    next_at: UnixMillis,
}

impl ItemWatchState {
    fn lock(&self) -> MutexGuard<'_, HashMap<Group, Backoff>> {
        self.backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn due(&self, group: &Group, now: UnixMillis) -> bool {
        self.lock().get(group).is_none_or(|backoff| {
            let wait = backoff.next_at.0 - now.0;
            // Longer than any wait: the clock was set back.
            !(EARLY_MS + 1..=MAX_BACKOFF_MS).contains(&wait)
        })
    }

    fn failed(&self, group: Group, now: UnixMillis) {
        let mut held = self.lock();
        let failures = held.get(&group).map_or(0, |backoff| backoff.failures);
        let wait = BACKOFF_MS
            .saturating_mul(1 << failures.min(10))
            .min(MAX_BACKOFF_MS);
        held.insert(
            group,
            Backoff {
                failures: failures.saturating_add(1),
                next_at: UnixMillis(now.0 + wait),
            },
        );
    }
}

/// Why a repository could not be asked.
#[derive(Clone, Debug)]
pub(crate) struct Problem {
    /// For the user, with what to do when that is known.
    reason: String,
    offline: bool,
}

impl Problem {
    fn new(reason: &str) -> Self {
        let text = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        let offline = is_offline(&text);
        let text = if offline {
            format!("This computer could not reach the service, and tries again by itself: {text}")
        } else {
            text
        };
        let mut short: String = text.chars().take(MAX_REASON).collect();
        if short.len() < text.len() {
            short.push('…');
        }
        Self {
            reason: short,
            offline,
        }
    }

    /// A failure to read `what`; `forge` is set when its CLI read it and the way to fix it is not
    /// in `err` yet.
    fn of(err: IssueError, what: &str, forge: Option<ForgeKind>) -> Self {
        // First, so that no word in it is taken for being signed out.
        if let IssueError::Failed(raw) = &err
            && is_offline(raw)
        {
            return Self::new(raw);
        }
        let err = match forge {
            Some(forge) => forge_remedy(forge, what, err),
            None => err,
        };
        match err {
            IssueError::NotFound(raw) => Self::new(&format!(
                "The repository was not found, or the signed-in account cannot see it: {raw}"
            )),
            other => Self::new(&other.to_string()),
        }
    }
}

/// Whether a failure says that this computer has no network: no route, or no DNS. In the words of
/// `gh`, Go (`glab`, `tea`), Python (`az`), curl and reqwest's root causes.
fn is_offline(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "error connecting to",
        "check your internet connection",
        "no such host",
        "could not resolve host",
        "couldn't resolve host",
        "name resolution",
        "failed to resolve",
        "failed to lookup address",
        "nodename nor servname",
        "name or service not known",
        "getaddrinfo",
        "no route to host",
        "network is unreachable",
        "network is down",
        "network unreachable",
    ]
    .iter()
    .any(|sign| text.contains(sign))
}

/// An open issue or pull request, as far as matching it goes.
#[derive(Debug)]
struct Found {
    key: String,
    opened_at: UnixMillis,
    by: Option<IssueUser>,
    labels: Vec<String>,
    draft: bool,
}

impl Found {
    /// `None` without a readable opened date: nothing then says it is new.
    fn new(key: String, opened_at: Option<&str>) -> Option<Self> {
        let Some(at) = opened_at.and_then(timestamp_ms) else {
            tracing::warn!(key, ?opened_at, "a new item has no readable opened date");
            return None;
        };
        Some(Self {
            key,
            opened_at: UnixMillis(at),
            by: None,
            labels: Vec::new(),
            draft: false,
        })
    }

    fn issue(issue: IssueSummary) -> Option<Self> {
        Some(Self {
            by: issue.opened_by,
            labels: issue.labels.into_iter().map(|label| label.name).collect(),
            ..Self::new(issue.key, issue.created_at.as_deref())?
        })
    }

    fn pull_request(pull: RepositoryPullRequest) -> Option<Self> {
        Some(Self {
            by: pull.opened_by,
            labels: pull.labels,
            // A forge that does not say has no drafts.
            draft: pull.draft == Some(true),
            ..Self::new(pull.number.to_string(), pull.created_at.as_deref())?
        })
    }
}

/// Where a repository's items are asked for.
pub(crate) enum Source {
    Issues(Arc<dyn IssueTracker>),
    PullRequests(Arc<dyn PullRequestForge>),
}

impl Source {
    /// The open items opened or changed since `since`. `oldest` is when the oldest item that may
    /// still come to match was opened.
    async fn changed(
        &self,
        since: i64,
        oldest: Option<i64>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Found>, Problem> {
        match self {
            Self::Issues(tracker) => {
                let problem = |err| Problem::of(err, "issues", tracker.kind().forge());
                let mut asked = tracker
                    .changed_since(since, cancel)
                    .await
                    .map_err(problem)?;
                // A label is no change there, so ask again from where the items it knows begin.
                if let Some(oldest) = oldest.filter(|at| !asked.sees_label_changes && *at < since) {
                    asked = tracker
                        .changed_since(oldest, cancel)
                        .await
                        .map_err(problem)?;
                }
                Ok(asked.issues.into_iter().filter_map(Found::issue).collect())
            }
            Self::PullRequests(forge) => Ok(forge
                .changed_pull_requests(since, cancel)
                .await
                .map_err(|err| Problem::of(err, "pull requests", None))?
                .into_iter()
                .filter_map(Found::pull_request)
                .collect()),
        }
    }

    pub(crate) async fn me(&self, cancel: &CancellationToken) -> Result<IssueUser, Problem> {
        match self {
            Self::Issues(tracker) => tracker
                .signed_in_user(cancel)
                .await
                .map_err(|err| Problem::of(err, "issues", tracker.kind().forge())),
            Self::PullRequests(forge) => forge
                .signed_in_author(cancel)
                .await
                .map_err(|err| Problem::of(err, "pull requests", None)),
        }
    }

    /// The names of the labels to pick from; `None` when the service has no list of them.
    async fn labels(&self, cancel: &CancellationToken) -> Result<Option<Vec<String>>, Problem> {
        let labels = match self {
            Self::Issues(tracker) => labels_offered(tracker.as_ref(), cancel)
                .await
                .map_err(|err| Problem::of(err, "issues", tracker.kind().forge()))?,
            Self::PullRequests(forge) => forge
                .pull_request_labels(cancel)
                .await
                .map_err(|err| Problem::of(err, "pull requests", None))?,
        };
        Ok(labels.map(|labels| labels.into_iter().map(|label| label.name).collect()))
    }

    fn service(&self) -> IssueTrackerKind {
        match self {
            Self::Issues(tracker) => tracker.kind(),
            Self::PullRequests(forge) => forge.service(),
        }
    }

    /// Whether an account's login is its own there. On Linear and Jira it is a display name, which
    /// anyone may take, so there only the account's id names it.
    fn has_handles(&self) -> bool {
        match self {
            Self::Issues(tracker) => tracker.kind().forge().is_some(),
            Self::PullRequests(_) => true,
        }
    }
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Whether one of `names` is the account `by`.
fn is_named(names: &[String], by: &IssueUser, handles: bool) -> bool {
    // A login equal to the full name may be that name, put there for want of a login (Azure).
    let login = (handles && by.name.as_ref() != Some(&by.login)).then_some(by.login.as_str());
    names
        .iter()
        .any(|name| same(name, &by.id) || login.is_some_and(|login| same(name, login)))
}

/// How an item stands with an automation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Matches,
    Not,
    /// It matches when the signed-in account opened it.
    IfMine,
}

fn judge(spec: &AutomationSpec, item: &Found, handles: bool) -> Verdict {
    let (AutomationSpec::IssueOpened { authors, labels }
    | AutomationSpec::PullRequestOpened {
        authors, labels, ..
    }) = spec
    else {
        return Verdict::Not;
    };
    let labelled = labels.is_empty()
        || labels
            .iter()
            .any(|wanted| item.labels.iter().any(|label| same(label, wanted)));
    if item.draft || !labelled {
        return Verdict::Not;
    }
    match (authors, &item.by) {
        (ItemAuthors::Anyone, _) => Verdict::Matches,
        // Nobody is named, so nothing says it is the user's.
        (_, None) => Verdict::Not,
        (ItemAuthors::MeAnd { names }, Some(by)) if is_named(names, by, handles) => {
            Verdict::Matches
        }
        (ItemAuthors::Me | ItemAuthors::MeAnd { .. }, Some(_)) => Verdict::IfMine,
    }
}

/// The notices of `group` have ids that start with this.
fn notice_prefix((repository, trigger): &Group) -> String {
    format!("watch-{repository}-{}-", trigger.as_str())
}

impl Service {
    /// Look for new issues and pull requests now, and then every `item_watch_every`, and start the
    /// runs of those that match, then and whenever a run ends.
    pub(crate) async fn item_watch_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let Some(every) = self.config.item_watch_every else {
            return;
        };
        let mut tick = tokio::time::interval(every.max(Duration::from_millis(1)));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut changes = self.store.subscribe_changes();
        let mut going = HashSet::new();
        while !*shutdown.borrow() {
            tokio::select! {
                () = async {
                    tokio::select! {
                        _ = tick.tick() => self.watch_items().await,
                        () = self.run_ended_with_items_waiting(&mut changes, &mut going) => {}
                    }
                    self.start_item_runs().await;
                } => {}
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Where the items that `trigger` is about are in `repository`.
    pub(crate) async fn item_source(
        &self,
        repository: RepositoryId,
        trigger: AutomationRunTrigger,
    ) -> RpcResult<Source> {
        if trigger == AutomationRunTrigger::Issue {
            self.tracker_for(repository).await.map(Source::Issues)
        } else {
            self.pull_request_forge(repository)
                .await
                .map(Source::PullRequests)
        }
    }

    /// `automation.itemSource`: what the editor shows of where `trigger`'s items are.
    pub(crate) async fn item_source_info(
        &self,
        repository: RepositoryId,
        trigger: AutomationRunTrigger,
    ) -> RpcResult<ItemSourceInfo> {
        if !matches!(
            trigger,
            AutomationRunTrigger::Issue | AutomationRunTrigger::PullRequest
        ) {
            return Err(
                ApiError::Invalid("only issues and pull requests are watched".to_owned()).into(),
            );
        }
        let source = self.item_source(repository, trigger).await?;
        let cancel = CancellationToken::new();
        let (account, labels) = tokio::time::timeout(EDITOR_LIMIT, async {
            tokio::join!(source.me(&cancel), source.labels(&cancel))
        })
        .await
        .map_err(|_| {
            ApiError::Invalid(format!(
                "{} did not answer in time",
                source.service().display_name()
            ))
        })?;
        let split = |problem: Problem| (None, Some(problem.reason));
        let (account, account_problem) =
            account.map_or_else(split, |account| (Some(account), None));
        let (labels, labels_problem) = match labels {
            Ok(labels) => (labels, None),
            Err(problem) => (None, Some(problem.reason)),
        };
        Ok(ItemSourceInfo {
            service: source.service(),
            account,
            account_problem,
            authors_by_login: source.has_handles(),
            labels,
            labels_problem,
        })
    }

    /// One pass: ask each watched repository that is due, and record what it says.
    #[doc(hidden)]
    pub async fn watch_items(&self) {
        let watches = match self.store.item_watches().await {
            Ok(watches) => watches,
            Err(err) => {
                tracing::warn!(%err, "could not read the automations that watch for new items");
                return;
            }
        };
        let mut groups: BTreeMap<String, (Group, Vec<ItemWatch>)> = BTreeMap::new();
        for watch in watches {
            let draft = &watch.automation.draft;
            let Some(trigger) = draft.spec.outside_trigger() else {
                continue;
            };
            let group = (draft.workspace.repository_id(), trigger);
            groups
                .entry(notice_prefix(&group))
                .or_insert_with(|| (group, Vec::new()))
                .1
                .push(watch);
        }
        self.item_watch
            .lock()
            .retain(|group, _| groups.contains_key(&notice_prefix(group)));
        self.keep_watch_notices(|id| groups.keys().any(|prefix| id.starts_with(prefix)));
        let now = self.now();
        futures_util::stream::iter(groups.into_values())
            .for_each_concurrent(AT_ONCE, |(group, watches)| async move {
                // One that was just turned on does not wait out the failures before it.
                let fresh = watches.iter().any(|watch| watch.checked_at.is_none());
                if fresh || self.item_watch.due(&group, now) {
                    self.check_items(group, &watches).await;
                }
            })
            .await;
    }

    async fn check_items(&self, group: Group, watches: &[ItemWatch]) {
        let at = self.now();
        let asked = tokio::time::timeout(ASK_LIMIT, self.ask_items(group, watches))
            .await
            .unwrap_or_else(|_| Err(Problem::new("The service did not answer within 5 minutes")));
        let answers = asked.unwrap_or_else(|problem| vec![Err(problem); watches.len()]);
        let mut failed = Vec::new();
        for (watch, answer) in watches.iter().zip(answers) {
            match answer {
                Ok(items) => match self.store.record_item_check(watch, &items, at).await {
                    Ok(0) => {}
                    Ok(matched) => {
                        tracing::info!(automation = %watch.automation.id, matched, "new items match an automation");
                    }
                    Err(err) => {
                        tracing::warn!(%err, automation = %watch.automation.id, "could not record new items");
                    }
                },
                Err(problem) => failed.push((watch, problem)),
            }
        }
        let Some((first, problem)) = failed.first() else {
            self.item_watch.lock().remove(&group);
            let prefix = notice_prefix(&group);
            self.keep_watch_notices(|id| !id.starts_with(&prefix));
            return;
        };
        tracing::debug!(repository = %group.0, trigger = group.1.as_str(), why = problem.reason, "could not look for new items");
        self.item_watch.failed(group, at);
        // One notification for the repository, whatever number of automations watch it.
        let told = failed.iter().any(|(watch, _)| watch.notified);
        let since = failed.iter().filter_map(|(watch, _)| watch.failing_since);
        let long = since
            .min()
            .is_some_and(|since| at.0 - since.0 + EARLY_MS >= TELL_AFTER_MS);
        let tell = !told && !problem.offline && long;
        for (watch, problem) in &failed {
            let failure = WatchFailure {
                reason: &problem.reason,
                offline: problem.offline,
                notified: told || tell,
            };
            if let Err(err) = self
                .store
                .record_item_check_failure(watch, failure, at)
                .await
            {
                tracing::warn!(%err, automation = %watch.automation.id, "could not record a failed check");
            }
        }
        if tell {
            self.tell_watch_failed(&group, first, &problem.reason, at)
                .await;
        }
    }

    /// What `group`'s repository has for each of `watches`, from one request for the items and, only
    /// when an item's match hangs on it, one for who is signed in.
    async fn ask_items(
        &self,
        group: Group,
        watches: &[ItemWatch],
    ) -> Result<Vec<Result<Vec<SeenItem>, Problem>>, Problem> {
        let (repository, trigger) = group;
        let cancel = CancellationToken::new();
        let source = self
            .item_source(repository, trigger)
            .await
            .map_err(|err| Problem::new(err.message()))?;
        let cursor = watches.iter().map(|watch| watch.cursor.0).min();
        let since = (cursor.unwrap_or_default() - CLOCK_SLACK_MS).max(0);
        let oldest = watches.iter().filter_map(|watch| watch.oldest_unmatched);
        let found = source
            .changed(since, oldest.min().map(|at| at.0), &cancel)
            .await?;

        let handles = source.has_handles();
        let mut me = None;
        let mut answers = Vec::with_capacity(watches.len());
        for watch in watches {
            let mut items = Vec::new();
            let mut problem = None;
            for item in &found {
                if item.opened_at < watch.watching_since && watch.oldest_unmatched.is_none() {
                    continue;
                }
                let matches = match judge(&watch.automation.draft.spec, item, handles) {
                    Verdict::Matches => true,
                    Verdict::Not => false,
                    Verdict::IfMine => {
                        if me.is_none() {
                            me = Some(source.me(&cancel).await);
                        }
                        match &me {
                            Some(Ok(me)) => item.by.as_ref().is_some_and(|by| same(&by.id, &me.id)),
                            Some(Err(why)) => {
                                problem = Some(why.clone());
                                break;
                            }
                            None => false,
                        }
                    }
                };
                items.push(SeenItem {
                    key: item.key.clone(),
                    opened_at: item.opened_at,
                    matches,
                });
            }
            answers.push(problem.map_or(Ok(items), Err));
        }
        Ok(answers)
    }

    async fn tell_watch_failed(
        &self,
        group: &Group,
        watch: &ItemWatch,
        reason: &str,
        at: UnixMillis,
    ) {
        let repository = match self.store.get_repository(group.0).await {
            Ok(Some(repository)) => repository.name,
            _ => "a repository".to_owned(),
        };
        let what = if group.1 == AutomationRunTrigger::Issue {
            "issues"
        } else {
            "pull requests"
        };
        let notice = HostNotice {
            id: format!("{}{}", notice_prefix(group), at.0),
            kind: HostNoticeKind::AutomationWatch,
            title: format!("Cannot check {repository} for new {what}"),
            text: format!(
                "“{}” does not start until this works again. {reason}",
                watch.automation.draft.name
            ),
            raised_at: at,
            run: None,
            chat_id: None,
            automation_id: Some(watch.automation.id),
        };
        self.host_state
            .notices
            .send_modify(|held| held.push(notice));
    }

    /// End the watch's notices whose id `keep` refuses.
    fn keep_watch_notices(&self, keep: impl Fn(&str) -> bool) {
        self.host_state.notices.send_if_modified(|held| {
            let before = held.len();
            held.retain(|notice| {
                notice.kind != HostNoticeKind::AutomationWatch || keep(&notice.id)
            });
            held.len() != before
        });
    }
}

#[cfg(test)]
pub(crate) mod tests;
