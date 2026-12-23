//! The sidebar's live plans and live threads: the few plans that are running (or out of contact), listed
//! under Plans. Blocked plans are not listed: they sit parked for days. They are loaded on their
//! own (the daemon's `IN_PROGRESS` plans) so
//! they do not depend on the Plans list's filter, and the list is kept fresh by the app: it is
//! read again after connecting and whenever a loop or a plan's runs change, with reads that overlap
//! folded into one follow-up. A task moving within a running plan is applied to its row, which
//! leaves nothing to ask the daemon at once: one read per [`LIVE_PLANS_PAUSE`] picks up the rest.
//!
//! The live threads ([`LiveThreads`]) follow the same pattern under Threads: the threads that need
//! the user, then the ones working, loaded as `chat.list` reads (one per state) with a generation
//! counter and folded follow-ups. They also follow the thread list's own feed (`chatChanged`):
//! each change is applied at once, and a thread entering or leaving the set reads again.

use std::time::Duration;

use ot_client::PlanPage;
use ot_client::domain::{
    ChatActivityKind, ChatAttention, ChatId, ChatListItem, PlanId, RunStatus, TaskId, WorkStatus,
};

use crate::chat_list::{ChatRowState, row_state, row_summary};
use crate::common::{Clock, Tone};
use crate::effect::Effect;
use crate::environment_set::Listed;
use crate::plan_state::{PlanGroup, PlanStateKind, plan_state};
use crate::plans::PlanSnapshot;

/// The most live plans the sidebar lists.
pub const LIVE_PLANS_SHOWN: usize = 5;

/// The statuses of a plan that can be live: `Stalled` is an in-progress plan whose run went stale.
pub(crate) const LIVE_STATUSES: [WorkStatus; 1] = [WorkStatus::InProgress];

/// How many live plans one read asks for: more than are shown, so the ones that need attention
/// are found among them.
pub(crate) const LIVE_PAGE: u32 = 20;

/// How long after a task moved the live plans are read again; the moves in between share that read.
pub(crate) const LIVE_PLANS_PAUSE: Duration = Duration::from_secs(10);

/// The most live threads the sidebar lists.
pub const LIVE_THREADS_SHOWN: usize = 5;

/// How many threads of each state one read asks for: more than are shown, so the "N need you"
/// count is right well past what is listed.
pub(crate) const LIVE_THREADS_PAGE: u32 = 50;

/// One live plan under Plans in the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct LivePlanView {
    pub id: String,
    pub title: String,
    /// The tone of the dot: active while running, a warning when out of contact.
    pub tone: Tone,
    /// A few characters: "3/7" while running, "Lost".
    pub note: String,
    /// The plan's full state line ("Stalled on task 3"), for a tooltip.
    pub detail: String,
    /// The short status line the link's second line leads with, drawn in the tone: "Lost",
    /// "Task 14 of 23".
    pub status: String,
    /// How many of the plan's tasks are resolved (done, skipped, canceled or promoted).
    pub done: u32,
    /// How many tasks the plan has.
    pub total: u32,
    /// `done / total`, from 0 to 1; 0 for a plan with no tasks.
    pub progress: f64,
    /// The plan needs a person (out of contact): the note is drawn in its tone.
    pub needs_you: bool,
    /// Open the plan's run (out of contact: the run is what to look at) rather than the plan.
    pub opens_run: bool,
    /// The plan is open on screen (its detail, one of its tasks or one of its runs): the row is
    /// drawn selected.
    pub selected: bool,
}

/// What can happen to the live plans.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Read them again (coalesced with a read in flight).
    Refresh,
    /// A read answered.
    Loaded { generation: u64, page: PlanPage },
    /// A read failed; the last list stays.
    LoadFailed { generation: u64 },
    /// A task moved: the rows show it now, and a read follows (at once when the move may have
    /// changed which plans are live, else after [`LIVE_PLANS_PAUSE`]).
    TaskStatus {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
    /// [`LIVE_PLANS_PAUSE`] passed since a task moved.
    RefreshDue,
}

#[derive(Debug, Default)]
pub struct LivePlans {
    rows: Vec<PlanSnapshot>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    /// A [`Event::RefreshDue`] is on its way.
    refresh_due: bool,
    online: bool,
    /// A read has answered: a plan missing from `rows` is not in progress.
    loaded: bool,
}

impl LivePlans {
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            // The answer of a read that died with the link never comes.
            self.loading = false;
            self.dirty = false;
        }
    }

    fn request(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.dirty = true;
            return Vec::new();
        }
        self.loading = true;
        self.generation += 1;
        vec![Effect::LoadLivePlans {
            generation: self.generation,
        }]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Refresh => self.request(),
            Event::Loaded { generation, page } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.rows = page.page.items;
                self.loaded = true;
                self.loading = false;
                if std::mem::take(&mut self.dirty) {
                    return self.request();
                }
                Vec::new()
            }
            Event::LoadFailed { generation } => {
                if generation == self.generation {
                    self.loading = false;
                    self.dirty = false;
                }
                Vec::new()
            }
            Event::TaskStatus {
                plan_id,
                task_id,
                status,
            } => {
                let mut effects = if self.move_task(plan_id, task_id, status) {
                    Vec::new()
                } else {
                    self.request()
                };
                if self.online && !self.refresh_due {
                    self.refresh_due = true;
                    effects.push(Effect::LivePlansDebounce {
                        delay: LIVE_PLANS_PAUSE,
                    });
                }
                effects
            }
            Event::RefreshDue => {
                self.refresh_due = false;
                self.request()
            }
        }
    }

    /// Put a task's new status in its plan's row. Whether that row now says all there is to say:
    /// the plan was running and has work left, so it is still running. Otherwise (a plan or task
    /// not held, a task blocked, the last one done, a run out of contact) its plan may have joined
    /// or left the list, which only the daemon knows.
    fn move_task(&mut self, plan_id: PlanId, task_id: TaskId, status: WorkStatus) -> bool {
        let Some(row) = self.rows.iter_mut().find(|r| r.plan.id == plan_id) else {
            return false;
        };
        let running = plan_state(row).kind == PlanStateKind::Running;
        let Some((_, current)) = row.tasks.iter_mut().find(|(id, _)| *id == task_id) else {
            return false;
        };
        *current = status;
        running
            && status != WorkStatus::Blocked
            && row.tasks.iter().any(|(_, status)| !status.is_resolved())
    }

    /// The in-progress plan `plan_id`'s row; `None` also before the first read answered.
    pub(crate) fn row(&self, plan_id: PlanId) -> Option<&PlanSnapshot> {
        self.rows.iter().find(|r| r.plan.id == plan_id)
    }

    /// A read has answered, so a plan [`Self::row`] does not hold is not in progress.
    pub(crate) const fn loaded(&self) -> bool {
        self.loaded
    }

    /// The plans to list: those out of contact first, then the running ones, each
    /// newest-updated first; at most [`LIVE_PLANS_SHOWN`]. `open` is the plan open on screen.
    #[must_use]
    pub fn view(&self, open: Option<PlanId>) -> Vec<LivePlanView> {
        let mut live: Vec<_> = self
            .rows
            .iter()
            .map(|row| (row, plan_state(row)))
            .filter(|(_, state)| state.kind.is_live() && state.kind != PlanStateKind::Blocked)
            .collect();
        live.sort_by_key(|(row, state)| {
            (
                state.group != PlanGroup::NeedsYou,
                std::cmp::Reverse((row.plan.updated_at, row.plan.id)),
            )
        });
        live.into_iter()
            .take(LIVE_PLANS_SHOWN)
            .map(|(row, state)| {
                let needs_you = state.group == PlanGroup::NeedsYou;
                let stalled = state.kind == PlanStateKind::Stalled;
                let done = row.tasks.iter().filter(|(_, s)| s.is_resolved()).count() as u32;
                let total = row.tasks.len() as u32;
                let note = if stalled {
                    "Lost".to_owned()
                } else if state.kind == PlanStateKind::InReview {
                    "Review".to_owned()
                } else {
                    format!("{done}/{total}")
                };
                let status = if stalled {
                    "Lost".to_owned()
                } else if let Some(n) = state.task_position {
                    format!("Task {n} of {total}")
                } else if total > 0 && done == total {
                    // Every task is resolved, so no task is left to name. A live run is past
                    // them: the final gate, the squash, the pull request. A run that has ended
                    // leaves the plan waiting on a person to settle it.
                    let ended = row.latest_run.as_ref().is_some_and(|run| {
                        matches!(run.status, RunStatus::Completed | RunStatus::Cancelled)
                    });
                    if ended { "Ended" } else { "Final" }.to_owned()
                } else {
                    "Running".to_owned()
                };
                let progress = if total == 0 {
                    0.0
                } else {
                    f64::from(done) / f64::from(total)
                };
                LivePlanView {
                    id: row.plan.id.to_string(),
                    title: row.plan.title.clone(),
                    tone: state.tone,
                    note,
                    detail: state.note,
                    status,
                    done,
                    total,
                    progress,
                    needs_you,
                    opens_run: stalled,
                    selected: open == Some(row.plan.id),
                }
            })
            .collect()
    }
}

/// One live thread under Threads in the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveThreadView {
    pub id: String,
    pub title: String,
    /// The tone of the dot: a warning when it needs you, danger when its turn failed, active
    /// while working.
    pub tone: Tone,
    /// A few characters: "Asks", "Approve", "Failed", "Lost", or how long it has been working.
    pub note: String,
    /// What the thread is doing or asking ("Question: Which crate?"), for a tooltip.
    pub detail: String,
    /// The thread needs a person: the note is drawn in the warning tone.
    pub needs_you: bool,
    /// This is the thread open on screen.
    pub selected: bool,
    /// The environment the thread lives on, when it is not this app's own daemon (plan
    /// 01a2a1cb, R12): drawn as a label beside the title.
    pub environment: Option<String>,
    /// Why that environment does not answer: the row is greyed out and says it.
    pub offline: Option<String>,
}

/// What can happen to the live threads.
#[derive(Clone, Debug, PartialEq)]
pub enum ThreadEvent {
    /// Read them again (coalesced with a read in flight).
    Refresh,
    /// A read answered: the threads that need you and the ones working.
    Loaded {
        generation: u64,
        items: Vec<ChatListItem>,
    },
    /// A read failed; the last list stays.
    LoadFailed { generation: u64 },
    /// The thread list's feed changed a thread.
    Changed(Box<ChatListItem>),
}

/// Whether a thread belongs in the live list: it needs the user or is working, and is not
/// deleted, archived, settled or snoozed.
fn live_state(item: &ChatListItem) -> Option<ChatRowState> {
    let chat = &item.chat;
    if chat.deleted_at.is_some()
        || chat.archived_at.is_some()
        || chat.settled_at.is_some()
        || chat.snoozed_at.is_some()
    {
        return None;
    }
    match row_state(item) {
        state @ (ChatRowState::NeedsYou | ChatRowState::Working) => Some(state),
        ChatRowState::ToReview | ChatRowState::Idle | ChatRowState::Archived => None,
    }
}

/// How long ago, in two or three characters: "now", "4m", "2h", "3d".
fn short_elapsed(ms: i64) -> String {
    let mins = ms.max(0) / 60_000;
    match mins {
        0 => "now".to_owned(),
        1..=59 => format!("{mins}m"),
        60..=1439 => format!("{}h", mins / 60),
        _ => format!("{}d", mins / 1440),
    }
}

#[derive(Debug)]
pub struct LiveThreads {
    rows: Vec<ChatListItem>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    online: bool,
    clock: Clock,
    /// Settled or snoozed while the daemon is away: not shown, though it still lists them.
    resting: Vec<ChatId>,
}

impl LiveThreads {
    pub(crate) const fn new(clock: Clock) -> Self {
        Self {
            rows: Vec::new(),
            generation: 0,
            loading: false,
            dirty: false,
            online: false,
            clock,
            resting: Vec::new(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            // The answer of a read that died with the link never comes.
            self.loading = false;
            self.dirty = false;
        }
    }

    /// How many live threads this daemon lists.
    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn set_resting(&mut self, resting: Vec<ChatId>) {
        self.resting = resting;
    }

    fn request(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if self.loading {
            self.dirty = true;
            return Vec::new();
        }
        self.loading = true;
        self.generation += 1;
        vec![Effect::LoadLiveThreads {
            generation: self.generation,
        }]
    }

    pub fn update(&mut self, event: ThreadEvent) -> Vec<Effect> {
        match event {
            ThreadEvent::Refresh => self.request(),
            ThreadEvent::Loaded { generation, items } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.rows = items
                    .into_iter()
                    .filter(|i| live_state(i).is_some())
                    .collect();
                self.loading = false;
                if std::mem::take(&mut self.dirty) {
                    return self.request();
                }
                Vec::new()
            }
            ThreadEvent::LoadFailed { generation } => {
                if generation == self.generation {
                    self.loading = false;
                    self.dirty = false;
                }
                Vec::new()
            }
            ThreadEvent::Changed(item) => {
                let held = self.rows.iter().position(|r| r.chat.id == item.chat.id);
                let live = live_state(&item).is_some();
                match (held, live) {
                    (Some(at), true) => {
                        self.rows[at] = *item;
                        Vec::new()
                    }
                    (Some(at), false) => {
                        self.rows.remove(at);
                        // A thread past the read's page may take its place.
                        self.request()
                    }
                    (None, true) => {
                        self.rows.push(*item);
                        self.request()
                    }
                    (None, false) => Vec::new(),
                }
            }
        }
    }

    /// The live thread `id`'s row, while it needs the user or works.
    pub(crate) fn row(&self, id: ChatId) -> Option<&ChatListItem> {
        self.rows.iter().find(|r| r.chat.id == id)
    }

    /// "N need you" while any thread does: it replaces the Threads row's count.
    #[must_use]
    pub fn needs_you_note(&self) -> Option<String> {
        let n = self
            .rows
            .iter()
            .filter(|r| {
                live_state(r) == Some(ChatRowState::NeedsYou) && !self.resting.contains(&r.chat.id)
            })
            .count();
        (n > 0).then(|| format!("{n} need you"))
    }

    /// The threads to list: those that need you first, then the working ones, each newest-updated
    /// first; at most [`LIVE_THREADS_SHOWN`]. `selected` is the thread open on screen.
    #[must_use]
    pub fn view(&self, selected: Option<ChatId>) -> Vec<LiveThreadView> {
        self.view_merged(selected, true, &[])
    }

    /// [`Self::view`] over this daemon's threads (when `own`) and the linked environments' `other`
    /// ones, each of those labelled with its environment (plan 01a2a1cb, R12).
    #[must_use]
    pub(crate) fn view_merged(
        &self,
        selected: Option<ChatId>,
        own: bool,
        other: &[Listed<'_>],
    ) -> Vec<LiveThreadView> {
        let now = self.clock.now_ms();
        let mut live: Vec<_> = self
            .rows
            .iter()
            .filter(|_| own)
            .filter(|row| !self.resting.contains(&row.chat.id))
            .filter_map(|row| live_state(row).map(|state| (row, state, None, None)))
            .collect();
        live.extend(other.iter().filter_map(|listed| {
            live_state(listed.item)
                .map(|state| (listed.item, state, Some(listed.environment), listed.offline))
        }));
        live.sort_by_key(|(row, state, _, offline)| {
            (
                offline.is_some(),
                *state != ChatRowState::NeedsYou,
                std::cmp::Reverse((row.chat.updated_at, row.chat.id)),
            )
        });
        live.into_iter()
            .take(LIVE_THREADS_SHOWN)
            .map(|(row, state, environment, offline)| {
                let summary = row_summary(row, state);
                // A thread on a machine that does not answer cannot need anything from here.
                let needs_you = state == ChatRowState::NeedsYou && offline.is_none();
                let note = if offline.is_some() {
                    "Offline".to_owned()
                } else if needs_you {
                    match (row.attention, row.detail.activity.as_ref()) {
                        (ChatAttention::NeedsInput, _) => "Asks".to_owned(),
                        (ChatAttention::NeedsApproval, _) => "Approve".to_owned(),
                        (_, Some(a)) if a.kind == ChatActivityKind::Question => "Asks".to_owned(),
                        _ => summary.lead.clone(),
                    }
                } else {
                    short_elapsed(now.saturating_sub(row.chat.updated_at.0))
                };
                let detail = match (summary.lead.is_empty(), summary.line.is_empty()) {
                    (_, true) => summary.lead,
                    (true, false) => summary.line,
                    (false, false) => format!("{}: {}", summary.lead, summary.line),
                };
                LiveThreadView {
                    id: row.chat.id.to_string(),
                    title: row.chat.title.clone(),
                    tone: if offline.is_some() {
                        Tone::Neutral
                    } else {
                        summary.tone
                    },
                    note,
                    detail,
                    needs_you,
                    selected: selected == Some(row.chat.id),
                    environment: environment.map(str::to_owned),
                    offline: offline.map(str::to_owned),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use ot_client::Page;
    use ot_client::domain::{PlanLatestRun, RunStatus, UnixMillis};

    use super::*;
    use crate::testing::plan;

    #[test]
    fn a_plan_with_every_task_done_says_what_its_run_is_doing() {
        let mut live = online();
        let done = [W::Completed];
        load(
            &mut live,
            vec![
                snapshot("live", W::InProgress, 2, Some(RunStatus::InProgress), &done),
                snapshot("ended", W::InProgress, 1, Some(RunStatus::Completed), &done),
            ],
        );
        let shown: Vec<_> = live
            .view(None)
            .into_iter()
            .map(|v| (v.title, v.status))
            .collect();
        assert_eq!(
            shown,
            [
                ("live".to_owned(), "Final".to_owned()),
                ("ended".to_owned(), "Ended".to_owned()),
            ]
        );
    }

    fn snapshot(
        title: &str,
        status: WorkStatus,
        updated: i64,
        run: Option<RunStatus>,
        tasks: &[WorkStatus],
    ) -> PlanSnapshot {
        let mut plan = plan(title, status, 1);
        plan.updated_at = UnixMillis(updated);
        PlanSnapshot {
            plan,
            tasks: tasks.iter().map(|s| (TaskId::new_v7(), *s)).collect(),
            task_titles: tasks.iter().map(|_| String::new()).collect(),
            in_review: Vec::new(),
            queued: None,
            latest_run: run.map(|status| PlanLatestRun {
                status,
                branch: None,
            }),
        }
    }

    fn page(items: Vec<PlanSnapshot>) -> PlanPage {
        PlanPage {
            page: Page { items, next: None },
            counts: Vec::new(),
        }
    }

    fn online() -> LivePlans {
        let mut live = LivePlans::default();
        live.set_online(true);
        live
    }

    fn load(live: &mut LivePlans, items: Vec<PlanSnapshot>) {
        let effects = live.update(Event::Refresh);
        let [Effect::LoadLivePlans { generation }] = effects[..] else {
            panic!("expected one read, got {effects:?}");
        };
        live.update(Event::Loaded {
            generation,
            page: page(items),
        });
    }

    use WorkStatus as W;

    #[test]
    fn it_lists_what_needs_you_first_then_the_running_with_their_notes() {
        let mut live = online();
        load(
            &mut live,
            vec![
                snapshot(
                    "run",
                    W::InProgress,
                    9,
                    Some(RunStatus::InProgress),
                    &[W::Completed, W::InProgress],
                ),
                snapshot(
                    "lost",
                    W::InProgress,
                    1,
                    Some(RunStatus::Stale),
                    &[W::InProgress],
                ),
                snapshot("blocked", W::Blocked, 2, None, &[W::Blocked]),
                snapshot(
                    "failed",
                    W::InProgress,
                    8,
                    Some(RunStatus::Failed),
                    &[W::InProgress],
                ),
            ],
        );
        let view = live.view(None);
        let shown: Vec<_> = view
            .iter()
            .map(|v| (v.title.as_str(), v.note.as_str(), v.needs_you, v.opens_run))
            .collect();
        assert_eq!(
            shown,
            [("lost", "Lost", true, true), ("run", "1/2", false, false),],
            "a failed run is over and a blocked plan is parked: neither is listed"
        );
        assert_eq!(view[1].tone, Tone::Active);
        assert_eq!(view[0].tone, Tone::Warning);
    }

    #[test]
    fn a_blocked_plan_is_not_listed() {
        let mut live = online();
        load(
            &mut live,
            vec![
                snapshot("blocked", W::Blocked, 5, None, &[W::Blocked]),
                snapshot("run", W::InProgress, 1, None, &[W::InProgress]),
            ],
        );
        let titles: Vec<_> = live.view(None).into_iter().map(|v| v.title).collect();
        assert_eq!(titles, ["run"]);
        assert_eq!(LIVE_STATUSES, [WorkStatus::InProgress]);
    }

    #[test]
    fn only_the_plan_open_on_screen_is_selected() {
        let mut live = online();
        load(
            &mut live,
            vec![
                snapshot("a", W::InProgress, 2, None, &[W::InProgress]),
                snapshot("b", W::InProgress, 1, None, &[W::InProgress]),
            ],
        );
        assert!(live.view(None).iter().all(|v| !v.selected));
        let open = live.view(None)[1].id.parse().ok();
        let selected: Vec<_> = live
            .view(open)
            .into_iter()
            .map(|v| (v.title, v.selected))
            .collect();
        assert_eq!(selected, [("a".to_owned(), false), ("b".to_owned(), true)]);
    }

    #[test]
    fn every_live_link_carries_its_status_count_and_progress() {
        let mut live = online();
        load(
            &mut live,
            vec![
                snapshot(
                    "run",
                    W::InProgress,
                    9,
                    Some(RunStatus::InProgress),
                    &[W::Completed, W::Skipped, W::InProgress, W::Pending],
                ),
                snapshot(
                    "lost",
                    W::InProgress,
                    3,
                    Some(RunStatus::Stale),
                    &[W::Completed, W::InProgress],
                ),
                snapshot("empty", W::InProgress, 1, None, &[]),
            ],
        );
        let shown: Vec<_> = live
            .view(None)
            .into_iter()
            .map(|v| (v.title, v.status, v.done, v.total, v.progress))
            .collect();
        assert_eq!(
            shown,
            [
                ("lost".to_owned(), "Lost".to_owned(), 1, 2, 0.5),
                ("run".to_owned(), "Task 3 of 4".to_owned(), 2, 4, 0.5),
                ("empty".to_owned(), "Running".to_owned(), 0, 0, 0.0),
            ]
        );
    }

    #[test]
    fn it_shows_a_handful() {
        let mut live = online();
        let items = (0..8)
            .map(|n| snapshot(&format!("p{n}"), W::InProgress, n, None, &[W::InProgress]))
            .collect();
        load(&mut live, items);
        assert_eq!(live.view(None).len(), LIVE_PLANS_SHOWN);
        assert_eq!(live.view(None)[0].title, "p7", "newest first");
    }

    #[test]
    fn a_change_during_a_read_asks_for_one_more_when_it_lands() {
        let mut live = online();
        let first = live.update(Event::Refresh);
        assert_eq!(first, [Effect::LoadLivePlans { generation: 1 }]);
        assert!(live.update(Event::Refresh).is_empty());
        assert!(live.update(Event::Refresh).is_empty());
        let next = live.update(Event::Loaded {
            generation: 1,
            page: page(Vec::new()),
        });
        assert_eq!(next, [Effect::LoadLivePlans { generation: 2 }]);
        // A late answer of the first read is dropped.
        assert!(
            live.update(Event::Loaded {
                generation: 1,
                page: page(vec![snapshot("old", W::InProgress, 1, None, &[])]),
            })
            .is_empty()
        );
        assert!(live.view(None).is_empty());
    }

    #[test]
    fn tasks_moving_in_a_running_plan_update_the_note_at_once_and_share_one_later_read() {
        let mut live = online();
        let item = snapshot("p", W::InProgress, 1, None, &[W::InProgress, W::Pending]);
        let moved = |at: usize, status| Event::TaskStatus {
            plan_id: item.plan.id,
            task_id: item.tasks[at].0,
            status,
        };
        load(&mut live, vec![item.clone()]);
        assert_eq!(live.view(None)[0].note, "0/2");
        let later = [Effect::LivePlansDebounce {
            delay: LIVE_PLANS_PAUSE,
        }];
        assert_eq!(live.update(moved(0, W::Completed)), later);
        assert_eq!(live.view(None)[0].note, "1/2");
        assert!(live.update(moved(1, W::InProgress)).is_empty());
        assert_eq!(live.view(None)[0].status, "Task 2 of 2");
        assert_eq!(
            live.update(Event::RefreshDue),
            [Effect::LoadLivePlans { generation: 2 }]
        );
        assert_eq!(live.update(moved(1, W::Pending)), later, "and again");
    }

    #[test]
    fn a_task_move_that_may_change_which_plans_are_live_reads_at_once() {
        let running = || snapshot("p", W::InProgress, 1, None, &[W::InProgress, W::Pending]);
        let reads = |item: PlanSnapshot, plan_id, task_id, status| {
            let mut live = online();
            load(&mut live, vec![item]);
            live.update(Event::TaskStatus {
                plan_id,
                task_id,
                status,
            })
            .contains(&Effect::LoadLivePlans { generation: 2 })
        };
        let p = running();
        let (plan_id, task_id) = (p.plan.id, p.tasks[0].0);
        assert!(!reads(p.clone(), plan_id, task_id, W::Completed));
        assert!(reads(p.clone(), plan_id, task_id, W::Blocked));
        assert!(reads(p.clone(), plan_id, TaskId::new_v7(), W::Completed));
        assert!(reads(p, PlanId::new_v7(), task_id, W::InProgress));
        let last = snapshot("p", W::InProgress, 1, None, &[W::Completed, W::InProgress]);
        let (plan_id, task_id) = (last.plan.id, last.tasks[1].0);
        assert!(reads(last, plan_id, task_id, W::Completed));
        let lost = snapshot(
            "p",
            W::InProgress,
            1,
            Some(RunStatus::Stale),
            &[W::InProgress, W::Pending],
        );
        let (plan_id, task_id) = (lost.plan.id, lost.tasks[0].0);
        assert!(reads(lost, plan_id, task_id, W::Pending), "a run again?");
    }

    #[test]
    fn it_reads_nothing_offline_and_forgets_a_read_the_link_dropped() {
        let mut live = LivePlans::default();
        assert!(live.update(Event::Refresh).is_empty());
        live.set_online(true);
        assert_eq!(live.update(Event::Refresh).len(), 1);
        live.set_online(false);
        live.set_online(true);
        assert_eq!(live.update(Event::Refresh).len(), 1, "not stuck loading");
    }

    #[test]
    fn a_failed_read_keeps_the_list_and_lets_the_next_one_go() {
        let mut live = online();
        load(&mut live, vec![snapshot("p", W::InProgress, 1, None, &[])]);
        live.update(Event::Refresh);
        live.update(Event::LoadFailed { generation: 2 });
        assert_eq!(live.view(None).len(), 1);
        assert_eq!(live.update(Event::Refresh).len(), 1);
    }

    mod threads {
        use ot_client::domain::{ChatActivity, ChatAttention, UnixMillis};

        use super::*;
        use crate::chat_list::tests::item;

        const NOW: i64 = 10_000_000;

        fn threads() -> LiveThreads {
            let mut live = LiveThreads::new(Clock::fixed(NOW));
            live.set_online(true);
            live
        }

        fn working(title: &str, updated: i64) -> ChatListItem {
            item(title, updated, false, true)
        }

        fn waiting(title: &str, updated: i64, attention: ChatAttention) -> ChatListItem {
            let mut i = item(title, updated, false, true);
            i.attention = attention;
            i
        }

        fn load_threads(live: &mut LiveThreads, items: Vec<ChatListItem>) {
            let effects = live.update(ThreadEvent::Refresh);
            let [Effect::LoadLiveThreads { generation }] = effects[..] else {
                panic!("expected one read, got {effects:?}");
            };
            live.update(ThreadEvent::Loaded { generation, items });
        }

        #[test]
        fn what_needs_you_sorts_above_what_is_working_with_notes_and_tones() {
            let mut live = threads();
            let mut ask = waiting("ask", 1, ChatAttention::NeedsInput);
            ask.detail.activity = Some(ChatActivity {
                kind: ChatActivityKind::Question,
                tool: None,
                text: "Which crate?".to_owned(),
                lost: false,
            });
            load_threads(
                &mut live,
                vec![
                    working("busy", NOW - 4 * 60_000),
                    waiting("approve", 5, ChatAttention::NeedsApproval),
                    ask,
                    item("idle", 9, false, false),
                ],
            );
            let view = live.view(None);
            let shown: Vec<_> = view
                .iter()
                .map(|v| (v.title.as_str(), v.note.as_str(), v.needs_you, v.tone))
                .collect();
            assert_eq!(
                shown,
                [
                    ("approve", "Approve", true, Tone::Warning),
                    ("ask", "Asks", true, Tone::Warning),
                    ("busy", "4m", false, Tone::Active),
                ],
                "newest first within a state, and idle threads are not live"
            );
            assert_eq!(view[1].detail, "Question: Which crate?");
            assert_eq!(live.needs_you_note().as_deref(), Some("2 need you"));
        }

        #[test]
        fn it_shows_a_handful_but_counts_everything_that_needs_you() {
            let mut live = threads();
            let items = (0..8)
                .map(|n| waiting(&format!("t{n}"), n, ChatAttention::NeedsApproval))
                .chain(std::iter::once(working("w", 99)))
                .collect();
            load_threads(&mut live, items);
            let view = live.view(None);
            assert_eq!(view.len(), LIVE_THREADS_SHOWN);
            assert_eq!(view[0].title, "t7");
            assert!(
                view.iter().all(|v| v.needs_you),
                "working ones are cut first"
            );
            assert_eq!(live.needs_you_note().as_deref(), Some("8 need you"));
        }

        #[test]
        fn nothing_needing_you_has_no_label() {
            let mut live = threads();
            load_threads(&mut live, vec![working("w", NOW - 5_000)]);
            assert_eq!(live.needs_you_note(), None);
            assert_eq!(live.view(None)[0].note, "now");
        }

        #[test]
        fn the_open_thread_is_highlighted() {
            let mut live = threads();
            let (a, b) = (working("a", 2), working("b", 1));
            let open = b.chat.id;
            load_threads(&mut live, vec![a, b]);
            let flags: Vec<_> = live.view(Some(open)).iter().map(|v| v.selected).collect();
            assert_eq!(flags, [false, true]);
            assert!(live.view(None).iter().all(|v| !v.selected));
        }

        #[test]
        fn the_feed_updates_rows_at_once_and_reads_when_the_set_changes() {
            let mut live = threads();
            let mut a = working("a", 1);
            load_threads(&mut live, vec![a.clone()]);
            // Working to needs-you: same set, no read.
            a.attention = ChatAttention::NeedsApproval;
            assert!(
                live.update(ThreadEvent::Changed(Box::new(a.clone())))
                    .is_empty()
            );
            assert_eq!(live.view(None)[0].note, "Approve");
            // A new working thread joins: shown at once, and a read follows.
            let b = working("b", 2);
            let effects = live.update(ThreadEvent::Changed(Box::new(b.clone())));
            assert_eq!(effects, [Effect::LoadLiveThreads { generation: 2 }]);
            assert_eq!(live.view(None).len(), 2);
            // Its turn ending removes it.
            let mut done = b;
            done.running = false;
            done.attention = ChatAttention::Idle;
            live.update(ThreadEvent::Changed(Box::new(done)));
            assert_eq!(live.view(None).len(), 1);
            // Archived, settled or deleted threads leave too.
            a.chat.archived_at = Some(UnixMillis(1));
            live.update(ThreadEvent::Changed(Box::new(a)));
            assert!(live.view(None).is_empty());
        }

        #[test]
        fn a_snoozed_thread_leaves_until_it_wakes() {
            let mut live = threads();
            let mut a = working("a", 1);
            load_threads(&mut live, vec![a.clone()]);
            a.chat.snoozed_at = Some(UnixMillis(1));
            live.update(ThreadEvent::Changed(Box::new(a.clone())));
            assert!(live.view(None).is_empty(), "its turn still runs");
            a.chat.snoozed_at = None;
            live.update(ThreadEvent::Changed(Box::new(a)));
            assert_eq!(live.view(None).len(), 1);
        }

        #[test]
        fn a_change_during_a_read_folds_into_one_more_and_late_answers_drop() {
            let mut live = threads();
            assert_eq!(
                live.update(ThreadEvent::Refresh),
                [Effect::LoadLiveThreads { generation: 1 }]
            );
            assert!(live.update(ThreadEvent::Refresh).is_empty());
            let next = live.update(ThreadEvent::Loaded {
                generation: 1,
                items: Vec::new(),
            });
            assert_eq!(next, [Effect::LoadLiveThreads { generation: 2 }]);
            assert!(
                live.update(ThreadEvent::Loaded {
                    generation: 1,
                    items: vec![working("old", 1)],
                })
                .is_empty()
            );
            assert!(live.view(None).is_empty());
        }

        #[test]
        fn it_reads_nothing_offline_and_a_failed_read_keeps_the_list() {
            let mut live = LiveThreads::new(Clock::fixed(NOW));
            assert!(live.update(ThreadEvent::Refresh).is_empty());
            live.set_online(true);
            load_threads(&mut live, vec![working("w", 1)]);
            live.update(ThreadEvent::Refresh);
            live.update(ThreadEvent::LoadFailed { generation: 2 });
            assert_eq!(live.view(None).len(), 1);
            assert_eq!(live.update(ThreadEvent::Refresh).len(), 1);
        }
    }
}
