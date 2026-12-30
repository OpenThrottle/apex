//! Toasts for what the daemon does while the app is open: a pull request a chat opened, a plan
//! run that settled, and a chat's or a run's pull request that merged.
//!
//! They follow the same no-flood rule as [`crate::notifications`]: only a change seen *after* a
//! baseline is news. What a load or a reconnect brings is recorded silently (the chat list's
//! pages for pull requests, a run's first sight for runs), and each toast is raised once.
//!
//! - **Pull request opened.** The chat list stream sends every chat change, carrying the chat's
//!   first pull request address (otd records it as the turn settles). A change from a *known* value (none, or
//!   another URL) to a new one toasts. A chat first seen from the stream, rather than from a page
//!   load, has no previous value, so it only records. Skipped while that chat is the one on screen.
//! - **Plan run settled.** No stream event says a run settled (`EntityChanged` has no run
//!   variant, `TaskStatusChanged` is per task). So the app watches the runs it knows to be open:
//!   it learns of one when a plan detail or run screen loads it, when this app starts one, or
//!   when a task of a plan goes `InProgress` (it then reads that plan's runs once), and polls
//!   each every few seconds with `Effect::PollOutput` under a private generation until it
//!   settles. Only the transition from open to settled toasts, so a run that had already settled
//!   when first seen does not.
//! - **Pull request merged** (OT plan 700f39eb). otd's `pr_watch` asks the forge and records a
//!   merge. For a chat it rides the chat list stream (each pull request carries `mergedAt`): a
//!   known chat's pull request seen unmerged that comes back merged toasts. Raised even while
//!   that chat is on screen (the merge happened elsewhere), without "Open chat" then. For a run
//!   it is `Change::PlanRunsChanged`: when the plan has a run seen with an unmerged pull request,
//!   the app reads the plan's runs once, and that run coming back merged toasts. A pull request
//!   first seen already merged, on a load, a first stream sight or a replay, does not.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ot_client::Change;
use ot_client::domain::{
    Chat, ChatId, ChatListItem, PlanId, PlanRun, RunId, RunStatus, WorkStatus,
};
use ot_toast::ToastDuration;

use super::{App, ConnectionEvent, Event, Route};
use crate::chat_list;
use crate::chat_ref::pr_label;
use crate::detail;
use crate::effect::Effect;
use crate::run_screen;
use crate::toasts::{Toast, ToastAction, ToastLink};

/// The `generation` of the polls the watch makes: a run screen's chain counts up from zero, so it
/// never answers to these and they never answer to it.
pub(super) const WATCH_GENERATION: u64 = u64::MAX;

/// How often an open run is read while nothing else is looking at it.
const RUN_POLL: Duration = Duration::from_secs(5);

/// How long a "pull request opened" or "run completed" toast stays.
const NEWS_FOR: Duration = Duration::from_secs(8);

/// The same, for a toast.
pub(super) const fn news_duration() -> ToastDuration {
    ToastDuration::After(NEWS_FOR)
}

/// What the watch knows.
#[derive(Debug, Default)]
pub(super) struct Watch {
    /// Each chat's first pull request address as last seen, from a page or the stream.
    pr_urls: HashMap<ChatId, Option<String>>,
    /// Chats the stream has reported since the connection began: a page that arrives after
    /// is older than what the stream said, so it does not overwrite them.
    fresh: HashSet<ChatId>,
    /// Runs seen open, and whether a poll for each is in flight.
    open_runs: HashMap<RunId, WatchedRun>,
    /// Runs already told about.
    told: HashSet<RunId>,
    /// Plans whose runs are being read because a task started or a run changed, so a replay
    /// asks once.
    loading: HashSet<PlanId>,
    /// Each chat's pull requests as last seen: address and whether it had merged.
    pr_merged: HashMap<ChatId, HashMap<String, bool>>,
    /// Settled runs seen with a pull request that has not merged, by plan.
    unmerged_runs: HashMap<RunId, PlanId>,
    /// Runs whose merge was already told about.
    told_merged: HashSet<RunId>,
}

#[derive(Debug)]
struct WatchedRun {
    plan_id: PlanId,
    polling: bool,
}

impl App {
    /// Look at an event on its way in: record what it shows and return the toasts and polls it
    /// calls for. Runs before the screens handle the event.
    pub(super) fn watch_event(&mut self, event: &Event) -> Vec<Effect> {
        match event {
            Event::ChatList(chat_list::Event::Loaded { more: _, page, .. }) => {
                for item in &page.items {
                    if !self.watch.fresh.contains(&item.chat.id) {
                        self.watch.pr_urls.insert(
                            item.chat.id,
                            item.chat.first_pull_request_url().map(str::to_owned),
                        );
                        self.watch
                            .pr_merged
                            .insert(item.chat.id, merged_states(&item.chat));
                    }
                }
                Vec::new()
            }
            Event::ChatList(chat_list::Event::Changed { item, .. }) => self.watch_chat(item),
            Event::Connection(ConnectionEvent::Connected) => {
                self.watch.fresh.clear();
                // A poll in flight died with the connection; start them again.
                for run in self.watch.open_runs.values_mut() {
                    run.polling = false;
                }
                self.watch.loading.clear();
                // `apply` arms them once the link is up.
                Vec::new()
            }
            Event::Run(run_screen::Event::LoadFailed { plan_id, .. }) => {
                self.watch.loading.remove(plan_id);
                Vec::new()
            }
            Event::Run(run_screen::Event::Loaded { plan_id, runs, .. }) => {
                self.watch.loading.remove(plan_id);
                self.watch_runs(runs)
            }
            Event::Detail(detail::Event::Loaded { runs, .. }) => self.watch_runs(runs),
            Event::Detail(detail::Event::RunStarted { run })
            | Event::RunStarted { run, .. }
            | Event::CancelRequested { run } => self.watch_runs(std::slice::from_ref(run)),
            Event::Run(run_screen::Event::OutputPolled {
                generation,
                run_id,
                run,
                ..
            }) => {
                if *generation == WATCH_GENERATION {
                    // Ours answered: it is a one-shot, so the run needs its next poll.
                    match run {
                        Some(_) => {
                            if let Some(watched) = self.watch.open_runs.get_mut(run_id) {
                                watched.polling = false;
                            }
                        }
                        None => {
                            self.watch.open_runs.remove(run_id);
                        }
                    }
                }
                run.as_ref()
                    .map_or_else(Vec::new, |run| self.watch_runs(std::slice::from_ref(run)))
            }
            Event::Run(run_screen::Event::PollFailed {
                generation: WATCH_GENERATION,
                run_id,
                ..
            }) => {
                // Only that run's chain ended; `apply` arms it again while online, and the
                // reconnect does when the daemon was unreachable.
                if let Some(watched) = self.watch.open_runs.get_mut(run_id) {
                    watched.polling = false;
                }
                Vec::new()
            }
            Event::EntityChanged(changed) => match changed.change {
                Change::PlanRunsChanged(plan_id) => {
                    let watched = self.watch.unmerged_runs.values().any(|id| *id == plan_id);
                    if watched && self.online() && self.watch.loading.insert(plan_id) {
                        vec![Effect::LoadRun { plan_id }]
                    } else {
                        Vec::new()
                    }
                }
                _ => Vec::new(),
            },
            Event::StatusChanged(change) => {
                // A task started: if its plan has a run we do not know, read the plan's runs once.
                let known = self
                    .watch
                    .open_runs
                    .values()
                    .any(|run| run.plan_id == change.plan_id);
                let on_screen = self
                    .run
                    .as_ref()
                    .is_some_and(|r| r.plan_id() == change.plan_id);
                if change.status == WorkStatus::InProgress
                    && !known
                    && !on_screen
                    && self.online()
                    && self.watch.loading.insert(change.plan_id)
                {
                    vec![Effect::LoadRun {
                        plan_id: change.plan_id,
                    }]
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        }
    }

    /// A chat as the stream reports it: a toast when its pull request link is new, and one for
    /// each of its pull requests seen unmerged that has merged.
    fn watch_chat(&mut self, item: &ChatListItem) -> Vec<Effect> {
        let chat = &item.chat;
        self.watch.fresh.insert(chat.id);
        let mut effects = self.watch_chat_merges(chat);
        effects.extend(self.watch_chat_opened(chat));
        effects
    }

    /// Toasts for the chat's pull requests that went from unmerged to merged since last seen.
    fn watch_chat_merges(&mut self, chat: &Chat) -> Vec<Effect> {
        let now = merged_states(chat);
        let Some(before) = self.watch.pr_merged.insert(chat.id, now.clone()) else {
            return Vec::new();
        };
        let on_screen = self.open_chat_id() == Some(chat.id);
        chat.pull_requests
            .iter()
            .filter(|pr| now.get(&pr.url) == Some(&true) && before.get(&pr.url) == Some(&false))
            .map(|pr| {
                let link = (!on_screen).then_some(ToastLink::Chat(chat.id));
                Effect::NewsToast(merged_toast(
                    &pr.url,
                    format!("pr-merged-{}", chat.id),
                    link,
                    "Open chat",
                ))
            })
            .collect()
    }

    /// The toast for a chat whose first pull request address is new.
    fn watch_chat_opened(&mut self, chat: &Chat) -> Vec<Effect> {
        let previous = self
            .watch
            .pr_urls
            .insert(chat.id, chat.first_pull_request_url().map(str::to_owned));
        let (Some(previous), Some(url)) = (previous, chat.first_pull_request_url()) else {
            return Vec::new();
        };
        if previous.as_deref() == Some(url) || self.open_chat_id() == Some(chat.id) {
            return Vec::new();
        }
        let toast = Toast::success("Pull request opened")
            .with_body(pr_label(url))
            .with_key(format!("pr-{}", chat.id))
            .with_duration(ToastDuration::After(NEWS_FOR))
            .with_action(
                "Open PR",
                ToastAction::OpenUrl {
                    url: url.to_owned(),
                },
                true,
            )
            .with_link("Open chat", ToastLink::Chat(chat.id));
        vec![Effect::NewsToast(toast)]
    }

    /// Runs as the daemon reports them: track the open ones, and toast one that was open and has
    /// settled; track the unmerged pull requests, and toast one seen unmerged that has merged.
    fn watch_runs(&mut self, runs: &[PlanRun]) -> Vec<Effect> {
        let mut effects = Vec::new();
        for run in runs {
            effects.extend(self.watch_run_merge(run));
            if !run.status.is_settled() {
                self.watch.open_runs.entry(run.id).or_insert(WatchedRun {
                    plan_id: run.plan_id,
                    polling: false,
                });
            } else if self.watch.open_runs.remove(&run.id).is_some()
                && self.watch.told.insert(run.id)
            {
                effects.extend(self.run_settled(run));
            }
        }
        effects
    }

    /// Track a run's unmerged pull request, and toast it once when it comes back merged.
    fn watch_run_merge(&mut self, run: &PlanRun) -> Vec<Effect> {
        if run.pr_number.is_none() {
            return Vec::new();
        }
        let (Some(url), Some(_)) = (run.pr_url.as_deref(), run.pr_merged_at) else {
            self.watch.unmerged_runs.insert(run.id, run.plan_id);
            return Vec::new();
        };
        if self.watch.unmerged_runs.remove(&run.id).is_none()
            || !self.watch.told_merged.insert(run.id)
        {
            return Vec::new();
        }
        let on_screen = matches!(
            self.tab.stack.last(),
            Some(Route::Run { plan_id, .. }) if *plan_id == run.plan_id
        );
        let link = (!on_screen).then_some(ToastLink::Run {
            plan_id: run.plan_id,
            run_id: Some(run.id),
        });
        vec![Effect::NewsToast(merged_toast(
            url,
            format!("pr-merged-{}", run.id),
            link,
            "Open run",
        ))]
    }

    /// Start a poll for every open run that has none and that no run screen is polling. Runs
    /// after the event is handled, so the link and the run screen are as the event left them; it
    /// costs nothing when no run is open.
    pub(super) fn arm_run_polls(&mut self) -> Vec<Effect> {
        if self.watch.open_runs.is_empty() || !self.online() {
            return Vec::new();
        }
        let screen = self.run.as_ref();
        self.watch
            .open_runs
            .iter_mut()
            .filter(|(id, run)| !run.polling && !screen.is_some_and(|s| s.is_polling(**id)))
            .map(|(run_id, run)| {
                run.polling = true;
                Effect::PollOutput {
                    plan_id: run.plan_id,
                    run_id: *run_id,
                    // Past every chunk: only the run's state is wanted.
                    after: Some(i64::MAX),
                    delay: RUN_POLL,
                    generation: WATCH_GENERATION,
                }
            })
            .collect()
    }

    /// The toast for a run that just settled; nothing for a cancelled one (the user did it) or
    /// when the run is the one on screen.
    fn run_settled(&self, run: &PlanRun) -> Vec<Effect> {
        let on_screen = matches!(
            self.tab.stack.last(),
            Some(Route::Run { plan_id, .. }) if *plan_id == run.plan_id
        );
        if on_screen {
            return Vec::new();
        }
        let plan = self
            .plans
            .plan_title(run.plan_id)
            .map(str::to_owned)
            .or_else(|| {
                self.detail
                    .as_ref()
                    .filter(|d| d.plan_id() == run.plan_id)
                    .map(|d| d.title().to_owned())
            })
            .or_else(|| {
                self.run
                    .as_ref()
                    .filter(|r| r.plan_id() == run.plan_id)
                    .map(|r| r.title().to_owned())
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Plan".to_owned());
        let reason = run
            .settled_reason
            .as_deref()
            .map(str::trim)
            .filter(|reason| !reason.is_empty());
        let link = ToastLink::Run {
            plan_id: run.plan_id,
            run_id: Some(run.id),
        };
        let key = format!("run-{}", run.id);
        let toast = match run.status {
            RunStatus::Completed => Toast::success("Plan run completed")
                .with_body(plan)
                .with_duration(ToastDuration::After(NEWS_FOR)),
            RunStatus::Failed => Toast::error(
                format!("{plan} run failed"),
                reason.unwrap_or("The run failed."),
            ),
            RunStatus::Stale => Toast::error(
                format!("{plan} run lost contact"),
                reason.unwrap_or("Contact was lost with whoever was executing the run."),
            ),
            RunStatus::Cancelled | RunStatus::Queued | RunStatus::InProgress => {
                return Vec::new();
            }
        };
        vec![Effect::NewsToast(
            toast.with_key(key).with_link("Open run", link),
        )]
    }
}

/// A chat's pull requests by address, and whether each had merged.
fn merged_states(chat: &Chat) -> HashMap<String, bool> {
    chat.pull_requests
        .iter()
        .map(|pr| (pr.url.clone(), pr.merged_at.is_some()))
        .collect()
}

/// The "Pull request merged" toast: "Open PR", and `link` under `label` when there is one.
fn merged_toast(url: &str, key: String, link: Option<ToastLink>, label: &str) -> Toast {
    let toast = Toast::success("Pull request merged")
        .with_body(pr_label(url))
        .with_key(key)
        .with_duration(ToastDuration::After(NEWS_FOR))
        .with_action(
            "Open PR",
            ToastAction::OpenUrl {
                url: url.to_owned(),
            },
            true,
        );
    match link {
        Some(link) => toast.with_link(label, link),
        None => toast,
    }
}
