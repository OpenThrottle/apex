//! Back and forward through the navigation history, like a browser (app-core's
//! `Intent::HistoryBack` / `Intent::HistoryForward`).
//!
//! ⌘← / ⌘→ (Alt+← / Alt+→ off macOS, where Ctrl+← jumps a word) are caught in the page by the
//! shell's one key listener, and never in a text field, where they move the caret. They cannot be
//! menu key equivalents: a menu would take them from text fields too. So the launcher's Go menu
//! carries Back ⌘[ and Forward ⌘] instead, calls [`history_back`] / [`history_forward`], and
//! greys them out from the [`HistoryState`] that [`use_history_state`] keeps current.

use dioxus::prelude::*;
use ot_app_core::{AppView, Intent};

/// Whether the history has somewhere to go, from the latest view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryState {
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

impl HistoryState {
    pub(crate) const fn of(view: &AppView) -> Self {
        Self {
            can_go_back: view.can_go_history_back,
            can_go_forward: view.can_go_forward,
        }
    }
}

/// A signal [`crate::App`] keeps up to date with the history, for a launcher's menu. Call it in a
/// component above `App`.
pub fn use_history_state() -> Signal<HistoryState> {
    use_context_provider(|| Signal::new(HistoryState::default()))
}

/// Go back through the history; for a menu, outside the component tree.
pub fn history_back() {
    crate::commander::send_outside(Intent::HistoryBack);
}

/// Go forward through the history; for a menu, outside the component tree.
pub fn history_forward() {
    crate::commander::send_outside(Intent::HistoryForward);
}
