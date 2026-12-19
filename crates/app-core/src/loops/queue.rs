//! Queueing many plans at once (OT plan 01a28ffd): the multi-select mode of the plans lists, the
//! "Queue N plans" bar, and the one summary toast for what `loop.startMany` answered.

use ot_client::domain::{LoopRefusal, PlanId, RepositoryId};
use ot_client::{LoopStartOutcome, LoopStartResult};

use crate::toasts::Toast;

/// The most refusals a summary lists before it says how many more there were.
const LISTED: usize = 5;

/// A plans list's multi-select mode, as the list draws it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanSelectionView {
    /// Rows show a checkbox; a row press toggles it instead of opening the plan.
    pub selecting: bool,
    /// How many plans are ticked.
    pub count: u32,
    /// The bar's action: "Queue 3 plans".
    pub queue_label: String,
    /// Queueing would do something now.
    pub can_queue: bool,
    /// Why not, when `selecting` and it cannot.
    pub queue_blocked: Option<String>,
}

/// The multi-select state: the plans ticked, in the order they were ticked.
#[derive(Clone, Debug, Default)]
pub(crate) struct Selection {
    pub(crate) selecting: bool,
    /// (plan, its title for the summary), in selection order.
    pub(crate) picked: Vec<(PlanId, String)>,
}

impl Selection {
    pub(crate) fn toggle(&mut self, plan: PlanId, title: String) {
        match self.picked.iter().position(|(id, _)| *id == plan) {
            Some(at) => {
                self.picked.remove(at);
            }
            None => self.picked.push((plan, title)),
        }
    }

    pub(crate) fn contains(&self, plan: PlanId) -> bool {
        self.picked.iter().any(|(id, _)| *id == plan)
    }

    pub(crate) fn clear(&mut self) {
        self.selecting = false;
        self.picked.clear();
    }

    pub(crate) fn view(&self, online: bool) -> PlanSelectionView {
        let count = u32::try_from(self.picked.len()).unwrap_or(u32::MAX);
        PlanSelectionView {
            selecting: self.selecting,
            count,
            queue_label: format!(
                "Queue {count} {}",
                if count == 1 { "plan" } else { "plans" }
            ),
            can_queue: online && count > 0,
            queue_blocked: if !online {
                Some("The daemon is unreachable".to_owned())
            } else if count == 0 {
                Some("Tick the plans to queue".to_owned())
            } else {
                None
            },
        }
    }
}

/// The one toast for a bulk queue: what started, what waits, and every plan that did not queue,
/// each with its reason. `None` when there was nothing to say.
pub(crate) fn summary(plans: &[(PlanId, String)], outcomes: &[LoopStartOutcome]) -> Option<Toast> {
    let title_of = |id: PlanId| {
        plans
            .iter()
            .find(|(plan, _)| *plan == id)
            .map_or_else(|| id.to_string(), |(_, title)| title.clone())
    };
    let (mut running, mut waiting) = (0_u32, 0_u32);
    let mut skipped: Vec<String> = Vec::new();
    let mut sites: Option<RepositoryId> = None;
    for outcome in outcomes {
        let title = title_of(outcome.plan_id);
        match &outcome.result {
            LoopStartResult::Started { queued, .. } => {
                if queued.is_some() {
                    waiting += 1;
                } else {
                    running += 1;
                }
            }
            LoopStartResult::AlreadyQueued => {
                skipped.push(format!("{title}: it already has a loop, so it was skipped"));
            }
            LoopStartResult::Refused { refusal } => {
                if let LoopRefusal::BrowserSitesRefused { repository_id, .. } = refusal {
                    sites.get_or_insert(*repository_id);
                }
                skipped.push(format!("{title}: {refusal}"));
            }
            LoopStartResult::Failed { message } => skipped.push(format!("{title}: {message}")),
        }
    }
    let queued = running + waiting;
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("{running} started"));
    }
    if waiting > 0 {
        parts.push(format!("{waiting} waiting for a slot"));
    }
    let plural = |n: u32| if n == 1 { "plan" } else { "plans" };
    if skipped.is_empty() {
        return (queued > 0).then(|| {
            Toast::success(format!("Queued {queued} {}", plural(queued)))
                .with_body(format!("{}.", parts.join(", ")))
        });
    }
    let more = skipped.len().saturating_sub(LISTED);
    skipped.truncate(LISTED);
    if more > 0 {
        skipped.push(format!("and {more} more"));
    }
    let mut lines = skipped.join("\n");
    if !parts.is_empty() {
        lines = format!("{}.\n{lines}", parts.join(", "));
    }
    let title = if queued == 0 {
        "No plans were queued".to_owned()
    } else {
        format!("Queued {queued} of {} plans", outcomes.len())
    };
    let toast = Toast::warning(title).with_body(lines);
    Some(match sites {
        Some(repository_id) => toast.with_browser_sites_link(repository_id),
        None => toast,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_keeps_the_order_ticked_and_untick_removes() {
        let (a, b, c) = (PlanId::new_v7(), PlanId::new_v7(), PlanId::new_v7());
        let mut s = Selection::default();
        for (id, t) in [(b, "B"), (a, "A"), (c, "C")] {
            s.toggle(id, t.to_owned());
        }
        s.toggle(a, "A".to_owned());
        assert_eq!(
            s.picked.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [b, c]
        );
        s.selecting = true;
        let view = s.view(true);
        assert_eq!(view.queue_label, "Queue 2 plans");
        assert!(view.can_queue);
        s.clear();
        let view = s.view(true);
        assert!(!view.selecting && !view.can_queue);
        assert_eq!(view.queue_label, "Queue 0 plans");
        assert!(!s.view(false).can_queue);
    }
}
