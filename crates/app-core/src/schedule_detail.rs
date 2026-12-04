//! A schedule's detail (plan 9be2c046): its settings, Run now, Edit, Duplicate (created disabled),
//! Delete (with a confirmation) and its run history, where each run opens its chat and a skipped
//! run says why. Editing is [`crate::schedule_editor`].
//!
//! The schedule and its first page of runs load here; later pages load on demand. A change to the
//! schedule or to one of its runs (the app's entity stream) reloads both. Cost is not part of a run
//! row on the wire: it is read from the run's chat turn for the newest settled runs, and a row
//! without one simply shows none.

use std::collections::{HashMap, HashSet};

use ot_client::domain::{
    ApprovalState, ChatId, ChatTurnId, Destination, MisfirePolicy, ScheduleCreatedVia, ScheduleId,
    ScheduleRun, ScheduleRunId, ScheduleRunStatus, Workspace,
};
use ot_client::{Cursor, Page, ScheduleListItem};

use crate::app::Intent;
use crate::catalog::Catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::composer::access_text;
use crate::drawer::elapsed;
use crate::effect::Effect;
use crate::scheduled::{
    APPROVE_FIRST, AWAITING_APPROVAL, ScheduleSetup, ScheduleWrite, last_run_view, next_run_label,
    relative_time, run_reason, run_status_label, run_tone, trigger_label,
};
use crate::toasts::{RetryTarget, Toast};

/// How many of the newest settled runs have their cost read from their chat.
const COST_LOOKUPS: usize = 20;

/// What can happen to a schedule's detail.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    /// The schedule loaded (`None`: there is none).
    Loaded {
        item: Option<ScheduleListItem>,
    },
    LoadFailed {
        failure: ClientFailure,
    },
    /// A page of runs arrived. `generation` and `more` echo [`Effect::LoadScheduleRuns`].
    RunsLoaded {
        generation: u64,
        more: bool,
        page: Page<ScheduleRun>,
    },
    RunsFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// Costs read from the runs' chats.
    CostsLoaded {
        costs: Vec<(ScheduleRunId, f64)>,
    },
    LoadMoreTapped,
    RunNowTapped,
    EnabledTapped {
        enabled: bool,
    },
    /// The user accepts a schedule an agent made.
    ApproveTapped,
    DuplicateTapped,
    /// Delete asks first: the view shows the confirmation.
    DeleteTapped,
    DeleteConfirmed,
    DeleteCancelled,
    /// A write from this screen went through (`item`: the schedule as it is now, when the write
    /// returns it).
    Written {
        item: Option<ScheduleListItem>,
    },
    WriteFailed {
        failure: ClientFailure,
    },
}

/// One run of the history, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduleRunRowView {
    pub id: String,
    /// "Completed", "Failed", "Skipped" …
    pub status_label: String,
    pub tone: Tone,
    /// The run is queued or running.
    pub open: bool,
    /// "Scheduled", "Catch-up", "Run now" or "Resumed after usage limit".
    pub trigger_label: String,
    /// "2 h ago": when it started (or, for a run that never did, when it was created).
    pub when_label: String,
    pub when_ms: i64,
    /// "1m 30s"; while running, how long it has run.
    pub duration_label: Option<String>,
    /// "$0.12", once read from the run's chat.
    pub cost_label: Option<String>,
    /// A skipped run's reason, a failure's cause, a usage limit's window.
    pub reason: Option<String>,
    /// Where it worked, for a run that got that far.
    pub checkout_path: Option<String>,
    /// The chat the run wrote; open it with `Intent::OpenChat`.
    pub chat_id: Option<String>,
    pub can_open_chat: bool,
}

/// A schedule's detail, ready to draw. Edit it with `Intent::OpenScheduleEditor`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduleDetailView {
    pub schedule_id: String,
    pub name: String,
    pub enabled: bool,
    /// The timing in words, with its zone: "Weekdays at 09:00 (Europe/London)".
    pub description: String,
    pub timezone: String,
    /// "Next run in 3 h", "Disabled", "No more runs".
    pub next_run_label: String,
    pub next_run_ms: Option<i64>,
    /// "Completed 2 h ago".
    pub last_run_label: Option<String>,
    pub prompt: String,
    /// "A new thread each run", "Continues one thread".
    pub destination_label: String,
    /// The schedule's own chat, once its first run made it (a "continues one chat" schedule).
    pub chat_id: Option<String>,
    pub repository_name: String,
    /// "New worktree each run", or "Checkout: apex".
    pub workspace_label: String,
    /// The checkout's path, or "from origin/main (latest)" for a new worktree.
    pub workspace_detail: Option<String>,
    pub driver_name: String,
    pub model_label: String,
    pub effort_label: String,
    pub access_label: String,
    pub misfire_label: String,
    pub timeout_label: String,
    /// The shell commands a run may use without asking, one per entry; empty when none are set.
    pub allowed_commands: Vec<String>,
    /// "Runs on this Mac".
    pub runs_on: String,
    /// The v1 cron this schedule was imported from when it could not be translated (D14): it
    /// imported disabled, with a placeholder timing.
    pub imported_cron: Option<String>,
    pub imported_note: Option<String>,
    /// An agent made this schedule (`createdVia: mcp`): "Created by an agent".
    pub created_by_label: Option<String>,
    /// It waits for the user's approval: it is off, cannot run, and shows `approval_note` with
    /// an Approve button (`Intent::ApproveSchedule`).
    pub approval_pending: bool,
    pub approval_note: Option<String>,
    pub can_approve: bool,
    pub approve_disabled_reason: Option<String>,
    pub runs: Vec<ScheduleRunRowView>,
    pub runs_loading: bool,
    pub has_more_runs: bool,
    pub can_load_more_runs: bool,
    pub runs_empty_message: Option<String>,
    pub can_run_now: bool,
    pub run_now_disabled_reason: Option<String>,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    /// The enabled switch (`Intent::SetScheduleEnabled`).
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    pub can_duplicate: bool,
    pub duplicate_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    /// Delete was tapped: show `delete_confirm_message` with Delete and Cancel
    /// (`Intent::ConfirmDeleteSchedule`, `Intent::CancelDeleteSchedule`).
    pub confirming_delete: bool,
    pub delete_confirm_message: String,
    pub working: bool,
    pub loading: bool,
    pub not_found: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// What the detail reads beside its own state.
pub(crate) struct Context<'a> {
    pub catalog: &'a Catalog,
    pub setup: Option<&'a ScheduleSetup>,
    pub clock: &'a Clock,
}

#[derive(Debug)]
pub struct ScheduleDetailScreen {
    schedule_id: ScheduleId,
    item: Option<ScheduleListItem>,
    runs: Vec<ScheduleRun>,
    next: Option<Cursor>,
    generation: u64,
    loading: bool,
    runs_loading: bool,
    loaded_once: bool,
    not_found: bool,
    working: Option<ScheduleWrite>,
    confirming_delete: bool,
    online: bool,
    error: Option<String>,
    costs: HashMap<ScheduleRunId, f64>,
    costs_asked: HashSet<ScheduleRunId>,
}

impl ScheduleDetailScreen {
    /// A detail for `schedule_id`, showing `known` (the list's row) until it loads.
    #[must_use]
    pub fn new(schedule_id: ScheduleId, known: Option<ScheduleListItem>) -> Self {
        Self {
            schedule_id,
            item: known,
            runs: Vec::new(),
            next: None,
            generation: 0,
            loading: false,
            runs_loading: false,
            loaded_once: false,
            not_found: false,
            working: None,
            confirming_delete: false,
            online: false,
            error: None,
            costs: HashMap::new(),
            costs_asked: HashSet::new(),
        }
    }

    #[must_use]
    pub const fn schedule_id(&self) -> ScheduleId {
        self.schedule_id
    }

    pub(crate) fn item(&self) -> Option<&ScheduleListItem> {
        self.item.as_ref()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.runs_loading = false;
            self.working = None;
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        self.runs_loading = true;
        vec![
            Effect::LoadSchedule {
                schedule_id: self.schedule_id,
            },
            Effect::LoadScheduleRuns {
                schedule_id: self.schedule_id,
                after: None,
                generation: self.generation,
            },
        ]
    }

    fn write_block(&self) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.item.is_none() {
            Some("The schedule has not loaded".to_owned())
        } else if self.not_found {
            Some("That schedule no longer exists".to_owned())
        } else if self.working.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    fn is_pending(&self) -> bool {
        self.item
            .as_ref()
            .is_some_and(|item| item.schedule.approval_state == ApprovalState::Pending)
    }

    fn write(&mut self, write: ScheduleWrite) -> Vec<Effect> {
        if self.write_block().is_some() {
            return Vec::new();
        }
        self.working = Some(write);
        vec![Effect::WriteSchedule {
            schedule_id: self.schedule_id,
            write,
        }]
    }

    /// The newest settled runs that have a chat turn and no cost yet.
    fn cost_lookups(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let wanted: Vec<(ScheduleRunId, ChatId, ChatTurnId)> = self
            .runs
            .iter()
            .filter(|run| {
                !run.status.is_open()
                    && run.status != ScheduleRunStatus::Skipped
                    && !self.costs.contains_key(&run.id)
                    && !self.costs_asked.contains(&run.id)
            })
            .filter_map(|run| Some((run.id, run.chat_id?, run.turn_id?)))
            .take(COST_LOOKUPS)
            .collect();
        if wanted.is_empty() {
            return Vec::new();
        }
        self.costs_asked.extend(wanted.iter().map(|(id, ..)| *id));
        vec![Effect::LoadRunCosts { runs: wanted }]
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::Loaded { item } => {
                self.loading = false;
                self.loaded_once = true;
                self.error = None;
                self.not_found = item
                    .as_ref()
                    .is_none_or(|i| i.schedule.deleted_at.is_some());
                if let Some(item) = item.filter(|i| i.schedule.deleted_at.is_none()) {
                    self.item = Some(item);
                }
                Vec::new()
            }
            Event::LoadFailed { failure } => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::RunsLoaded {
                generation,
                more,
                page,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.runs_loading = false;
                self.loaded_once = true;
                self.next = page.next;
                if more {
                    for run in page.items {
                        if self.runs.iter().all(|r| r.id != run.id) {
                            self.runs.push(run);
                        }
                    }
                } else {
                    self.runs = page.items;
                }
                self.cost_lookups()
            }
            Event::RunsFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.runs_loading = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::CostsLoaded { costs } => {
                self.costs.extend(costs);
                Vec::new()
            }
            Event::LoadMoreTapped => match &self.next {
                Some(after) if self.online && !self.runs_loading => {
                    self.runs_loading = true;
                    vec![Effect::LoadScheduleRuns {
                        schedule_id: self.schedule_id,
                        after: Some(after.clone()),
                        generation: self.generation,
                    }]
                }
                _ => Vec::new(),
            },
            // A schedule an agent made does neither until it is approved.
            Event::RunNowTapped | Event::EnabledTapped { enabled: true } if self.is_pending() => {
                Vec::new()
            }
            Event::RunNowTapped => self.write(ScheduleWrite::RunNow),
            Event::EnabledTapped { enabled } => self.write(ScheduleWrite::SetEnabled(enabled)),
            Event::ApproveTapped => {
                if self.is_pending() {
                    self.write(ScheduleWrite::Approve)
                } else {
                    Vec::new()
                }
            }
            Event::DuplicateTapped => self.write(ScheduleWrite::Duplicate),
            Event::DeleteTapped => {
                if self.write_block().is_none() {
                    self.confirming_delete = true;
                }
                Vec::new()
            }
            Event::DeleteCancelled => {
                self.confirming_delete = false;
                Vec::new()
            }
            Event::DeleteConfirmed => {
                if !self.confirming_delete {
                    return Vec::new();
                }
                self.confirming_delete = false;
                self.write(ScheduleWrite::Delete)
            }
            Event::Written { item } => {
                let wrote = self.working.take();
                if let Some(item) = item {
                    self.item = Some(item);
                }
                // A run now adds a run to the history.
                if wrote == Some(ScheduleWrite::RunNow) {
                    return self.load();
                }
                Vec::new()
            }
            Event::WriteFailed { failure } => {
                let wrote = self.working.take();
                // A schedule that is gone is the screen's not-found state, not a toast.
                if failure.kind == FailureKind::NotFound {
                    self.not_found = true;
                    return Vec::new();
                }
                let Some(write) = wrote else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    ScheduleWrite::SetEnabled(enabled) => (
                        "Could not update the schedule",
                        Some(Intent::SetScheduleEnabled {
                            schedule_id: self.schedule_id.to_string(),
                            enabled,
                        }),
                    ),
                    ScheduleWrite::Approve => (
                        "Could not approve the schedule",
                        Some(Intent::ApproveSchedule),
                    ),
                    ScheduleWrite::Duplicate => (
                        "Could not duplicate the schedule",
                        Some(Intent::DuplicateSchedule),
                    ),
                    ScheduleWrite::Delete => ("Could not delete the schedule", None),
                    ScheduleWrite::RunNow => {
                        ("Could not start the run", Some(Intent::RunScheduleNow))
                    }
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Schedule(self.schedule_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
        }
    }

    pub(crate) fn view(&self, cx: &Context<'_>) -> ScheduleDetailView {
        let now = cx.clock.now_ms();
        let block = self.write_block();
        let item = self.item.as_ref();
        let schedule = item.map(|i| &i.schedule);
        let draft = schedule.map(|s| &s.draft);
        let caps = draft.and_then(|d| {
            cx.setup
                .and_then(|setup| setup.capabilities.iter().find(|c| c.id == d.driver))
        });
        let (repository_name, workspace_label, workspace_detail) = draft.map_or_else(
            || (String::new(), String::new(), None),
            |d| workspace_text(cx, &d.workspace),
        );
        let runs: Vec<ScheduleRunRowView> =
            self.runs.iter().map(|run| self.run_row(run, now)).collect();
        let imported_cron = schedule.and_then(|s| s.imported_cron.clone());
        let pending = self.is_pending();
        let by_agent = schedule.is_some_and(|s| s.created_via == ScheduleCreatedVia::Mcp);
        let name = draft.map_or_else(
            || {
                if self.not_found {
                    "Schedule".to_owned()
                } else {
                    "Loading…".to_owned()
                }
            },
            |d| d.name.clone(),
        );
        ScheduleDetailView {
            schedule_id: self.schedule_id.to_string(),
            confirming_delete: self.confirming_delete,
            delete_confirm_message: format!(
                "Delete “{name}”? It stops firing. Its runs and threads stay."
            ),
            name,
            enabled: schedule.is_some_and(|s| s.enabled),
            description: item.map(|i| i.description.clone()).unwrap_or_default(),
            timezone: draft.map(|d| d.timezone.clone()).unwrap_or_default(),
            next_run_label: schedule.map_or_else(String::new, |s| {
                if pending {
                    AWAITING_APPROVAL.to_owned()
                } else {
                    next_run_label(s.enabled, s.next_fire_at.map(|t| t.0), now)
                }
            }),
            created_by_label: by_agent.then(|| "Created by an agent".to_owned()),
            approval_pending: pending,
            approval_note: pending.then(|| {
                "An agent made this schedule. It stays off and cannot run, not even with Run now, \
                 until you approve it. Read the prompt and the access first."
                    .to_owned()
            }),
            can_approve: pending && block.is_none(),
            approve_disabled_reason: if pending { block.clone() } else { None },
            next_run_ms: schedule
                .filter(|s| s.enabled)
                .and_then(|s| s.next_fire_at)
                .map(|t| t.0),
            last_run_label: item.and_then(|i| i.last_run.as_ref()).map(|run| {
                let last = last_run_view(run, now);
                format!("{} {}", last.status_label, last.when_label)
            }),
            prompt: draft.map(|d| d.prompt.clone()).unwrap_or_default(),
            destination_label: draft.map_or_else(String::new, |d| {
                match d.destination {
                    Destination::NewChat => "A new thread each run",
                    Destination::Chat => "Continues one thread",
                }
                .to_owned()
            }),
            chat_id: schedule.and_then(|s| s.chat_id).map(|id| id.to_string()),
            repository_name,
            workspace_label,
            workspace_detail,
            driver_name: draft.map_or_else(String::new, |d| {
                caps.map_or_else(|| d.driver.clone(), |c| c.name.clone())
            }),
            model_label: draft.map_or_else(String::new, |d| match &d.model {
                Some(model) => caps
                    .and_then(|c| c.models.iter().find(|m| &m.id == model))
                    .map_or_else(|| model.clone(), |m| m.name.clone()),
                None => "Default".to_owned(),
            }),
            effort_label: draft
                .and_then(|d| d.effort.clone())
                .unwrap_or_else(|| "Default".to_owned()),
            access_label: draft.map_or_else(String::new, |d| access_text(d.access).0.to_owned()),
            misfire_label: draft.map_or_else(String::new, |d| misfire_label(d.misfire).to_owned()),
            timeout_label: draft.map_or_else(String::new, |d| timeout_label(d.timeout_minutes)),
            allowed_commands: draft.map_or_else(Vec::new, |d| d.allowed_commands.clone()),
            runs_on: "Runs on this Mac".to_owned(),
            imported_note: imported_cron.as_ref().map(|_| {
                "Imported from v1 with a timing that could not be translated. Set a new timing, \
                 then enable it."
                    .to_owned()
            }),
            imported_cron,
            has_more_runs: self.next.is_some(),
            can_load_more_runs: self.next.is_some() && self.online && !self.runs_loading,
            runs_empty_message: (runs.is_empty() && !self.runs_loading).then(|| {
                if self.loaded_once {
                    "No runs yet.".to_owned()
                } else {
                    "Loading runs…".to_owned()
                }
            }),
            runs,
            runs_loading: self.runs_loading,
            can_run_now: block.is_none() && !pending,
            run_now_disabled_reason: block
                .clone()
                .or_else(|| pending.then(|| APPROVE_FIRST.to_owned())),
            can_edit: block.is_none(),
            edit_disabled_reason: block.clone(),
            can_toggle: block.is_none() && !pending,
            toggle_disabled_reason: block
                .clone()
                .or_else(|| pending.then(|| APPROVE_FIRST.to_owned())),
            can_duplicate: block.is_none(),
            duplicate_disabled_reason: block.clone(),
            can_delete: block.is_none(),
            delete_disabled_reason: block,
            working: self.working.is_some(),
            loading: self.loading,
            not_found: self.not_found,
            stale: !self.online,
            banner_tone: if self.error.is_some() || self.not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if self.not_found {
                Some("That schedule no longer exists".to_owned())
            } else {
                self.error.clone()
            },
        }
    }

    fn run_row(&self, run: &ScheduleRun, now: i64) -> ScheduleRunRowView {
        let when = run.started_at.unwrap_or(run.created_at).0;
        let duration_label = match (run.started_at, run.finished_at) {
            (Some(start), Some(end)) => Some(elapsed(end.0 - start.0)),
            (Some(start), None) if run.status.is_open() => Some(elapsed(now - start.0)),
            _ => None,
        };
        ScheduleRunRowView {
            id: run.id.to_string(),
            status_label: run_status_label(run.status).to_owned(),
            tone: run_tone(run),
            open: run.status.is_open(),
            trigger_label: trigger_label(run.trigger).to_owned(),
            when_label: relative_time(now, when),
            when_ms: when,
            duration_label,
            cost_label: self.costs.get(&run.id).map(|usd| cost_label(*usd)),
            reason: run_reason(run),
            checkout_path: run.checkout_path.clone(),
            chat_id: run.chat_id.map(|id| id.to_string()),
            can_open_chat: run.chat_id.is_some(),
        }
    }
}

fn cost_label(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        "<$0.01".to_owned()
    } else {
        format!("${usd:.2}")
    }
}

/// The misfire policy in words, with the rule it follows (D8).
pub(crate) const fn misfire_label(policy: MisfirePolicy) -> &'static str {
    match policy {
        MisfirePolicy::RunOnce => "Run once if missed (up to an hour late)",
        MisfirePolicy::Skip => "Skip missed runs",
    }
}

pub(crate) fn timeout_label(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The repository's name, the workspace in words, and its detail line.
fn workspace_text(cx: &Context<'_>, workspace: &Workspace) -> (String, String, Option<String>) {
    let repository = cx.catalog.repository(workspace.repository_id());
    let name = repository.map_or_else(|| "Unknown repository".to_owned(), |r| r.name.clone());
    match workspace {
        Workspace::NewWorktree { base_branch, .. } => {
            let from = match base_branch {
                Some(branch) => format!("from {branch}"),
                None => format!(
                    "from origin/{} (latest)",
                    repository
                        .and_then(|r| r.default_branch.as_deref())
                        .unwrap_or("the default branch")
                ),
            };
            (name, "New worktree each run".to_owned(), Some(from))
        }
        Workspace::Checkout { checkout_id, .. } => {
            let checkout = cx
                .setup
                .and_then(|s| s.checkouts.iter().find(|c| c.id == *checkout_id));
            match checkout {
                Some(c) => (
                    name,
                    format!("Checkout: {}", c.display_name),
                    Some(c.path.clone()),
                ),
                None => (name, "Checkout".to_owned(), None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatId, ChatTurnId, ScheduleRunTrigger, UnixMillis};

    use super::*;
    use crate::scheduled::tests::{NOW, item, run};

    const HOUR: i64 = 3_600_000;

    fn screen(known: Option<ScheduleListItem>) -> ScheduleDetailScreen {
        let id = known
            .as_ref()
            .map_or_else(ScheduleId::new_v7, |i| i.schedule.id);
        let mut screen = ScheduleDetailScreen::new(id, known);
        screen.set_online(true);
        screen
    }

    fn view(screen: &ScheduleDetailScreen) -> ScheduleDetailView {
        let catalog = Catalog::default();
        screen.view(&Context {
            catalog: &catalog,
            setup: None,
            clock: &Clock::fixed(NOW),
        })
    }

    #[test]
    fn opening_loads_the_schedule_and_its_runs_and_each_run_opens_its_chat() {
        let one = item("Daily digest", NOW - HOUR, true);
        let id = one.schedule.id;
        let mut screen = screen(Some(one.clone()));
        assert_eq!(
            screen.update(Event::Opened),
            [
                Effect::LoadSchedule { schedule_id: id },
                Effect::LoadScheduleRuns {
                    schedule_id: id,
                    after: None,
                    generation: 1
                }
            ]
        );
        let (chat, turn) = (ChatId::new_v7(), ChatTurnId::new_v7());
        let mut done = run(id, ScheduleRunStatus::Completed, None);
        done.chat_id = Some(chat);
        done.turn_id = Some(turn);
        done.trigger = ScheduleRunTrigger::CatchUp;
        let mut skipped = run(
            id,
            ScheduleRunStatus::Skipped,
            Some("the previous run was still running"),
        );
        skipped.started_at = None;
        skipped.finished_at = None;
        let effects = screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![done.clone(), skipped],
                next: None,
            },
        });
        assert_eq!(
            effects,
            [Effect::LoadRunCosts {
                runs: vec![(done.id, chat, turn)]
            }],
            "only the settled run with a chat has a cost to read"
        );
        screen.update(Event::CostsLoaded {
            costs: vec![(done.id, 0.1234)],
        });
        let v = view(&screen);
        let [first, second] = v.runs.as_slice() else {
            panic!("two runs");
        };
        assert_eq!(first.status_label, "Completed");
        assert_eq!(first.trigger_label, "Catch-up");
        assert_eq!(first.when_label, "2 h ago");
        assert_eq!(first.duration_label.as_deref(), Some("1m 30s"));
        assert_eq!(first.cost_label.as_deref(), Some("$0.12"));
        assert!(first.can_open_chat);
        assert_eq!(first.chat_id, Some(chat.to_string()));
        assert_eq!(second.status_label, "Skipped");
        assert_eq!(
            second.reason.as_deref(),
            Some("the previous run was still running")
        );
        assert!(!second.can_open_chat);
        assert_eq!(second.duration_label, None);
        assert_eq!(v.description, one.description);
        assert_eq!(v.next_run_label, "Next run in 3 h");
        assert_eq!(v.runs_on, "Runs on this Mac");
        assert_eq!(v.destination_label, "A new thread each run");
    }

    #[test]
    fn a_schedule_an_agent_made_waits_for_approval() {
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.schedule.created_via = ScheduleCreatedVia::Mcp;
        waiting.schedule.approval_state = ApprovalState::Pending;
        let id = waiting.schedule.id;
        let mut screen = screen(Some(waiting));
        let v = view(&screen);
        assert!(v.approval_pending);
        assert_eq!(v.created_by_label.as_deref(), Some("Created by an agent"));
        assert_eq!(v.next_run_label, "Waiting for your approval");
        assert!(v.approval_note.is_some());
        assert!(v.can_approve);
        // It can be neither switched on nor run before it is approved.
        assert!(!v.can_toggle && !v.can_run_now);
        assert!(v.run_now_disabled_reason.is_some());
        assert_eq!(screen.update(Event::RunNowTapped), []);
        assert_eq!(
            screen.update(Event::ApproveTapped),
            [Effect::WriteSchedule {
                schedule_id: id,
                write: ScheduleWrite::Approve
            }]
        );
        assert!(!view(&screen).can_approve, "one approval in flight");

        // Approved: the marker and the button go, and it runs.
        let mut approved = item("Agent's", NOW - HOUR, true);
        approved.schedule.id = id;
        approved.schedule.created_via = ScheduleCreatedVia::Mcp;
        screen.update(Event::Written {
            item: Some(approved),
        });
        let v = view(&screen);
        assert!(!v.approval_pending && !v.can_approve && v.approval_note.is_none());
        assert!(v.can_toggle && v.can_run_now);
        assert_eq!(v.created_by_label.as_deref(), Some("Created by an agent"));
        assert_eq!(
            screen.update(Event::ApproveTapped),
            [],
            "nothing to approve"
        );
    }

    #[test]
    fn delete_asks_first_and_writes_only_once_confirmed() {
        let one = item("One", NOW - HOUR, true);
        let id = one.schedule.id;
        let mut screen = screen(Some(one));
        assert_eq!(
            screen.update(Event::DeleteConfirmed),
            [],
            "nothing to confirm"
        );
        screen.update(Event::DeleteTapped);
        let v = view(&screen);
        assert!(v.confirming_delete);
        assert_eq!(
            v.delete_confirm_message,
            "Delete “One”? It stops firing. Its runs and threads stay."
        );
        screen.update(Event::DeleteCancelled);
        assert!(!view(&screen).confirming_delete);
        screen.update(Event::DeleteTapped);
        assert_eq!(
            screen.update(Event::DeleteConfirmed),
            [Effect::WriteSchedule {
                schedule_id: id,
                write: ScheduleWrite::Delete
            }]
        );
        assert!(view(&screen).working);
        assert!(!view(&screen).can_delete);
    }

    #[test]
    fn run_now_and_duplicate_write_and_run_now_reloads_the_history() {
        let one = item("One", NOW - HOUR, true);
        let id = one.schedule.id;
        let mut screen = screen(Some(one));
        assert_eq!(
            screen.update(Event::DuplicateTapped),
            [Effect::WriteSchedule {
                schedule_id: id,
                write: ScheduleWrite::Duplicate
            }]
        );
        let failed = screen.update(Event::WriteFailed {
            failure: ClientFailure::new(FailureKind::Other, "no"),
        });
        assert_eq!(view(&screen).banner, None);
        assert_eq!(
            failed,
            [Effect::Toast(
                Toast::error("Could not duplicate the schedule", "no").with_retry(
                    "Retry",
                    Intent::DuplicateSchedule,
                    RetryTarget::Schedule(screen.schedule_id())
                )
            )]
        );
        assert_eq!(
            screen.update(Event::RunNowTapped),
            [Effect::WriteSchedule {
                schedule_id: id,
                write: ScheduleWrite::RunNow
            }]
        );
        let reload = screen.update(Event::Written { item: None });
        assert!(
            matches!(
                reload.as_slice(),
                [Effect::LoadSchedule { .. }, Effect::LoadScheduleRuns { .. }]
            ),
            "{reload:?}"
        );
    }

    #[test]
    fn writes_are_off_while_offline_and_a_deleted_schedule_says_so() {
        let one = item("One", NOW - HOUR, true);
        let mut screen = screen(Some(one));
        screen.set_online(false);
        let v = view(&screen);
        assert!(v.stale && !v.can_run_now && !v.can_edit && !v.can_duplicate && !v.can_delete);
        assert_eq!(v.run_now_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::RunNowTapped), []);
        screen.set_online(true);
        screen.update(Event::Loaded { item: None });
        let v = view(&screen);
        assert!(v.not_found && !v.can_edit);
        assert_eq!(v.banner.as_deref(), Some("That schedule no longer exists"));
    }

    #[test]
    fn an_imported_schedule_explains_its_cron() {
        let mut one = item("Nightly (v1)", NOW - HOUR, false);
        one.schedule.imported_cron = Some("0 3 1 * *".to_owned());
        let screen = screen(Some(one));
        let v = view(&screen);
        assert_eq!(v.imported_cron.as_deref(), Some("0 3 1 * *"));
        assert!(v.imported_note.is_some());
        assert_eq!(v.next_run_label, "Disabled");
    }

    #[test]
    fn paging_asks_for_the_page_after_the_cursor() {
        let one = item("One", NOW - HOUR, true);
        let id = one.schedule.id;
        let mut screen = screen(Some(one));
        screen.update(Event::Opened);
        let cursor = Cursor::new(UnixMillis(NOW), "r1");
        screen.update(Event::RunsLoaded {
            generation: 1,
            more: false,
            page: Page {
                items: vec![run(id, ScheduleRunStatus::Skipped, Some("x"))],
                next: Some(cursor.clone()),
            },
        });
        assert!(view(&screen).can_load_more_runs);
        assert_eq!(
            screen.update(Event::LoadMoreTapped),
            [Effect::LoadScheduleRuns {
                schedule_id: id,
                after: Some(cursor),
                generation: 1
            }]
        );
    }

    #[test]
    fn timeouts_read_in_hours_and_minutes() {
        assert_eq!(timeout_label(15), "15 min");
        assert_eq!(timeout_label(60), "1 h");
        assert_eq!(timeout_label(90), "1 h 30 min");
    }
}
