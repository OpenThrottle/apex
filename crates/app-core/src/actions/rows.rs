//! An action with where it stands in one checkout: a row of the session drawer's Actions section,
//! and an entry of the palette's Actions group.

use ot_client::domain::{CheckoutId, ProjectAction, ProjectActionId};
use ot_client::{TerminalExit, TerminalStatus, TerminalSummary};

use super::shared::{SHARED_LABEL, approval_label};
use super::shortcut::shortcut_hint;
use crate::common::Tone;
use crate::dev_servers::preview_action;
use crate::route_toolbar::ToolbarActionView;
use crate::terminal::status_text;

/// Why an action cannot run: its repository has no checkout registered.
pub const NO_CHECKOUT_REASON: &str = "This repository has no checkout to run in";

/// What last became of an action in a checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionRunState {
    /// No terminal for it in this checkout.
    NotRun,
    Running,
    /// It exited with code 0.
    Succeeded,
    /// It exited with another code.
    Failed,
    /// A signal ended it: stopped.
    Stopped,
}

/// One action in the session drawer's Actions section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRunRowView {
    pub action_id: String,
    pub name: String,
    /// The command's first line.
    pub command: String,
    /// "Shared", for one from the repository's `project.json`.
    pub shared_label: Option<String>,
    /// "Needs approval" or "Changed since you approved it": Run asks first.
    pub approval_label: Option<String>,
    /// "⌥⌘R".
    pub shortcut_hint: Option<String>,
    pub state: ActionRunState,
    /// "Running", "Done", "Failed (2)" or "Stopped"; none for an action that has not run here.
    pub state_label: Option<String>,
    pub tone: Tone,
    /// The terminal showing it, to focus.
    pub terminal_id: Option<String>,
    /// The run button works (`Intent::RunAction`; on a running one it shows its terminal).
    pub can_run: bool,
    pub run_disabled_reason: Option<String>,
    /// "Open": the preview URL it was started with ([`preview_action`]).
    pub preview: Option<ToolbarActionView>,
}

/// An action as a palette command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionCommand {
    pub action_id: ProjectActionId,
    pub name: String,
    /// The command's first line.
    pub command: String,
    /// "Shared · Needs approval", for a shared one.
    pub note: Option<String>,
    pub shortcut: Option<String>,
    pub enabled: Result<(), String>,
}

/// The command's first non-blank line.
#[must_use]
pub fn first_line(command: &str) -> String {
    command
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Why a run cannot start now, if it cannot. `unavailable` is why no action can run at all: the
/// daemon is away, or this device may not.
fn blocked(checkout: Option<CheckoutId>, unavailable: Option<&str>) -> Option<String> {
    unavailable
        .or_else(|| checkout.is_none().then_some(NO_CHECKOUT_REASON))
        .map(str::to_owned)
}

/// The newest terminal of `action` in `checkout`.
pub(crate) fn terminal_of<'a>(
    action: ProjectActionId,
    checkout: Option<CheckoutId>,
    terminals: &[&'a TerminalSummary],
) -> Option<&'a TerminalSummary> {
    let checkout = checkout?;
    terminals
        .iter()
        .copied()
        .filter(|t| t.action_id == Some(action) && t.checkout_id == Some(checkout))
        .max_by_key(|t| t.started_at)
}

/// The drawer's Actions section for `actions`, as they stand in `checkout`.
#[must_use]
pub fn run_rows<'a>(
    actions: impl IntoIterator<Item = &'a ProjectAction>,
    checkout: Option<CheckoutId>,
    terminals: &[&TerminalSummary],
    unavailable: Option<&str>,
) -> Vec<ActionRunRowView> {
    let reason = blocked(checkout, unavailable);
    actions
        .into_iter()
        .map(|action| {
            let terminal = terminal_of(action.id, checkout, terminals);
            let (state, state_label, tone) = match terminal.map(|t| (&t.status, t.busy)) {
                None => (ActionRunState::NotRun, None, Tone::Neutral),
                Some((status, busy)) => {
                    let (label, tone) = status_text(status, busy);
                    let state = match status {
                        TerminalStatus::Running => ActionRunState::Running,
                        TerminalStatus::Exited { exit } if exit.success() => {
                            ActionRunState::Succeeded
                        }
                        TerminalStatus::Exited {
                            exit: TerminalExit::Code(_),
                        } => ActionRunState::Failed,
                        TerminalStatus::Exited { .. } => ActionRunState::Stopped,
                    };
                    (state, Some(label), tone)
                }
            };
            ActionRunRowView {
                action_id: action.id.to_string(),
                name: action.name.clone(),
                command: first_line(&action.command),
                shared_label: action.shared.as_ref().map(|_| SHARED_LABEL.to_owned()),
                approval_label: action.shared.as_ref().and_then(approval_label),
                shortcut_hint: action.shortcut.as_ref().map(shortcut_hint),
                state,
                state_label,
                tone,
                terminal_id: terminal.map(|t| t.id.to_string()),
                can_run: reason.is_none(),
                run_disabled_reason: reason.clone(),
                preview: terminal.and_then(preview_action),
            }
        })
        .collect()
}

/// The palette's Actions group for `actions`.
#[must_use]
pub fn commands<'a>(
    actions: impl IntoIterator<Item = &'a ProjectAction>,
    checkout: Option<CheckoutId>,
    unavailable: Option<&str>,
) -> Vec<ActionCommand> {
    let reason = blocked(checkout, unavailable);
    actions
        .into_iter()
        .map(|action| ActionCommand {
            action_id: action.id,
            name: action.name.clone(),
            command: first_line(&action.command),
            note: action.shared.as_ref().map(|shared| {
                approval_label(shared).map_or_else(
                    || SHARED_LABEL.to_owned(),
                    |approval| format!("{SHARED_LABEL} · {approval}"),
                )
            }),
            shortcut: action.shortcut.as_ref().map(shortcut_hint),
            enabled: reason.clone().map_or(Ok(()), Err),
        })
        .collect()
}
