//! The route toolbar (plan on the plans UX round): what a screen puts in the title bar beside the
//! back button. A screen builds a [`RouteToolbarView`]: a [`BreadcrumbView`] ("Plans / Fix login /
//! Task 3"), secondary actions and at most one primary action, which may be split into the action
//! and a menu of alternatives. The UI draws it and sends the [`Intent`] of whatever is clicked; it
//! decides nothing, so the data here is the whole contract.
//!
//! [`UnderlineTabView`] is the other small view the same screens share: underline tabs, each with
//! an optional count (a `Segmented` row cannot carry one).

use crate::Intent;
use crate::common::Tone;
use crate::run_layout::FactView;

/// One linked ancestor in a breadcrumb.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrumbView {
    pub label: String,
    /// Where the crumb goes when clicked.
    pub intent: Intent,
}

impl CrumbView {
    #[must_use]
    pub fn new(label: impl Into<String>, intent: Intent) -> Self {
        Self {
            label: label.into(),
            intent,
        }
    }
}

/// Linked ancestors, then the current page as plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BreadcrumbView {
    pub ancestors: Vec<CrumbView>,
    pub current: String,
}

impl BreadcrumbView {
    #[must_use]
    pub fn new(ancestors: Vec<CrumbView>, current: impl Into<String>) -> Self {
        Self {
            ancestors,
            current: current.into(),
        }
    }

    /// The whole trail as text (`Plans / Fix login / Task 3`), for the window title and a screen
    /// reader label.
    #[must_use]
    pub fn text(&self) -> String {
        self.ancestors
            .iter()
            .map(|c| c.label.as_str())
            .chain(std::iter::once(self.current.as_str()))
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

/// Lines added and removed, as the toolbar draws them beside a label (`+88 −41`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarStatView {
    pub additions: u32,
    pub deletions: u32,
}

/// A status pill in the title bar, after the breadcrumb ("Working · 4m"): the text is final and
/// the tone colours it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarStatusView {
    pub label: String,
    pub tone: Tone,
    /// What the status opens (a plan's run): it is then a button, in a toolbar of slim controls.
    /// `None` draws the plain pill.
    pub details: Option<ToolbarStatusDetailsView>,
}

/// The details behind a status button, shown in a popover, or on a phone in a bottom sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarStatusDetailsView {
    /// What the popover or sheet is called.
    pub title: String,
    pub facts: Vec<FactView>,
    /// A link drawn beside the button where there is room (the pull request); it is one of the
    /// facts too.
    pub link: Option<ToolbarLinkView>,
}

/// A link in the title bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarLinkView {
    pub label: String,
    /// What a screen reader hears: the label alone may be only a number.
    pub name: String,
    pub url: String,
}

/// One button, or one entry in a primary action's menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarActionView {
    pub label: String,
    pub intent: Intent,
    /// Why it cannot be used now; `None` when it can. Shown as the tooltip.
    pub disabled_reason: Option<String>,
    /// A diff stat drawn after the label (the thread's Changes: `+88 −41`).
    pub stat: Option<ToolbarStatView>,
    /// A count drawn as a small badge after the label (the running terminals); `None` draws none.
    pub count: Option<u32>,
    /// A hint for an action that can be used (`disabled_reason` is the one for an action that
    /// cannot): Queue's "All 3 loop slots are busy; it starts when one frees up".
    pub tooltip: Option<String>,
    /// One of a menu's choices: whether it is the current one. `None` for a plain action.
    pub checked: Option<bool>,
}

impl ToolbarActionView {
    #[must_use]
    pub fn new(label: impl Into<String>, intent: Intent) -> Self {
        Self {
            label: label.into(),
            intent,
            disabled_reason: None,
            stat: None,
            count: None,
            tooltip: None,
            checked: None,
        }
    }

    #[must_use]
    pub const fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }

    #[must_use]
    pub fn with_tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    #[must_use]
    pub const fn with_stat(mut self, additions: u32, deletions: u32) -> Self {
        self.stat = Some(ToolbarStatView {
            additions,
            deletions,
        });
        self
    }

    #[must_use]
    pub const fn with_count(mut self, count: u32) -> Self {
        self.count = Some(count);
        self
    }

    #[must_use]
    pub fn disabled(mut self, reason: impl Into<String>) -> Self {
        self.disabled_reason = Some(reason.into());
        self
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.disabled_reason.is_none()
    }
}

/// The toolbar's one primary action. With a non-empty `menu` it is a split button: the action,
/// then a chevron that opens the alternatives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrimaryActionView {
    pub action: ToolbarActionView,
    pub menu: Vec<ToolbarActionView>,
}

impl PrimaryActionView {
    #[must_use]
    pub fn new(action: ToolbarActionView) -> Self {
        Self {
            action,
            menu: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_menu(mut self, menu: Vec<ToolbarActionView>) -> Self {
        self.menu = menu;
        self
    }

    #[must_use]
    pub fn is_split(&self) -> bool {
        !self.menu.is_empty()
    }
}

/// A stepper in the title bar: "3 of 9" between a previous and a next button. Built by
/// `StepperView::toolbar`; the screen decides what each button sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarStepperView {
    pub label: String,
    pub prev: ToolbarActionView,
    pub next: ToolbarActionView,
}

/// A button that opens a menu of choices (a task's status): its `label` is the current choice,
/// drawn in `tone`, and each entry sends its intent. A disabled entry shows its reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarMenuView {
    pub label: String,
    pub tone: Tone,
    /// Why the menu cannot be used now; `None` when it can.
    pub disabled_reason: Option<String>,
    pub entries: Vec<ToolbarActionView>,
}

/// What a screen shows in the title bar. The default is empty: the header keeps its plain title.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteToolbarView {
    pub breadcrumb: Option<BreadcrumbView>,
    pub secondary: Vec<ToolbarActionView>,
    /// Entries of the "more" menu (a ⋯ button after the secondary actions); empty draws none.
    pub more: Vec<ToolbarActionView>,
    pub primary: Option<PrimaryActionView>,
    /// A previous / next stepper, drawn before the secondary actions.
    pub stepper: Option<ToolbarStepperView>,
    /// Choice menus, drawn after the secondary actions and before the more menu.
    pub menus: Vec<ToolbarMenuView>,
    /// A status pill drawn right after the breadcrumb.
    pub status: Option<ToolbarStatusView>,
}

impl RouteToolbarView {
    /// Nothing for the header to draw beyond its title.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.breadcrumb.is_none()
            && self.secondary.is_empty()
            && self.more.is_empty()
            && self.primary.is_none()
            && self.stepper.is_none()
            && self.menus.is_empty()
            && self.status.is_none()
    }
}

/// One underline tab: its label, an optional count and whether it is the current one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnderlineTabView {
    pub label: String,
    /// Drawn after the label; `None` draws none (a zero count is the caller's call).
    pub count: Option<u32>,
    /// The count as text, when it is not just the number: `1,000+` for a lower bound. Drawn in
    /// place of `count`, which stays the number it is at least.
    pub count_label: Option<String>,
    pub selected: bool,
    /// A dot drawn before the label, in this tone (the Issues tabs); `None` draws none.
    pub dot: Option<Tone>,
}

impl UnderlineTabView {
    #[must_use]
    pub fn new(label: impl Into<String>, count: Option<u32>, selected: bool) -> Self {
        Self {
            label: label.into(),
            count,
            count_label: count.map(|count| count.to_string()),
            selected,
            dot: None,
        }
    }

    /// Draw a dot in `tone` before the label.
    #[must_use]
    pub const fn with_dot(mut self, tone: Tone) -> Self {
        self.dot = Some(tone);
        self
    }

    /// Say the count as `text` instead of its number (`1,000+`).
    #[must_use]
    pub fn with_count_label(mut self, text: impl Into<String>) -> Self {
        self.count_label = Some(text.into());
        self
    }

    /// The accessible name: `Open, 3`.
    #[must_use]
    pub fn accessible_label(&self) -> String {
        match &self.count_label {
            Some(count) => format!("{}, {count}", self.label),
            None => self.label.clone(),
        }
    }
}

/// The index after `current` in a row of `len` tabs, wrapping; `delta` is -1 or +1. Arrow keys
/// move between tabs with it. An empty row has nowhere to go.
#[must_use]
pub fn step_tab(current: usize, len: usize, delta: i32) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let len = i64::try_from(len).ok()?;
    let at = i64::try_from(current).ok()?.min(len - 1);
    usize::try_from((at + i64::from(delta)).rem_euclid(len)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tab;

    fn plans() -> CrumbView {
        CrumbView::new("Plans", Intent::OpenTab { tab: Tab::Plans })
    }

    #[test]
    fn breadcrumb_text_joins_ancestors_and_current() {
        let crumb = BreadcrumbView::new(vec![plans()], "Fix login");
        assert_eq!(crumb.text(), "Plans / Fix login");
        assert_eq!(BreadcrumbView::new(vec![], "Plans").text(), "Plans");
    }

    #[test]
    fn default_toolbar_is_empty() {
        assert!(RouteToolbarView::default().is_empty());
        let toolbar = RouteToolbarView {
            secondary: vec![ToolbarActionView::new("Edit", Intent::Refresh)],
            ..RouteToolbarView::default()
        };
        assert!(!toolbar.is_empty());
    }

    #[test]
    fn primary_is_split_only_with_a_menu() {
        let action = ToolbarActionView::new("Run", Intent::Refresh);
        let plain = PrimaryActionView::new(action.clone());
        assert!(!plain.is_split());
        let split = plain.with_menu(vec![ToolbarActionView::new(
            "Run in worktree",
            Intent::Refresh,
        )]);
        assert!(split.is_split());
    }

    #[test]
    fn disabled_action_carries_its_reason() {
        let action = ToolbarActionView::new("Run", Intent::Refresh).disabled("Offline");
        assert!(!action.enabled());
        assert_eq!(action.disabled_reason.as_deref(), Some("Offline"));
        assert!(ToolbarActionView::new("Run", Intent::Refresh).enabled());
    }

    #[test]
    fn tab_label_includes_count() {
        assert_eq!(
            UnderlineTabView::new("Open", Some(3), true).accessible_label(),
            "Open, 3"
        );
        assert_eq!(
            UnderlineTabView::new("All", None, false).accessible_label(),
            "All"
        );
    }

    #[test]
    fn tab_steps_wrap() {
        assert_eq!(step_tab(0, 3, 1), Some(1));
        assert_eq!(step_tab(2, 3, 1), Some(0));
        assert_eq!(step_tab(0, 3, -1), Some(2));
        assert_eq!(step_tab(0, 0, 1), None);
        assert_eq!(step_tab(9, 3, 1), Some(0));
    }
}
