//! Runs on issues and pull requests (plan a499dbeb, A4, A6 to A8): each item the watch matched
//! (`item_watch`) gets its automation's one automatic run, oldest opened first.
//!
//! The matched items are the queue. One becomes a run only while fewer than [`MAX_WAITING`] runs of
//! the automation wait and it made fewer than [`MAX_PER_HOUR`] in the last hour; the rest stay
//! items, and every pass and every run that ends tries again. The run, its subject and the item's new
//! state are one transaction, so `otd` going away at any point neither repeats nor loses one.
//!
//! Each item is read again first. One closed since is dropped, and so is one the automation opened
//! itself ([`Service::whose`]). One that may be its own waits until the run that may have opened it
//! ends.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use futures_util::StreamExt as _;
use jsonrpsee::core::RpcResult;
use ot_api::domain::{
    Automation, AutomationId, AutomationRunId, AutomationRunTrigger, Checkout, CheckoutKind, Issue,
    IssueTrackerKind, IssueUser, Overlap, PullRequestDetail, PullRequestRef, RepositoryId,
    RepositoryPullRequestState, RunSubject, UnixMillis,
};
use ot_api::{ApiError, ItemLimit, ItemTestResult, ItemWatchStatus};
use ot_automation::is_worktree_branch;
use ot_chat::worktrees::pull_request_base;
use ot_git::{Git, branch_of, slug};
use ot_issues::IssueError;
use ot_store::{
    AutomationItem, Change, EntityChanged, ItemFire, ItemTrace, PullHead, StoreError, WaitingFire,
};
use ot_webhook::{ItemData, PullRequestData, render_item_prompt};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::automation_queue::{Admission, MAX_WAITING};
use crate::command_events::Event;
use crate::command_runs::Fired;
use crate::item_watch::{AT_ONCE, Source, same};
use crate::rpc::store_error;
use crate::webhook_intake::random_nonce;

/// The most runs an automation makes for its items in an hour.
const MAX_PER_HOUR: u32 = 20;
const HOUR_MS: i64 = 60 * 60 * 1000;
/// How long reading one item may take.
const READ_LIMIT: Duration = Duration::from_secs(60);
/// How many items may fail to be read before a pass gives up on an automation.
const MAX_FAILURES: u32 = 3;

/// An issue or a pull request as its service has it now.
#[derive(Clone, Debug)]
pub(crate) enum Item {
    Issue(RepositoryId, Box<Issue>),
    PullRequest(RepositoryId, IssueTrackerKind, Box<PullRequestDetail>),
}

impl Item {
    fn is_open(&self) -> bool {
        match self {
            Self::Issue(_, issue) => issue.summary.state.category.is_open(),
            Self::PullRequest(_, _, pull) => pull.state == RepositoryPullRequestState::Open,
        }
    }

    pub(crate) fn subject(&self) -> RunSubject {
        match self {
            Self::Issue(repository_id, issue) => RunSubject::Issue {
                repository_id: *repository_id,
                tracker: issue.summary.tracker,
                key: issue.summary.key.clone(),
                title: issue.summary.title.clone(),
                url: issue.summary.url.clone(),
            },
            Self::PullRequest(repository_id, _, pull) => RunSubject::PullRequest {
                repository_id: *repository_id,
                number: pull.number,
                title: pull.title.clone(),
                url: pull.url.clone(),
            },
        }
    }

    /// The item as a prompt and an event file have it.
    fn data(&self) -> ItemData {
        match self {
            Self::Issue(_, issue) => {
                let summary = &issue.summary;
                let opened_by = summary.opened_by.as_ref().map(|by| by.login.clone());
                ItemData {
                    key: summary.key.clone(),
                    title: summary.title.clone(),
                    body: issue.body.clone(),
                    url: summary.url.clone(),
                    author: issue.author.clone().or(opened_by).unwrap_or_default(),
                    labels: summary.labels.iter().map(|l| l.name.clone()).collect(),
                    tracker: summary.tracker.as_str().to_owned(),
                    pull_request: None,
                }
            }
            Self::PullRequest(_, service, pull) => {
                let name = |side: &Option<PullRequestRef>| {
                    side.as_ref()
                        .map(|side| side.name.clone())
                        .unwrap_or_default()
                };
                ItemData {
                    key: pull.number.to_string(),
                    title: pull.title.clone(),
                    body: pull.description.clone().unwrap_or_default(),
                    url: pull.url.clone(),
                    author: pull.author.clone().unwrap_or_default(),
                    labels: pull.labels.clone(),
                    tracker: service.as_str().to_owned(),
                    pull_request: Some(PullRequestData {
                        branch: name(&pull.head),
                        base: name(&pull.base),
                        from_fork: pull.from_fork,
                    }),
                }
            }
        }
    }

    fn url(&self) -> &str {
        match self {
            Self::Issue(_, issue) => &issue.summary.url,
            Self::PullRequest(_, _, pull) => &pull.url,
        }
    }

    /// The branch a pull request asks to merge.
    fn head(&self) -> Option<&str> {
        match self {
            Self::Issue(..) => None,
            Self::PullRequest(_, _, pull) => pull
                .head
                .as_ref()
                .map(|head| head.name.as_str())
                .filter(|name| !name.is_empty()),
        }
    }

    /// The base of a worktree at a pull request's head, and whether that is from a fork. A branch
    /// name says nothing of a fork's, so only the repository's own is fetched by it.
    fn pull_base(&self) -> Option<(String, Option<bool>)> {
        let Self::PullRequest(_, service, pull) = self else {
            return None;
        };
        let branch = self
            .head()
            .filter(|_| *service == IssueTrackerKind::AzureDevOps && pull.from_fork == Some(false));
        Some((pull_request_base(pull.number, branch), pull.from_fork))
    }

    /// Whether `me` opened it; `None` when its service names nobody.
    fn is_by(&self, me: &IssueUser) -> Option<bool> {
        match self {
            Self::Issue(_, issue) => issue
                .summary
                .opened_by
                .as_ref()
                .map(|by| same(&by.id, &me.id)),
            // Only a name here. It decides whether to hold an item, never whether it matches.
            Self::PullRequest(_, _, pull) => pull.author.as_ref().map(|author| {
                [Some(&me.login), Some(&me.id), me.name.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|name| same(name, author))
            }),
        }
    }
}

impl Source {
    /// Item `key` of `repository`, whatever its state.
    pub(crate) async fn read(
        &self,
        repository: RepositoryId,
        key: &str,
    ) -> Result<Item, IssueError> {
        let cancel = CancellationToken::new();
        let key = key.trim();
        let key = key.strip_prefix('#').unwrap_or(key);
        if key.is_empty() {
            return Err(IssueError::Invalid("name an item by its key".to_owned()));
        }
        let read = async {
            match self {
                Self::Issues(tracker) => tracker
                    .get(key, &cancel)
                    .await
                    .map(|issue| Item::Issue(repository, Box::new(issue))),
                Self::PullRequests(forge) => {
                    let number = key.parse().map_err(|_| {
                        IssueError::Invalid(format!("{key:?} is not a pull request's number"))
                    })?;
                    forge
                        .pull_request_detail(number, &cancel)
                        .await
                        .map(|pull| Item::PullRequest(repository, forge.service(), Box::new(pull)))
                }
            }
        };
        tokio::time::timeout(READ_LIMIT, read)
            .await
            .unwrap_or_else(|_| {
                Err(IssueError::Failed(
                    "the service did not answer within a minute".to_owned(),
                ))
            })
    }
}

/// Whether an automation opened an item itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    Its,
    /// A run that is still going may have.
    MaybeIts,
    Others,
}

/// The part of an item's URL that names it, without the title some services put after the key.
fn url_stem<'a>(url: &'a str, key: &str) -> &'a str {
    let named = format!("/{key}");
    match url.rfind(&named) {
        Some(at) => &url[..at + named.len()],
        None => url.trim_end_matches('/'),
    }
}

/// Whether `text` has the URL `stem`, and not only a longer one (`/issues/4` in `/issues/42`).
fn mentions(text: &str, stem: &str) -> bool {
    !stem.is_empty()
        && text.match_indices(stem).any(|(at, _)| {
            !text[at + stem.len()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
        })
}

/// Whether one of a run's `folders` is the worktree made on `branch`, by its name.
fn made_on(folders: &[String], branch: &str) -> bool {
    let name = slug(branch, 80);
    is_worktree_branch(branch)
        && folders.iter().any(|folder| {
            Path::new(folder).components().any(|part| {
                let part = part.as_os_str().to_string_lossy();
                part == name.as_str()
                    || part
                        .strip_suffix(name.as_str())
                        .is_some_and(|repository| repository.ends_with('-'))
            })
        })
}

impl Service {
    /// Start a run for each matched item that there is room for.
    #[doc(hidden)]
    pub async fn start_item_runs(&self) {
        if self.commands.is_closed() {
            return;
        }
        let watches = match self.store.item_watches().await {
            Ok(watches) => watches,
            Err(err) => {
                tracing::warn!(%err, "could not read the automations that items start");
                return;
            }
        };
        futures_util::stream::iter(watches)
            .for_each_concurrent(AT_ONCE, |watch| async move {
                let automation = &watch.automation;
                if let Err(err) = self.start_items(automation).await {
                    tracing::warn!(%err, automation = %automation.id, "could not start runs for its items");
                }
            })
            .await;
    }

    async fn start_items(&self, automation: &Automation) -> Result<(), StoreError> {
        let id = automation.id;
        let waiting = self.store.waiting_items(id).await?;
        let Some(trigger) = automation.draft.spec.outside_trigger() else {
            return Ok(());
        };
        if waiting.is_empty() || !self.has_item_room(automation).await? {
            return Ok(());
        }
        if let Some(why) = self.automation_agent_refusal(automation).await? {
            tracing::debug!(automation = %id, why, "its items wait");
            return Ok(());
        }
        let repository = automation.draft.workspace.repository_id();
        let source = match self.item_source(repository, trigger).await {
            Ok(source) => source,
            Err(err) => {
                tracing::debug!(automation = %id, why = err.message(), "its items cannot be read");
                return Ok(());
            }
        };
        let mut failures = 0;
        for row in waiting {
            if !self.has_item_room(automation).await? {
                return Ok(());
            }
            let item = match source.read(repository, &row.key).await {
                Ok(item) if item.is_open() => item,
                Ok(_) | Err(IssueError::NotFound(_)) => {
                    tracing::info!(automation = %id, item = row.key, "an item was closed before its run");
                    self.ignore_item(automation, &row).await?;
                    continue;
                }
                Err(err) => {
                    tracing::debug!(automation = %id, item = row.key, %err, "could not read an item");
                    failures += 1;
                    if failures == MAX_FAILURES {
                        return Ok(());
                    }
                    continue;
                }
            };
            match self.whose(automation, &row, &item, &source).await? {
                Whose::Others => {}
                Whose::Its => {
                    tracing::info!(automation = %id, item = row.key, "an automation does not start on its own item");
                    self.ignore_item(automation, &row).await?;
                    continue;
                }
                Whose::MaybeIts => continue,
            }
            if !self.start_item(automation, trigger, &row, &item).await? {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn ignore_item(
        &self,
        automation: &Automation,
        row: &AutomationItem,
    ) -> Result<(), StoreError> {
        match self
            .store
            .ignore_item(automation.id, &row.key, self.now())
            .await
        {
            // Turned off or edited meanwhile.
            Ok(()) | Err(StoreError::NotFound(_)) => Ok(()),
            Err(err) => Err(err),
        }
    }

    /// How the watch of an automation that items start goes, for its page and the list; `None` for one that
    /// watches nothing now.
    pub(crate) async fn item_watch_status(
        &self,
        automation: &Automation,
    ) -> Result<Option<ItemWatchStatus>, StoreError> {
        if !automation.enabled || !automation.draft.spec.watches_items() {
            return Ok(None);
        }
        let Some(progress) = self.store.item_watch_progress(automation.id).await? else {
            return Ok(None);
        };
        let held_by = if progress.waiting == 0 {
            None
        } else {
            self.item_limit(automation).await?
        };
        Ok(Some(ItemWatchStatus {
            checked_at: progress.checked_at,
            succeeded_at: progress.succeeded_at,
            error: progress.error,
            offline: progress.offline,
            waiting: progress.waiting,
            held_by,
        }))
    }

    async fn has_item_room(&self, automation: &Automation) -> Result<bool, StoreError> {
        Ok(self.item_limit(automation).await?.is_none())
    }

    /// The limit that leaves no room for another run of the automation on an item now.
    async fn item_limit(&self, automation: &Automation) -> Result<Option<ItemLimit>, StoreError> {
        let since = UnixMillis(self.now().0 - HOUR_MS);
        if self.store.item_runs_since(automation.id, since).await? >= MAX_PER_HOUR {
            return Ok(Some(ItemLimit::PerHour { runs: MAX_PER_HOUR }));
        }
        if self.store.automation_load(automation.id).await?.waiting >= MAX_WAITING {
            return Ok(Some(ItemLimit::Waiting { runs: MAX_WAITING }));
        }
        Ok(None)
    }

    /// Start `row`'s run, put it in line, or skip it as the automation's overlap says. `false` when
    /// nothing more of this automation starts now.
    async fn start_item(
        &self,
        read: &Automation,
        trigger: AutomationRunTrigger,
        row: &AutomationItem,
        item: &Item,
    ) -> Result<bool, StoreError> {
        let _starting = self.start_lock().await;
        // As it is now: the services were asked since.
        let Some(automation) = self.store.get_automation(read.id).await?.filter(|now| {
            now.enabled
                && now.deleted_at.is_none()
                && now.draft.spec == read.draft.spec
                && now.draft.workspace.repository_id() == read.draft.workspace.repository_id()
        }) else {
            return Ok(false);
        };
        if !self.has_item_room(&automation).await? {
            return Ok(false);
        }
        let now = self.now();
        let skip = async |reason: &str| {
            let skipped = self
                .store
                .skip_item(automation.id, &row.key, &item.subject(), reason, now)
                .await;
            match skipped {
                Ok(_) | Err(StoreError::NotFound(_)) => Ok(true),
                Err(err) => Err(err),
            }
        };
        let wait = match self.admission(&automation).await? {
            Admission::Start => None,
            Admission::Wait(why) => Some(why),
            Admission::Skip(why) if automation.draft.overlap == Overlap::Skip => {
                return skip(&why).await;
            }
            // No room after all.
            Admission::Skip(_) => return Ok(false),
        };
        let fired = self
            .fire_item(
                &automation,
                trigger,
                item,
                Some(&row.key),
                wait.as_deref(),
                now,
            )
            .await;
        match fired {
            Ok(_) => {
                tracing::info!(automation = %automation.id, item = row.key, waits = wait.is_some(), "an item started a run");
                // The scheduler times it and keeps the Mac awake.
                self.automation_changed().notify_one();
                Ok(true)
            }
            // It no longer waits.
            Err(StoreError::NotFound("waiting item")) => Ok(true),
            Err(StoreError::CheckOutRefused(why)) => skip(&why).await,
            // The database, not the item: try again on the next pass.
            Err(err @ (StoreError::Database(_) | StoreError::Io(..))) => Err(err),
            Err(err) => {
                tracing::warn!(%err, automation = %automation.id, item = row.key, "could not start a run for an item");
                skip(&format!("could not start: {err}")).await
            }
        }
    }

    /// Fire `automation` on `item`, under [`Service::start_lock`]: its one automatic run when it
    /// `claims` the waiting item of that key, else one a person asked for. With `wait`, the reason it
    /// cannot start yet, the run waits its turn.
    pub(crate) async fn fire_item(
        &self,
        automation: &Automation,
        trigger: AutomationRunTrigger,
        item: &Item,
        claims: Option<&str>,
        wait: Option<&str>,
        now: UnixMillis,
    ) -> Result<Fired, StoreError> {
        let (subject, data) = (item.subject(), item.data());
        let base = item.pull_base();
        let fire = ItemFire {
            subject: &subject,
            claims,
            pull: base.as_ref().map(|(base, from_fork)| PullHead {
                base,
                from_fork: *from_fork,
            }),
        };
        let run_id = AutomationRunId::new_v7();
        let event = automation
            .draft
            .command()
            .map(|_| Event::new(automation, run_id, trigger, now).item(&data));
        // Rendered now also for a run that waits: the item may be gone by its turn.
        let prompt = match &event {
            Some(_) => String::new(),
            None => render_item_prompt(&automation.draft.prompt, &data, &random_nonce()),
        };
        if let Some(reason) = wait {
            let fire = WaitingFire {
                run_id,
                trigger,
                scheduled_for: now,
                prompt: event.is_none().then_some(prompt.as_str()),
                delivery: None,
                item: Some(fire),
                reason,
                as_agent: false,
            };
            let run = self
                .queue_run(automation, fire, event.as_ref(), now)
                .await?;
            return Ok(Fired::Waiting(Box::new(run)));
        }
        if let Some(event) = event {
            let fired = self
                .store
                .fire_item_command(automation.id, run_id, trigger, fire, now);
            let run = self.start_command(&event, fired).await?;
            return Ok(Fired::Command(Box::new(run)));
        }
        let fired = self
            .store
            .fire_item_automation(automation.id, trigger, &prompt, fire, now)
            .await?;
        self.steer_fired_run(automation, &fired).await;
        Ok(Fired::Prompt(Box::new(fired)))
    }

    /// Item `key` of the repository `automation` watches, whatever its state, for a person who named it.
    pub(crate) async fn named_item(
        &self,
        automation: &Automation,
        kind: AutomationRunTrigger,
        key: &str,
    ) -> RpcResult<Item> {
        let repository = automation.draft.workspace.repository_id();
        let source = self.item_source(repository, kind).await?;
        let read = source.read(repository, key).await;
        read.map_err(crate::pull_requests::detail_error)
    }

    /// The prompt a run of the automation on item `key` would get, starting nothing.
    pub(crate) async fn test_item(&self, id: AutomationId, key: &str) -> RpcResult<ItemTestResult> {
        let automation = self
            .store
            .get_automation(id)
            .await
            .map_err(store_error)?
            .filter(|automation| automation.deleted_at.is_none())
            .ok_or_else(|| ApiError::NotFound("automation".to_owned()))?;
        let draft = &automation.draft;
        let Some(kind) = draft
            .spec
            .outside_trigger()
            .filter(|_| draft.spec.watches_items())
        else {
            return Err(ApiError::Invalid(
                "only an automation that issues or pull requests start is tried on one".to_owned(),
            )
            .into());
        };
        let item = self.named_item(&automation, kind, key).await?;
        let runs_command = draft.command().is_some();
        Ok(ItemTestResult {
            item: item.subject(),
            prompt: (!runs_command)
                .then(|| render_item_prompt(&draft.prompt, &item.data(), &random_nonce())),
            runs_command,
        })
    }

    /// Whether the automation opened `item` itself (A7). The signs, any of which is enough: one of
    /// its threads filed it through OpenThrottle or has it as its pull request, its head branch is that
    /// of a worktree made for one of its runs or threads, or what such a run printed while the item was
    /// opened holds its URL. Without one it is held while a run that may have opened it goes on.
    async fn whose(
        &self,
        automation: &Automation,
        row: &AutomationItem,
        item: &Item,
        source: &Source,
    ) -> Result<Whose, StoreError> {
        let id = automation.id;
        let repository_id = automation.draft.workspace.repository_id();
        let reference = item.subject().reference();
        let trace = ItemTrace {
            reference: &reference,
            repository_id,
            key: &row.key,
            url: item.url(),
            opened_at: row.opened_at,
            first_seen_at: row.first_seen_at,
        };
        if self.store.automation_linked_item(id, &trace).await? {
            return Ok(Whose::Its);
        }
        if let Some(head) = item.head() {
            let worked = self.store.automation_worked_in(id, &trace).await?;
            // The checkout the user gave it is theirs, and so may be its branch.
            let given = automation.draft.workspace.checkout_id();
            let made = |checkout: &&Checkout| {
                checkout.kind == CheckoutKind::Worktree
                    && checkout.repository_id == repository_id
                    && Some(checkout.id) != given
            };
            let own: Vec<&Checkout> = worked
                .checkouts
                .iter()
                .filter(made)
                .filter(|checkout| checkout.managed)
                .collect();
            if made_on(&worked.folders, head)
                || own.iter().any(|own| own.branch.as_deref() == Some(head))
            {
                return Ok(Whose::Its);
            }
            // The agent may have moved it to another branch.
            let (git, cancel) = (Git::new("git"), CancellationToken::new());
            for checkout in &own {
                let folder = Path::new(&checkout.path);
                if folder.is_dir()
                    && branch_of(&git, folder, &cancel).await.as_deref() == Some(head)
                {
                    return Ok(Whose::Its);
                }
            }
            // A plan run's worktree, or another thread's.
            let others = self.store.list_checkouts(Some(repository_id)).await?;
            if others
                .iter()
                .filter(made)
                .any(|checkout| checkout.branch.as_deref() == Some(head))
            {
                return Ok(Whose::Others);
            }
        }
        let printed = self.printed(automation, &trace).await?;
        if !printed && !self.store.automation_may_have_opened(id, &trace).await? {
            return Ok(Whose::Others);
        }
        // Agents work as the signed-in account. Not knowing who that is says nothing.
        let me = tokio::time::timeout(READ_LIMIT, source.me(&CancellationToken::new())).await;
        if let Ok(Ok(me)) = me
            && item.is_by(&me) == Some(false)
        {
            return Ok(Whose::Others);
        }
        Ok(if printed { Whose::Its } else { Whose::MaybeIts })
    }

    /// Whether something the automation ran while the item was opened printed its URL.
    async fn printed(
        &self,
        automation: &Automation,
        trace: &ItemTrace<'_>,
    ) -> Result<bool, StoreError> {
        let stem = url_stem(trace.url, trace.key);
        if stem.is_empty() {
            return Ok(false);
        }
        let output = self
            .store
            .automation_output_with(automation.id, trace, stem)
            .await?;
        if output.iter().any(|text| mentions(text, stem)) {
            return Ok(true);
        }
        for log in self
            .store
            .automation_logs_around(automation.id, trace)
            .await?
        {
            // One that was cleaned up, or not written yet, says nothing.
            if let Ok(log) = tokio::fs::read(&log).await
                && mentions(&String::from_utf8_lossy(&log), stem)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Return once a run that was going has ended while items wait for one: there may be room, or
    /// an item it held. `going` is what was going, kept between calls.
    pub(crate) async fn run_ended_with_items_waiting(
        &self,
        changes: &mut broadcast::Receiver<EntityChanged>,
        going: &mut HashSet<AutomationRunId>,
    ) {
        loop {
            match changes.recv().await {
                Ok(EntityChanged {
                    change: Change::AutomationRunChanged(_),
                    ..
                })
                | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Ok(_) => continue,
                // Never: the store this service holds is the sender.
                Err(broadcast::error::RecvError::Closed) => return std::future::pending().await,
            }
            let Ok(open) = self.store.open_automation_runs().await else {
                continue;
            };
            let open: HashSet<_> = open.iter().map(|run| run.id).collect();
            let ended = going.iter().any(|run| !open.contains(run));
            *going = open;
            if ended && self.store.any_item_waits().await.unwrap_or(false) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests;
