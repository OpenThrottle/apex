//! A stepper: "3 of 9" with a previous and a next neighbour, wrapping at both ends. Generic on
//! purpose: the task screen steps along its plan's tasks, and the Issues UI can step along a
//! list of issues. A screen builds a [`StepperView`] from the ids of its siblings; the shell draws
//! it in the title bar through a [`ToolbarStepperView`] and the screen's key handler uses the keys.

use crate::Intent;
use crate::properties::PropertyRowView;
use crate::route_toolbar::{ToolbarActionView, ToolbarStepperView};

/// Which way a step moves along the siblings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepDirection {
    Previous,
    Next,
}

/// Where an item sits among its siblings, and the neighbours either side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepperView {
    /// 1-based place of the current item.
    pub position: u32,
    pub total: u32,
    /// The sibling before this one, wrapping from the first to the last. `None` with fewer than
    /// two siblings.
    pub prev_id: Option<String>,
    /// The sibling after this one, wrapping from the last to the first.
    pub next_id: Option<String>,
    /// The shortcut that steps back: "K".
    pub prev_key: String,
    /// The shortcut that steps on: "J".
    pub next_key: String,
}

impl StepperView {
    /// The stepper for `ids[index]`. `None` when `index` is out of range.
    #[must_use]
    pub fn around(
        ids: &[String],
        index: usize,
        prev_key: impl Into<String>,
        next_key: impl Into<String>,
    ) -> Option<Self> {
        let total = ids.len();
        ids.get(index)?;
        let (position, count) = (u32::try_from(index + 1).ok()?, u32::try_from(total).ok()?);
        let (prev_id, next_id) = if total < 2 {
            (None, None)
        } else {
            (
                ids.get((index + total - 1) % total).cloned(),
                ids.get((index + 1) % total).cloned(),
            )
        };
        Some(Self {
            position,
            total: count,
            prev_id,
            next_id,
            prev_key: prev_key.into(),
            next_key: next_key.into(),
        })
    }

    /// "3 of 9".
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} of {}", self.position, self.total)
    }

    /// Whether there is anywhere to step to.
    #[must_use]
    pub const fn can_step(&self) -> bool {
        self.prev_id.is_some() || self.next_id.is_some()
    }

    /// The inspector's key hints for stepping: "Previous task" `K`, "Next task" `J`. `noun` is
    /// "task" or "issue".
    #[must_use]
    pub fn key_rows(&self, noun: &str) -> Vec<PropertyRowView> {
        vec![
            PropertyRowView::shortcut(format!("Previous {noun}"), self.prev_key.clone()),
            PropertyRowView::shortcut(format!("Next {noun}"), self.next_key.clone()),
        ]
    }

    /// The title-bar form: the label and a button each way, which send `step(direction)`. A
    /// direction with nowhere to go is disabled with a reason.
    #[must_use]
    pub fn toolbar(
        &self,
        noun: &str,
        step: impl Fn(StepDirection) -> Intent,
    ) -> ToolbarStepperView {
        let action = |label: String, to: &Option<String>, direction, key: &str| {
            let mut action = ToolbarActionView::new(format!("{label} ({key})"), step(direction));
            if to.is_none() {
                action = action.disabled(format!("There is no other {noun}"));
            }
            action
        };
        ToolbarStepperView {
            label: self.label(),
            prev: action(
                format!("Previous {noun}"),
                &self.prev_id,
                StepDirection::Previous,
                &self.prev_key,
            ),
            next: action(
                format!("Next {noun}"),
                &self.next_id,
                StepDirection::Next,
                &self.next_key,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("id{i}")).collect()
    }

    #[test]
    fn neighbours_wrap_at_both_ends() {
        let all = ids(3);
        let first = StepperView::around(&all, 0, "K", "J").expect("in range");
        assert_eq!(first.prev_id.as_deref(), Some("id3"));
        assert_eq!(first.next_id.as_deref(), Some("id2"));
        assert_eq!(first.label(), "1 of 3");
        let last = StepperView::around(&all, 2, "K", "J").expect("in range");
        assert_eq!(last.next_id.as_deref(), Some("id1"));
    }

    #[test]
    fn one_item_has_nowhere_to_step_and_a_bad_index_has_no_stepper() {
        let one = StepperView::around(&ids(1), 0, "K", "J").expect("in range");
        assert!(!one.can_step());
        assert!(StepperView::around(&ids(2), 2, "K", "J").is_none());
        assert!(StepperView::around(&[], 0, "K", "J").is_none());
    }

    #[test]
    fn key_rows_and_toolbar_carry_the_keys_and_reasons() {
        let one = StepperView::around(&ids(1), 0, "K", "J").expect("in range");
        let bar = one.toolbar("task", |direction| Intent::StepTask { direction });
        assert!(!bar.prev.enabled() && !bar.next.enabled());
        assert_eq!(bar.prev.label, "Previous task (K)");
        let many = StepperView::around(&ids(4), 1, "K", "J").expect("in range");
        let bar = many.toolbar("task", |direction| Intent::StepTask { direction });
        assert!(bar.next.enabled());
        assert_eq!(
            bar.next.intent,
            Intent::StepTask {
                direction: StepDirection::Next
            }
        );
        let rows = many.key_rows("task");
        assert_eq!(rows[0].key.as_deref(), Some("K"));
        assert_eq!(rows[1].label, "Next task");
    }
}
