//! The sidebar's live plans: the few plans that are running, blocked or out of contact, listed
//! under Plans. They are loaded on their own (the daemon's `IN_PROGRESS` and `BLOCKED` plans) so
//! they do not depend on the Plans list's filter, and the list is kept fresh by the app: it is
//! read again after connecting and whenever a task moves or a plan's runs change, with reads that
//! overlap folded into one follow-up.

use ot_client::PlanPage;
use ot_client::domain::{PlanId, TaskId, WorkStatus};

use crate::common::Tone;
use crate::effect::Effect;
use crate::plan_state::{PlanGroup, plan_state};
use crate::plans::PlanSnapshot;

/// The most live plans the sidebar lists.
pub const LIVE_PLANS_SHOWN: usize = 5;

/// The statuses of a plan that can be live: `Stalled` is an in-progress plan whose run went stale.
pub(crate) const LIVE_STATUSES: [WorkStatus; 2] = [WorkStatus::InProgress, WorkStatus::Blocked];

/// How many live plans one read asks for: more than are shown, so the ones that need attention
/// are found among them.
pub(crate) const LIVE_PAGE: u32 = 20;

/// One live plan under Plans in the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub struct LivePlanView {
    pub id: String,
    pub title: String,
    /// The tone of the dot: active while running, a warning for blocked or out of contact.
    pub tone: Tone,
    /// A few characters: "3/7" while running, "Blocked", "Lost".
    pub note: String,
    /// The plan's full state line ("Stalled on task 3"), for a tooltip.
    pub detail: String,
    /// The plan needs a person (blocked or out of contact): the note is drawn in its tone.
    pub needs_you: bool,
    /// Open the plan's run (out of contact: the run is what to look at) rather than the plan.
    pub opens_run: bool,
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
    /// A task moved: the rows show it now, and a read follows.
    TaskStatus {
        plan_id: PlanId,
        task_id: TaskId,
        status: WorkStatus,
    },
}

#[derive(Debug, Default)]
pub struct LivePlans {
    rows: Vec<PlanSnapshot>,
    generation: u64,
    loading: bool,
    /// Something changed while a read was in flight: read again when it lands.
    dirty: bool,
    online: bool,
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
                if let Some(row) = self.rows.iter_mut().find(|r| r.plan.id == plan_id)
                    && let Some((_, current)) = row.tasks.iter_mut().find(|(id, _)| *id == task_id)
                {
                    *current = status;
                }
                self.request()
            }
        }
    }

    /// The plans to list: those out of contact or blocked first, then the running ones, each
    /// newest-updated first; at most [`LIVE_PLANS_SHOWN`].
    #[must_use]
    pub fn view(&self) -> Vec<LivePlanView> {
        let mut live: Vec<_> = self
            .rows
            .iter()
            .map(|row| (row, plan_state(row)))
            .filter(|(_, state)| state.kind.is_live())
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
                let stalled = state.kind == crate::plan_state::PlanStateKind::Stalled;
                let note = if stalled {
                    "Lost".to_owned()
                } else if needs_you {
                    "Blocked".to_owned()
                } else {
                    format!(
                        "{}/{}",
                        row.tasks.iter().filter(|(_, s)| s.is_resolved()).count(),
                        row.tasks.len()
                    )
                };
                LivePlanView {
                    id: row.plan.id.to_string(),
                    title: row.plan.title.clone(),
                    tone: state.tone,
                    note,
                    detail: state.note,
                    needs_you,
                    opens_run: stalled,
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
        let view = live.view();
        let shown: Vec<_> = view
            .iter()
            .map(|v| (v.title.as_str(), v.note.as_str(), v.needs_you, v.opens_run))
            .collect();
        assert_eq!(
            shown,
            [
                ("blocked", "Blocked", true, false),
                ("lost", "Lost", true, true),
                ("run", "1/2", false, false),
            ],
            "a failed run is over, so it is not live"
        );
        assert_eq!(view[2].tone, Tone::Active);
        assert_eq!(view[1].tone, Tone::Warning);
    }

    #[test]
    fn it_shows_a_handful() {
        let mut live = online();
        let items = (0..8)
            .map(|n| snapshot(&format!("p{n}"), W::InProgress, n, None, &[W::InProgress]))
            .collect();
        load(&mut live, items);
        assert_eq!(live.view().len(), LIVE_PLANS_SHOWN);
        assert_eq!(live.view()[0].title, "p7", "newest first");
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
        assert!(live.view().is_empty());
    }

    #[test]
    fn a_task_moving_updates_the_note_at_once_and_reads_again() {
        let mut live = online();
        let item = snapshot("p", W::InProgress, 1, None, &[W::InProgress, W::Pending]);
        let (plan_id, task_id) = (item.plan.id, item.tasks[0].0);
        load(&mut live, vec![item]);
        assert_eq!(live.view()[0].note, "0/2");
        let effects = live.update(Event::TaskStatus {
            plan_id,
            task_id,
            status: W::Completed,
        });
        assert_eq!(live.view()[0].note, "1/2");
        assert_eq!(effects.len(), 1);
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
        assert_eq!(live.view().len(), 1);
        assert_eq!(live.update(Event::Refresh).len(), 1);
    }
}
