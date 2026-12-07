//! Scheduled runs (plan 9be2c046): the list of schedules, live from `scheduling.subscribeList`.
//!
//! Each row carries the schedule in words, when it runs next as a relative time, how its last run
//! ended, and an enabled toggle. A schedule's detail is [`crate::schedule_detail`], and creating
//! or editing one is [`crate::schedule_editor`]. This module also holds the small helpers those
//! screens share: relative times and the run status labels.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ot_client::domain::{
    ApprovalState, Checkout, DriverCapabilities, ScheduleId, ScheduleRun, ScheduleRunId,
    ScheduleRunStatus, ScheduleRunTrigger, describe,
};
use ot_client::{ScheduleListChanged, ScheduleListItem};

use crate::app::Intent;
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::notifications::{self, NoticeTone, NotifyPrefs};
use crate::toasts::{RetryTarget, Toast, ToastLink};

/// What the schedule screens need beyond the schedule itself: the drivers' capabilities (models,
/// efforts, access) and every registered checkout, loaded once by the app (`chat.capabilities` and
/// `checkout.list`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ScheduleSetup {
    pub capabilities: Vec<DriverCapabilities>,
    pub checkouts: Vec<Checkout>,
}

/// How long before the list resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// One write to a schedule, from the list's toggle or the detail's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleWrite {
    SetEnabled(bool),
    /// Accept a schedule an agent made: it is enabled and starts firing.
    Approve,
    /// A copy, created disabled.
    Duplicate,
    Delete,
    /// Fire it now (trigger `runNow`).
    RunNow,
}

/// What a write answered with.
#[derive(Clone, Debug, PartialEq)]
pub enum ScheduleWritten {
    /// The schedule as it is now (after enabling or disabling it).
    Item(ScheduleListItem),
    /// The new, disabled copy.
    Duplicated(ScheduleListItem),
    Deleted,
    /// The run Run now started (the schedule itself is unchanged).
    RunStarted,
}

/// What can happen to the schedules list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The list came into view: load and follow it unless it is already live.
    Opened,
    /// Load again and resubscribe.
    Refresh,
    Loaded {
        generation: u64,
        items: Vec<ScheduleListItem>,
    },
    LoadFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// The list stream is established. `generation` echoes [`Effect::SubscribeScheduleList`].
    Subscribed {
        generation: u64,
    },
    SubscribeFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// A schedule changed: created, edited, toggled, deleted, fired, or one of its runs moved.
    Changed {
        generation: u64,
        change: ScheduleListChanged,
    },
    StreamEnded {
        generation: u64,
    },
    /// The enabled toggle of a row.
    ToggleTapped {
        schedule_id: ScheduleId,
        enabled: bool,
    },
    /// A write from the list went through (the app also hands it the detail's writes).
    Written {
        item: ScheduleListItem,
    },
    WriteFailed {
        schedule_id: ScheduleId,
        failure: ClientFailure,
    },
}

/// How a schedule's last run went.
#[derive(Clone, Debug, PartialEq)]
pub struct LastRunView {
    /// "Completed", "Failed", "Skipped" …
    pub status_label: String,
    pub tone: Tone,
    /// "2 h ago".
    pub when_label: String,
    /// A skipped (or failed) run's reason, in a line.
    pub reason: Option<String>,
}

/// One schedule row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduleRowView {
    pub id: String,
    pub name: String,
    /// The schedule in words: "Weekdays at 09:00", "Every 30 minutes", "Once on 3 Dec at 14:00".
    pub schedule_label: String,
    /// "Next run in 3 h", "Disabled", or "No more runs" (a once schedule that has fired).
    pub next_run_label: String,
    /// The next fire in Unix milliseconds, for a UI that wants its own formatting.
    pub next_run_ms: Option<i64>,
    pub last_run: Option<LastRunView>,
    pub enabled: bool,
    /// The toggle can be switched: online, and no write for this schedule is in flight.
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    /// A toggle is on its way to the daemon.
    pub toggling: bool,
    /// The v1 cron expression this schedule was imported from, when it could not be translated
    /// (D14): the schedule was imported disabled with a placeholder timing.
    pub imported_cron: Option<String>,
    /// An agent made this schedule and it waits for the user's approval (it is off and cannot
    /// run). Show a marker; the detail has the Approve button.
    pub approval_pending: bool,
}

/// The list, ready to draw. Open one with `Intent::OpenSchedule`; start a new one with
/// `Intent::OpenScheduleEditor` and no id.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduledView {
    pub rows: Vec<ScheduleRowView>,
    pub enabled_count: u32,
    pub loading: bool,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub empty_message: Option<String>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// The list's model.
#[derive(Debug)]
pub struct ScheduledScreen {
    /// Newest first.
    rows: Vec<ScheduleListItem>,
    generation: u64,
    sub_generation: u64,
    loading: bool,
    loaded: bool,
    live: bool,
    opened: bool,
    /// Followed for the tab's count whether or not it is on screen ([`Self::follow`]).
    counting: bool,
    online: bool,
    error: Option<String>,
    toggling: HashMap<ScheduleId, bool>,
    clock: Clock,
    /// Whether the app tells the user when a run settles, and which runs (see
    /// [`crate::notifications`]); `None` when this app has no notifications.
    notify: Option<NotifyPrefs>,
    /// The runs already seen settled, so each notifies once and none that settled before this
    /// client was watching does.
    seen: HashSet<ScheduleRunId>,
    /// The current load has arrived: until it has, a change is not known to be new.
    baselined: bool,
}

fn sort_key(item: &ScheduleListItem) -> (Reverse<i64>, Reverse<ScheduleId>) {
    (
        Reverse(item.schedule.created_at.0),
        Reverse(item.schedule.id),
    )
}

impl ScheduledScreen {
    #[must_use]
    pub fn new(clock: Clock) -> Self {
        Self {
            rows: Vec::new(),
            generation: 0,
            sub_generation: 0,
            loading: false,
            loaded: false,
            live: false,
            opened: false,
            counting: false,
            online: false,
            error: None,
            toggling: HashMap::new(),
            clock,
            notify: None,
            seen: HashSet::new(),
            baselined: false,
        }
    }

    /// Tell the user when a run settles, by `prefs` (`None`: never, and no need to follow the list
    /// unless it is open).
    pub(crate) fn set_notify(&mut self, prefs: Option<NotifyPrefs>) {
        self.notify = prefs;
    }

    /// Whether the list must be followed although it is not on screen: notifications are on.
    pub(crate) fn is_watching(&self) -> bool {
        self.notify.is_some_and(|prefs| prefs.enabled)
    }

    /// Start following the list if it is not live yet: what turning notifications on, or
    /// connecting with them on, needs.
    pub(crate) fn watch(&mut self) -> Vec<Effect> {
        if self.loaded && self.live {
            Vec::new()
        } else {
            self.refresh(Duration::ZERO)
        }
    }

    /// Follow the list from now on, on screen or not, so the tab's count stays live: loads it
    /// (again, after a reconnect).
    pub(crate) fn follow(&mut self) -> Vec<Effect> {
        self.counting = true;
        self.refresh(Duration::ZERO)
    }

    /// How many schedules the list holds (deleted ones are not listed); `None` until loaded.
    pub(crate) fn count(&self) -> Option<u32> {
        self.loaded
            .then(|| u32::try_from(self.rows.len()).ok())
            .flatten()
    }

    /// The notification a change calls for, if any, and note that its run has been seen. The same
    /// news is also an in-app toast (`Effect::Toast`): a shell that is frontmost shows that and
    /// holds back the system banner, and a shell that is not shows the banner only.
    fn observe(&mut self, item: &ScheduleListItem) -> Vec<Effect> {
        let Some(notify) = self.notify else {
            return Vec::new();
        };
        if !self.baselined || item.schedule.deleted_at.is_some() {
            return Vec::new();
        }
        let Some(run) = item.last_run.as_ref() else {
            return Vec::new();
        };
        if !notifications::is_decided(run) || !self.seen.insert(run.id) {
            return Vec::new();
        }
        let Some(notice) = notifications::notice(&notify, &item.schedule, run) else {
            return Vec::new();
        };
        let toast = match notice.tone {
            NoticeTone::Success => Toast::success(notice.title.clone()).with_body(&notice.body),
            NoticeTone::Warning => Toast::warning(notice.title.clone()).with_body(&notice.body),
            NoticeTone::Failure => Toast::error(notice.title.clone(), notice.body.clone()),
        };
        let toast = toast.with_key(format!("schedule-run-{}", notice.run_id));
        let toast = match notice.chat_id {
            Some(chat_id) => toast.with_link("Open chat", ToastLink::Chat(chat_id)),
            None => toast,
        };
        vec![
            Effect::Notify {
                run_id: notice.run_id,
                title: notice.title,
                body: notice.body,
                chat_id: notice.chat_id,
            },
            Effect::Toast(toast),
        ]
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.live = false;
            self.toggling.clear();
        }
    }

    /// Whether the list was ever opened, so it should follow reconnects.
    pub(crate) const fn is_open(&self) -> bool {
        self.opened
    }

    /// The loaded schedule with `id`, if any.
    pub(crate) fn item(&self, id: ScheduleId) -> Option<&ScheduleListItem> {
        self.rows.iter().find(|row| row.schedule.id == id)
    }

    /// Take a schedule out of the list (it was deleted).
    pub(crate) fn remove(&mut self, id: ScheduleId) {
        self.rows.retain(|row| row.schedule.id != id);
        self.toggling.remove(&id);
    }

    /// The loaded schedule's name, for the chat list's "Scheduled" marker.
    pub(crate) fn name_of(&self, id: ScheduleId) -> Option<&str> {
        self.item(id).map(|row| row.schedule.draft.name.as_str())
    }

    /// Put a schedule in the list (a write or a load of one answered with it).
    pub(crate) fn upsert(&mut self, item: ScheduleListItem) {
        let id = item.schedule.id;
        if item.schedule.deleted_at.is_some() {
            self.rows.retain(|row| row.schedule.id != id);
            return;
        }
        match self.rows.iter_mut().find(|row| row.schedule.id == id) {
            Some(row) => *row = item,
            None => self.rows.push(item),
        }
        self.rows.sort_by_key(sort_key);
    }

    fn refresh(&mut self, delay: Duration) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.sub_generation += 1;
        self.loading = true;
        self.live = false;
        self.baselined = false;
        vec![
            Effect::SubscribeScheduleList {
                generation: self.sub_generation,
                delay,
            },
            Effect::LoadSchedules {
                generation: self.generation,
            },
        ]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                // Opened offline: the reconnect loads it.
                self.opened = true;
                if self.loaded && self.live {
                    Vec::new()
                } else {
                    self.refresh(Duration::ZERO)
                }
            }
            Event::Refresh => {
                self.opened = true;
                self.refresh(Duration::ZERO)
            }
            Event::Loaded { generation, items } => {
                if generation == self.generation {
                    self.loading = false;
                    self.loaded = true;
                    self.error = None;
                    self.rows = items
                        .into_iter()
                        .filter(|item| item.schedule.deleted_at.is_none())
                        .collect();
                    self.rows.sort_by_key(sort_key);
                    // What had settled by now is not news, whatever it was: no flood at launch or
                    // after a reconnect.
                    let settled: Vec<ScheduleRunId> = self
                        .rows
                        .iter()
                        .filter_map(|row| row.last_run.as_ref())
                        .filter(|run| notifications::is_decided(run))
                        .map(|run| run.id)
                        .collect();
                    self.seen.extend(settled);
                    self.baselined = true;
                }
                Vec::new()
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Subscribed { generation } => {
                if generation == self.sub_generation {
                    self.live = true;
                }
                Vec::new()
            }
            Event::SubscribeFailed {
                generation,
                failure,
            } => {
                if generation == self.sub_generation {
                    self.live = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Changed { generation, change } => {
                if generation != self.sub_generation {
                    return Vec::new();
                }
                let notify = self.observe(&change.item);
                self.upsert(change.item);
                notify
            }
            Event::StreamEnded { generation } => {
                if generation == self.sub_generation
                    && self.online
                    && (self.opened || self.is_watching() || self.counting)
                {
                    self.refresh(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::ToggleTapped {
                schedule_id,
                enabled,
            } => {
                // A schedule an agent made is switched on by approving it, not by the toggle.
                let pending = self
                    .item(schedule_id)
                    .is_some_and(|item| item.schedule.approval_state == ApprovalState::Pending);
                if !self.online
                    || self.item(schedule_id).is_none()
                    || self.toggling.contains_key(&schedule_id)
                    || (pending && enabled)
                {
                    return Vec::new();
                }
                self.toggling.insert(schedule_id, enabled);
                vec![Effect::WriteSchedule {
                    schedule_id,
                    write: ScheduleWrite::SetEnabled(enabled),
                }]
            }
            Event::Written { item } => {
                self.toggling.remove(&item.schedule.id);
                self.upsert(item);
                Vec::new()
            }
            Event::WriteFailed {
                schedule_id,
                failure,
            } => match self.toggling.remove(&schedule_id) {
                Some(enabled) => Toast::action_failed_retry(
                    "Could not update the schedule",
                    &failure,
                    Intent::SetScheduleEnabled {
                        schedule_id: schedule_id.to_string(),
                        enabled,
                    },
                    RetryTarget::ScheduledList,
                ),
                None => Vec::new(),
            },
        }
    }

    /// The list as a UI draws it.
    #[must_use]
    pub fn view(&self) -> ScheduledView {
        let now = self.clock.now_ms();
        let rows: Vec<ScheduleRowView> = self
            .rows
            .iter()
            .map(|item| {
                let toggling = self.toggling.contains_key(&item.schedule.id);
                let reason = if !self.online {
                    Some(OFFLINE_REASON.to_owned())
                } else if toggling {
                    Some("Saving…".to_owned())
                } else {
                    None
                };
                row_view(item, now, toggling, reason)
            })
            .collect();
        ScheduledView {
            enabled_count: u32::try_from(rows.iter().filter(|r| r.enabled).count())
                .unwrap_or(u32::MAX),
            empty_message: (rows.is_empty() && !self.loading).then(|| {
                if self.loaded {
                    "No schedules yet. Create one to run a prompt on a clock.".to_owned()
                } else if self.online {
                    "Loading schedules…".to_owned()
                } else {
                    "Connect to the daemon to see your schedules.".to_owned()
                }
            }),
            rows,
            loading: self.loading,
            can_create: self.online,
            create_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            stale: !self.online,
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
        }
    }
}

fn row_view(
    item: &ScheduleListItem,
    now: i64,
    toggling: bool,
    disabled_reason: Option<String>,
) -> ScheduleRowView {
    let schedule = &item.schedule;
    let pending = schedule.approval_state == ApprovalState::Pending;
    let disabled_reason = disabled_reason.or_else(|| pending.then(|| APPROVE_FIRST.to_owned()));
    ScheduleRowView {
        id: schedule.id.to_string(),
        name: schedule.draft.name.clone(),
        schedule_label: describe(&schedule.draft.spec),
        next_run_label: if pending {
            AWAITING_APPROVAL.to_owned()
        } else {
            next_run_label(schedule.enabled, schedule.next_fire_at.map(|t| t.0), now)
        },
        next_run_ms: schedule
            .next_fire_at
            .filter(|_| schedule.enabled)
            .map(|t| t.0),
        last_run: item.last_run.as_ref().map(|run| last_run_view(run, now)),
        enabled: schedule.enabled,
        can_toggle: disabled_reason.is_none(),
        toggle_disabled_reason: disabled_reason,
        toggling,
        imported_cron: schedule.imported_cron.clone(),
        approval_pending: pending,
    }
}

/// What a schedule an agent made says where its next run would be, until it is approved.
pub(crate) const AWAITING_APPROVAL: &str = "Waiting for your approval";
/// Why a schedule an agent made cannot be switched on or run yet.
pub(crate) const APPROVE_FIRST: &str = "Approve it first: an agent made this schedule";

/// "Next run in 3 h", "Disabled", "No more runs".
pub(crate) fn next_run_label(enabled: bool, next_fire_ms: Option<i64>, now: i64) -> String {
    match (enabled, next_fire_ms) {
        (false, _) => "Disabled".to_owned(),
        (true, Some(at)) => format!("Next run {}", relative_time(now, at)),
        (true, None) => "No more runs".to_owned(),
    }
}

pub(crate) fn last_run_view(run: &ScheduleRun, now: i64) -> LastRunView {
    let at = run
        .finished_at
        .or(run.started_at)
        .map_or(run.created_at.0, |t| t.0);
    LastRunView {
        status_label: run_status_label(run.status).to_owned(),
        tone: run_tone(run),
        when_label: relative_time(now, at),
        reason: run_reason(run),
    }
}

/// What to say under a run: a skipped run's reason, a failed run's cause, a usage limit's window.
pub(crate) fn run_reason(run: &ScheduleRun) -> Option<String> {
    match run.status {
        ScheduleRunStatus::Skipped | ScheduleRunStatus::Failed => run.outcome.clone(),
        ScheduleRunStatus::Completed => run_warning(run),
        ScheduleRunStatus::UsageLimited => {
            let limit = match (&run.usage_limit_window, run.outcome.as_ref()) {
                (Some(window), _) => format!("Usage limit reached ({window})"),
                (None, Some(outcome)) => outcome.clone(),
                (None, None) => "Usage limit reached".to_owned(),
            };
            Some(match &run.held_reason {
                Some(held) => format!("{limit}; {held}"),
                None => limit,
            })
        }
        _ => None,
    }
}

/// What a `COMPLETED` run that was refused tool calls says: the agent reports success whatever it
/// could not do, so this is the only sign the work did not happen. `None` for every other run.
pub(crate) fn run_warning(run: &ScheduleRun) -> Option<String> {
    if run.status != ScheduleRunStatus::Completed || run.permission_denials == 0 {
        return None;
    }
    let calls = match run.permission_denials {
        1 => "1 tool call was".to_owned(),
        n => format!("{n} tool calls were"),
    };
    Some(format!(
        "Reported success, but {calls} blocked by permissions. Add the command to the schedule's allowed commands, or give it more access."
    ))
}

/// The tone a run is drawn in: its status's, except a completed run that was blocked, which is a
/// warning.
pub(crate) fn run_tone(run: &ScheduleRun) -> Tone {
    if run_warning(run).is_some() {
        Tone::Warning
    } else {
        run_status_tone(run.status)
    }
}

pub(crate) const fn run_status_label(status: ScheduleRunStatus) -> &'static str {
    match status {
        ScheduleRunStatus::Queued => "Queued",
        ScheduleRunStatus::Running => "Running",
        ScheduleRunStatus::Completed => "Completed",
        ScheduleRunStatus::Failed => "Failed",
        ScheduleRunStatus::Cancelled => "Cancelled",
        ScheduleRunStatus::Interrupted => "Interrupted",
        ScheduleRunStatus::UsageLimited => "Usage limit",
        ScheduleRunStatus::Skipped => "Skipped",
    }
}

pub(crate) const fn run_status_tone(status: ScheduleRunStatus) -> Tone {
    match status {
        ScheduleRunStatus::Queued | ScheduleRunStatus::Skipped => Tone::Neutral,
        ScheduleRunStatus::Running => Tone::Active,
        ScheduleRunStatus::Completed => Tone::Success,
        ScheduleRunStatus::Failed => Tone::Danger,
        ScheduleRunStatus::Cancelled
        | ScheduleRunStatus::Interrupted
        | ScheduleRunStatus::UsageLimited => Tone::Warning,
    }
}

pub(crate) const fn trigger_label(trigger: ScheduleRunTrigger) -> &'static str {
    match trigger {
        ScheduleRunTrigger::Schedule => "Scheduled",
        ScheduleRunTrigger::CatchUp => "Catch-up",
        ScheduleRunTrigger::RunNow => "Run now",
        ScheduleRunTrigger::Resume => "Resumed after usage limit",
    }
}

/// `at` relative to `now`, both Unix milliseconds: "in 3 h", "2 min ago", "just now". The amount
/// rounds to the nearest unit, and a value that would round up to the next unit moves to it
/// ("6 d 23 h" reads "in 7 d", never "in 6 d").
#[must_use]
pub fn relative_time(now: i64, at: i64) -> String {
    let delta = at.saturating_sub(now);
    let secs = delta.unsigned_abs() / 1000;
    let amount = match secs {
        0..=59 => None,
        60..=3569 => Some(format!("{} min", (secs + 30) / 60)),
        3570..=84_599 => Some(format!("{} h", (secs + 1800) / 3600)),
        _ => Some(format!("{} d", (secs + 43_200) / 86_400)),
    };
    match (amount, delta >= 0) {
        (None, true) => "in under a minute".to_owned(),
        (None, false) => "just now".to_owned(),
        (Some(amount), true) => format!("in {amount}"),
        (Some(amount), false) => format!("{amount} ago"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{
        ApprovalState, ChatAccess, Destination, MisfirePolicy, NewSchedule, Schedule,
        ScheduleCreatedVia, ScheduleDraft, ScheduleRunId, ScheduleSpec, UnixMillis, Weekday,
        Workspace,
    };
    use ot_client::domain::{CheckoutId, RepositoryId};

    use super::*;
    use crate::client::FailureKind;

    pub(crate) const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    pub(crate) fn draft(name: &str) -> ScheduleDraft {
        ScheduleDraft {
            name: name.to_owned(),
            prompt: "Summarize yesterday's commits".to_owned(),
            driver: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("medium".to_owned()),
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            workspace: Workspace::Checkout {
                repository_id: RepositoryId::new_v7(),
                checkout_id: CheckoutId::new_v7(),
            },
            spec: ScheduleSpec::AtTime {
                time: "09:00".to_owned(),
                weekdays: Weekday::WEEKDAYS.to_vec(),
            },
            timezone: "Europe/London".to_owned(),
            misfire: MisfirePolicy::RunOnce,
            timeout_minutes: 15,
            notify_on_success: false,
            allowed_commands: Vec::new(),
            keep_worktrees: 5,
            keep_days: None,
        }
    }

    pub(crate) fn item(name: &str, created: i64, enabled: bool) -> ScheduleListItem {
        let draft = draft(name);
        let new = NewSchedule {
            id: None,
            draft: draft.clone(),
            enabled,
            imported_cron: None,
            idempotency_key: None,
        };
        ScheduleListItem {
            description: format!("{} ({})", describe(&new.draft.spec), draft.timezone),
            schedule: Schedule {
                id: ScheduleId::new_v7(),
                draft,
                chat_id: None,
                anchor_at: UnixMillis(created),
                enabled,
                next_fire_at: enabled.then_some(UnixMillis(NOW + 3 * HOUR)),
                last_fired_at: None,
                imported_cron: None,
                created_via: ScheduleCreatedVia::App,
                approval_state: ApprovalState::Approved,
                deleted_at: None,
                created_at: UnixMillis(created),
                updated_at: UnixMillis(created),
            },
            last_run: None,
        }
    }

    pub(crate) fn run(
        schedule: ScheduleId,
        status: ScheduleRunStatus,
        outcome: Option<&str>,
    ) -> ScheduleRun {
        ScheduleRun {
            id: ScheduleRunId::new_v7(),
            schedule_id: schedule,
            trigger: ScheduleRunTrigger::Schedule,
            status,
            chat_id: None,
            turn_id: None,
            checkout_id: None,
            checkout_path: None,
            scheduled_for: UnixMillis(NOW - 2 * HOUR),
            outcome: outcome.map(str::to_owned),
            usage_limit_window: None,
            usage_limit_resets_at: None,
            created_at: UnixMillis(NOW - 2 * HOUR),
            started_at: Some(UnixMillis(NOW - 2 * HOUR)),
            finished_at: Some(UnixMillis(NOW - 2 * HOUR + 90_000)),
            resume_of: None,
            held_reason: None,
            permission_denials: 0,
            cost_usd: None,
        }
    }

    fn screen() -> ScheduledScreen {
        let mut screen = ScheduledScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen
    }

    #[test]
    fn a_resumed_run_says_so_and_a_held_limit_says_why() {
        assert_eq!(
            trigger_label(ScheduleRunTrigger::Resume),
            "Resumed after usage limit"
        );
        let schedule = ScheduleId::new_v7();
        let mut limited = run(schedule, ScheduleRunStatus::UsageLimited, None);
        limited.usage_limit_window = Some("five_hour".to_owned());
        assert_eq!(
            run_reason(&limited).as_deref(),
            Some("Usage limit reached (five_hour)")
        );
        limited.held_reason = Some("not resumed: the reset time is unknown".to_owned());
        assert_eq!(
            run_reason(&limited).as_deref(),
            Some("Usage limit reached (five_hour); not resumed: the reset time is unknown")
        );
    }

    #[test]
    fn relative_times_read_as_a_few_words() {
        assert_eq!(relative_time(NOW, NOW + 3 * HOUR), "in 3 h");
        assert_eq!(relative_time(NOW, NOW - 120_000), "2 min ago");
        assert_eq!(relative_time(NOW, NOW + 10_000), "in under a minute");
        assert_eq!(relative_time(NOW, NOW - 10_000), "just now");
        assert_eq!(relative_time(NOW, NOW + 50 * HOUR), "in 2 d");
        assert_eq!(relative_time(NOW, NOW - 26 * HOUR), "1 d ago");
    }

    #[test]
    fn relative_times_round_to_the_nearest_unit_and_promote_at_the_edges() {
        const MIN: i64 = 60_000;
        let at = |delta: i64| relative_time(NOW, NOW + delta);
        assert_eq!(at(59_999), "in under a minute");
        assert_eq!(at(MIN), "in 1 min");
        assert_eq!(at(89 * 1000), "in 1 min");
        assert_eq!(at(90 * 1000), "in 2 min");
        assert_eq!(at(59 * MIN + 29_000), "in 59 min");
        assert_eq!(at(59 * MIN + 30_000), "in 1 h", "never 60 min");
        assert_eq!(at(90 * MIN - 1000), "in 1 h");
        assert_eq!(at(90 * MIN), "in 2 h");
        assert_eq!(at(23 * HOUR + 29 * MIN), "in 23 h");
        assert_eq!(at(23 * HOUR + 30 * MIN), "in 1 d", "never 24 h");
        assert_eq!(at(35 * HOUR), "in 1 d");
        assert_eq!(at(36 * HOUR), "in 2 d");
        assert_eq!(at(6 * 24 * HOUR + 23 * HOUR), "in 7 d");
        assert_eq!(at(6 * 24 * HOUR + 11 * HOUR), "in 6 d");
        assert_eq!(relative_time(NOW, NOW - (6 * 24 + 23) * HOUR), "7 d ago");
    }

    #[test]
    fn opening_loads_and_follows_the_list_and_the_rows_say_when_and_how() {
        let mut screen = screen();
        let effects = screen.update(Event::Opened);
        assert_eq!(
            effects,
            [
                Effect::SubscribeScheduleList {
                    generation: 1,
                    delay: Duration::ZERO
                },
                Effect::LoadSchedules { generation: 1 }
            ]
        );
        assert_eq!(
            screen.view().empty_message.as_deref(),
            None,
            "loading is not empty"
        );

        let mut daily = item("Daily digest", NOW - 2 * HOUR, true);
        daily.last_run = Some(run(daily.schedule.id, ScheduleRunStatus::Completed, None));
        let mut paused = item("Weekly sweep", NOW - 3 * HOUR, false);
        paused.last_run = Some(run(
            paused.schedule.id,
            ScheduleRunStatus::Skipped,
            Some("the previous run was still running"),
        ));
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![paused.clone(), daily.clone()],
        });
        let view = screen.view();
        assert_eq!(view.enabled_count, 1);
        let [first, second] = view.rows.as_slice() else {
            panic!("two rows");
        };
        assert_eq!(first.name, "Daily digest", "newest first");
        assert_eq!(first.schedule_label, "Weekdays at 09:00");
        assert_eq!(first.next_run_label, "Next run in 3 h");
        let last = first.last_run.as_ref().expect("last run");
        assert_eq!(
            (
                last.status_label.as_str(),
                last.tone,
                last.when_label.as_str()
            ),
            ("Completed", Tone::Success, "2 h ago")
        );
        assert_eq!(second.next_run_label, "Disabled");
        let skipped = second.last_run.as_ref().expect("last run");
        assert_eq!(skipped.status_label, "Skipped");
        assert_eq!(
            skipped.reason.as_deref(),
            Some("the previous run was still running")
        );
    }

    #[test]
    fn a_live_change_replaces_the_row_and_a_deleted_one_leaves() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one.clone()],
        });
        let mut renamed = one.clone();
        renamed.schedule.draft.name = "Renamed".to_owned();
        screen.update(Event::Changed {
            generation: 1,
            change: ScheduleListChanged {
                event_id: 9,
                item: renamed,
            },
        });
        assert_eq!(screen.view().rows[0].name, "Renamed");
        // A change from an older stream is ignored.
        let mut stale = one.clone();
        stale.schedule.draft.name = "Old".to_owned();
        screen.update(Event::Changed {
            generation: 0,
            change: ScheduleListChanged {
                event_id: 10,
                item: stale,
            },
        });
        assert_eq!(screen.view().rows[0].name, "Renamed");
        let mut gone = one;
        gone.schedule.deleted_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: 1,
            change: ScheduleListChanged {
                event_id: 11,
                item: gone,
            },
        });
        assert!(screen.view().rows.is_empty());
    }

    #[test]
    fn the_toggle_writes_once_and_is_blocked_offline() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, true);
        let id = one.schedule.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one.clone()],
        });
        let tap = Event::ToggleTapped {
            schedule_id: id,
            enabled: false,
        };
        assert_eq!(
            screen.update(tap.clone()),
            [Effect::WriteSchedule {
                schedule_id: id,
                write: ScheduleWrite::SetEnabled(false)
            }]
        );
        assert!(screen.view().rows[0].toggling);
        assert!(!screen.view().rows[0].can_toggle);
        assert_eq!(screen.update(tap), [], "one write at a time");
        let mut off = one;
        off.schedule.enabled = false;
        off.schedule.next_fire_at = None;
        screen.update(Event::Written { item: off });
        let row = &screen.view().rows[0];
        assert!(!row.enabled && !row.toggling);
        assert_eq!(row.next_run_label, "Disabled");

        screen.set_online(false);
        let view = screen.view();
        assert!(view.stale && !view.can_create);
        assert_eq!(
            view.rows[0].toggle_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn a_failed_toggle_is_an_error_toast_with_the_daemons_message_and_a_retry() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, false);
        let id = one.schedule.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one],
        });
        screen.update(Event::ToggleTapped {
            schedule_id: id,
            enabled: true,
        });
        let effects = screen.update(Event::WriteFailed {
            schedule_id: id,
            failure: ClientFailure::new(FailureKind::Other, "checkout is gone"),
        });
        let view = screen.view();
        assert_eq!(view.banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not update the schedule", "checkout is gone").with_retry(
                    "Retry",
                    Intent::SetScheduleEnabled {
                        schedule_id: id.to_string(),
                        enabled: true,
                    },
                    RetryTarget::ScheduledList
                )
            )]
        );
        assert!(view.rows[0].can_toggle);
    }

    #[test]
    fn an_ended_stream_resubscribes_after_a_pause() {
        let mut screen = screen();
        screen.update(Event::Opened);
        assert_eq!(
            screen.update(Event::StreamEnded { generation: 1 }),
            [
                Effect::SubscribeScheduleList {
                    generation: 2,
                    delay: RESUBSCRIBE_DELAY
                },
                Effect::LoadSchedules { generation: 2 }
            ]
        );
    }

    #[test]
    fn a_pending_agent_schedule_is_marked_and_cannot_be_toggled() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.schedule.created_via = ScheduleCreatedVia::Mcp;
        waiting.schedule.approval_state = ApprovalState::Pending;
        let id = waiting.schedule.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![waiting, item("Mine", NOW - 2 * HOUR, true)],
        });
        let view = screen.view();
        let row = view
            .rows
            .iter()
            .find(|r| r.name == "Agent's")
            .unwrap_or_else(|| panic!("row"));
        assert!(row.approval_pending);
        assert_eq!(row.next_run_label, "Waiting for your approval");
        assert!(!row.can_toggle);
        assert!(row.toggle_disabled_reason.is_some());
        assert!(
            view.rows
                .iter()
                .any(|r| r.name == "Mine" && !r.approval_pending)
        );
        assert_eq!(
            screen.update(Event::ToggleTapped {
                schedule_id: id,
                enabled: true
            }),
            [],
            "the daemon would refuse it; the list does not ask"
        );
    }

    #[test]
    fn an_imported_schedule_shows_its_cron() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let mut imported = item("Nightly (v1)", NOW - HOUR, false);
        imported.schedule.imported_cron = Some("0 3 1 * *".to_owned());
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![imported],
        });
        assert_eq!(
            screen.view().rows[0].imported_cron.as_deref(),
            Some("0 3 1 * *")
        );
    }

    fn watching() -> ScheduledScreen {
        let mut screen = screen();
        screen.set_notify(Some(NotifyPrefs::default()));
        assert!(screen.is_watching());
        screen
    }

    fn changed(screen: &mut ScheduledScreen, item: ScheduleListItem) -> Vec<Effect> {
        let generation = screen.sub_generation;
        screen.update(Event::Changed {
            generation,
            change: ScheduleListChanged { event_id: 1, item },
        })
    }

    fn with_run(
        mut row: ScheduleListItem,
        status: ScheduleRunStatus,
        chat: Option<ot_client::domain::ChatId>,
    ) -> ScheduleListItem {
        let mut run = run(row.schedule.id, status, Some("exit code 2"));
        run.chat_id = chat;
        row.last_run = Some(run);
        row
    }

    #[test]
    fn a_run_settling_after_the_load_notifies_once_and_points_at_its_chat() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let row = item("Nightly", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![row.clone()],
        });
        let chat = ot_client::domain::ChatId::new_v7();
        let running = with_run(row.clone(), ScheduleRunStatus::Running, Some(chat));
        assert_eq!(changed(&mut screen, running.clone()), []);
        let mut failed = running;
        if let Some(run) = failed.last_run.as_mut() {
            run.status = ScheduleRunStatus::Failed;
        }
        let run_id = failed.last_run.as_ref().map(|r| r.id).expect("run");
        let effects = changed(&mut screen, failed.clone());
        assert_eq!(
            effects[0],
            Effect::Notify {
                run_id,
                title: "Nightly failed".to_owned(),
                body: "exit code 2".to_owned(),
                chat_id: Some(chat),
            }
        );
        // The same news is a sticky error toast that opens the chat.
        let expected = Toast::error("Nightly failed", "exit code 2")
            .with_key(format!("schedule-run-{run_id}"))
            .with_link("Open chat", ToastLink::Chat(chat));
        assert_eq!(effects[1..], [Effect::Toast(expected)]);
        assert_eq!(
            changed(&mut screen, failed),
            [],
            "an unrelated change that carries the same last run is not news"
        );
    }

    #[test]
    fn runs_settled_before_the_load_do_not_notify() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let old = with_run(
            item("Nightly", NOW - HOUR, true),
            ScheduleRunStatus::Failed,
            None,
        );
        // A change that beats the load is not known to be new either.
        assert_eq!(changed(&mut screen, old.clone()), []);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![old.clone()],
        });
        assert_eq!(changed(&mut screen, old.clone()), []);
        // After a reconnect the new load is the baseline again: nothing floods.
        screen.set_online(false);
        screen.set_online(true);
        screen.update(Event::Refresh);
        let missed = with_run(old, ScheduleRunStatus::Failed, None);
        screen.update(Event::Loaded {
            generation: 2,
            items: vec![missed.clone()],
        });
        assert_eq!(changed(&mut screen, missed), []);
    }

    #[test]
    fn a_success_notifies_only_by_opt_in_and_a_limit_only_once_held() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let quiet = item("Quiet", NOW - HOUR, true);
        let mut loud = item("Loud", NOW - 2 * HOUR, true);
        loud.schedule.draft.notify_on_success = true;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![quiet.clone(), loud.clone()],
        });
        assert_eq!(
            changed(
                &mut screen,
                with_run(quiet.clone(), ScheduleRunStatus::Completed, None)
            ),
            []
        );
        let effects = changed(
            &mut screen,
            with_run(loud, ScheduleRunStatus::Completed, None),
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::Notify { title, .. }, Effect::Toast(_)] if title == "Loud finished"
        ));

        let mut limited = with_run(
            item("Limited", NOW - 3 * HOUR, true),
            ScheduleRunStatus::UsageLimited,
            None,
        );
        assert_eq!(
            changed(&mut screen, limited.clone()),
            [],
            "the daemon may still resume it"
        );
        if let Some(run) = limited.last_run.as_mut() {
            run.held_reason = Some("not resumed: the reset is a day away".to_owned());
        }
        assert!(matches!(
            changed(&mut screen, limited).as_slice(),
            [Effect::Notify { title, body, .. }, Effect::Toast(_)]
                if title == "Limited hit a usage limit" && body.contains("a day away")
        ));
    }

    #[test]
    fn nothing_notifies_while_off_but_runs_are_still_counted_as_seen() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let row = item("Nightly", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![row.clone()],
        });
        screen.set_notify(Some(NotifyPrefs {
            enabled: false,
            ..NotifyPrefs::default()
        }));
        assert!(!screen.is_watching());
        let failed = with_run(row, ScheduleRunStatus::Failed, None);
        assert_eq!(changed(&mut screen, failed.clone()), []);
        screen.set_notify(Some(NotifyPrefs::default()));
        assert_eq!(
            changed(&mut screen, failed),
            [],
            "turning it on later does not announce the past"
        );
        screen.set_notify(None);
        assert!(!screen.is_watching());
    }

    #[test]
    fn watching_follows_the_list_without_it_being_on_screen() {
        let mut screen = watching();
        assert_eq!(
            screen.watch(),
            [
                Effect::SubscribeScheduleList {
                    generation: 1,
                    delay: Duration::ZERO
                },
                Effect::LoadSchedules { generation: 1 }
            ]
        );
        screen.update(Event::Loaded {
            generation: 1,
            items: Vec::new(),
        });
        screen.update(Event::Subscribed { generation: 1 });
        assert_eq!(screen.watch(), [], "already live");
    }

    #[test]
    fn a_completed_run_the_cli_blocked_is_a_warning_in_the_history_and_the_list() {
        let id = ScheduleId::new_v7();
        let mut blocked = run(id, ScheduleRunStatus::Completed, None);
        // Nothing blocked: a plain success.
        assert_eq!(run_warning(&blocked), None);
        assert_eq!(run_tone(&blocked), Tone::Success);
        assert_eq!(run_reason(&blocked), None);

        blocked.permission_denials = 2;
        let warning = run_warning(&blocked).expect("warns");
        assert!(warning.contains("2 tool calls were blocked"), "{warning}");
        assert_eq!(run_tone(&blocked), Tone::Warning);
        assert_eq!(run_reason(&blocked), Some(warning.clone()));
        let last = last_run_view(&blocked, NOW);
        assert_eq!(last.status_label, "Completed");
        assert_eq!(last.tone, Tone::Warning);
        assert_eq!(last.reason, Some(warning));

        blocked.permission_denials = 1;
        assert!(run_warning(&blocked).is_some_and(|w| w.contains("1 tool call was blocked")));
        // A failure already says so; the count adds nothing.
        let mut failed = run(id, ScheduleRunStatus::Failed, Some("boom"));
        failed.permission_denials = 3;
        assert_eq!(run_warning(&failed), None);
        assert_eq!(run_tone(&failed), Tone::Danger);
    }
}
