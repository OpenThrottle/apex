//! The Automations list's own pieces (OT plan "Automations route"): the tabs and their counts, the
//! filters, the groups and the sort, and each row's labels, history strip and ⋯ menu, so neither UI
//! derives anything.
//!
//! [`AutomationsList`] holds only what the user picked; the rows are rebuilt from the loaded
//! automations on every view. A tab's count is the rows that tab shows under the current filters.

use std::cmp::{Ordering, Reverse};

use ot_client::domain::{
    ApprovalState, AutomationCreatedVia, AutomationId, AutomationRun, AutomationRunStatus,
    RepositoryId, describe,
};
use ot_client::{AutomationListItem, WakeSetting};

use super::{
    APPROVE_FIRST, AWAITING_APPROVAL, AutomationRowView, AutomationSetup, LastRunView,
    last_run_view, next_run_label, relative_time, run_status_label, run_status_tone, run_tone,
    run_warning, timing_in, wait_note,
};
use crate::app::Intent;
use crate::automation_editor::{AutomationExample, computer_only};
use crate::automation_item_picker::AutomationItemKind;
use crate::catalog::Catalog;
use crate::common::{OFFLINE_REASON, Tone};
use crate::projects::ProjectKeyHintView;
use crate::route_toolbar::{
    BreadcrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView, ToolbarMenuView,
    UnderlineTabView,
};
use crate::settings::SettingsPage;

/// How many cells a row's history strip has: one per run carried on the list item.
pub const HISTORY_CELLS: usize = ot_client::AUTOMATION_RECENT_RUNS as usize;

// ----- tabs -----

/// One of the list's four tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationsTab {
    #[default]
    All,
    /// The rows of the Needs you group.
    NeedsYou,
    /// Switched on.
    Enabled,
    /// Switched off, and not waiting for approval.
    Paused,
}

impl AutomationsTab {
    /// The tabs in the order they are drawn: `AutomationsView::tabs[i]` is `ALL[i]`.
    pub const ALL: [Self; 4] = [Self::All, Self::NeedsYou, Self::Enabled, Self::Paused];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::NeedsYou => "Needs you",
            Self::Enabled => "Enabled",
            Self::Paused => "Paused",
        }
    }

    fn matches(self, entry: &Entry<'_>) -> bool {
        let automation = &entry.item.automation;
        match self {
            Self::All => true,
            Self::NeedsYou => entry.group == AutomationsGroup::NeedsYou,
            Self::Enabled => automation.enabled,
            Self::Paused => !automation.enabled && !entry.pending(),
        }
    }

    /// What the list says when this tab shows nothing although automations exist.
    const fn empty_message(self) -> &'static str {
        match self {
            Self::All => "No automations.",
            Self::NeedsYou => "Nothing needs you.",
            Self::Enabled => "No automation is enabled.",
            Self::Paused => "No automation is paused.",
        }
    }
}

// ----- groups and sort -----

/// Whether the check for new issues or pull requests fails and somebody has to do something. One
/// without a network comes back by itself.
fn check_fails(item: &AutomationListItem) -> bool {
    item.automation.enabled
        && item
            .watch
            .as_ref()
            .is_some_and(|watch| watch.error.is_some() && !watch.offline)
}

/// The section a row sits in when grouped by status, in drawing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AutomationsGroup {
    /// Waiting for approval, its check for new issues or pull requests fails, or the last run
    /// failed, had tool calls blocked or waits for an answer.
    NeedsYou,
    /// The last run is queued or running.
    Running,
    /// Enabled: waiting for its next run.
    UpNext,
    /// Switched off.
    Paused,
}

impl AutomationsGroup {
    pub const ALL: [Self; 4] = [Self::NeedsYou, Self::Running, Self::UpNext, Self::Paused];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::UpNext => "Up next",
            Self::Paused => "Paused",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::NeedsYou => Tone::Warning,
            Self::Running => Tone::Active,
            Self::UpNext | Self::Paused => Tone::Neutral,
        }
    }

    fn of(item: &AutomationListItem) -> Self {
        let automation = &item.automation;
        let last = item.last_run.as_ref();
        if automation.approval_state == ApprovalState::Pending
            || last.is_some_and(run_needs_you)
            || check_fails(item)
        {
            Self::NeedsYou
        } else if last.is_some_and(|run| {
            matches!(
                run.status,
                AutomationRunStatus::Queued | AutomationRunStatus::Running
            )
        }) {
            Self::Running
        } else if automation.enabled {
            Self::UpNext
        } else {
            Self::Paused
        }
    }
}

fn run_needs_you(run: &AutomationRun) -> bool {
    matches!(
        run.status,
        AutomationRunStatus::Failed | AutomationRunStatus::Waiting
    ) || run_warning(run).is_some()
}

/// How the list is grouped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationsGroupBy {
    /// Needs you, Running, Up next, Paused.
    #[default]
    Status,
    None,
}

impl AutomationsGroupBy {
    pub const ALL: [Self; 2] = [Self::Status, Self::None];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::None => "No grouping",
        }
    }
}

/// How the rows are ordered (within a group, when grouped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AutomationsSort {
    /// Soonest next run first; an automation with no next run goes last.
    #[default]
    NextRun,
    Name,
    /// Most recent run first; an automation that never ran goes last.
    LastRun,
}

impl AutomationsSort {
    pub const ALL: [Self; 3] = [Self::NextRun, Self::Name, Self::LastRun];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NextRun => "Next run",
            Self::Name => "Name",
            Self::LastRun => "Last run",
        }
    }
}

// ----- input and picks -----

/// What the user can do on the Automations list. A UI sends these through `Intent::Automations`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationsInput {
    SetTab {
        tab: AutomationsTab,
    },
    /// The filter box's text; blank matches every automation.
    SetFilter {
        text: String,
    },
    SetGroupBy {
        group_by: AutomationsGroupBy,
    },
    SetSort {
        sort: AutomationsSort,
    },
    /// Only automations that run in this repository; `None` is any.
    SetRepository {
        repository_id: Option<String>,
    },
    /// Only automations that run this agent (a driver id such as `claude`); `None` is any.
    SetAgent {
        driver: Option<String>,
    },
    /// Only automations an agent made.
    SetMadeByAgent {
        on: bool,
    },
    /// The filter text, repository, agent and "made by an agent" back to their defaults; the tab
    /// stays.
    ClearFilters,
    /// A row's menu: fire it now.
    RunNow {
        automation_id: String,
    },
    /// A row's menu: a disabled copy.
    Duplicate {
        automation_id: String,
    },
    /// A row's menu: ask to delete it (the view shows `delete_confirm`).
    Delete {
        automation_id: String,
    },
    ConfirmDelete,
    CancelDelete,
}

/// What the user picked on the list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AutomationsList {
    pub tab: AutomationsTab,
    pub filter: String,
    pub group_by: AutomationsGroupBy,
    pub sort: AutomationsSort,
    pub repository: Option<RepositoryId>,
    pub agent: Option<String>,
    pub made_by_agent: bool,
}

impl AutomationsList {
    /// Apply a choice; `false` for an input that is not a choice (a row action) or does not parse.
    pub(crate) fn pick(&mut self, input: &AutomationsInput) -> bool {
        match input {
            AutomationsInput::SetTab { tab } => self.tab = *tab,
            AutomationsInput::SetFilter { text } => self.filter.clone_from(text),
            AutomationsInput::SetGroupBy { group_by } => self.group_by = *group_by,
            AutomationsInput::SetSort { sort } => self.sort = *sort,
            AutomationsInput::SetRepository { repository_id } => {
                self.repository = match repository_id.as_deref().map(str::parse) {
                    Some(Ok(id)) => Some(id),
                    Some(Err(_)) => return false,
                    None => None,
                };
            }
            AutomationsInput::SetAgent { driver } => {
                self.agent = driver.clone().filter(|d| !d.trim().is_empty());
            }
            AutomationsInput::SetMadeByAgent { on } => self.made_by_agent = *on,
            AutomationsInput::ClearFilters => {
                *self = Self {
                    tab: self.tab,
                    group_by: self.group_by,
                    sort: self.sort,
                    ..Self::default()
                };
            }
            _ => return false,
        }
        true
    }

    /// Any filter beyond the tab is set.
    pub(crate) fn filtered(&self) -> bool {
        !self.filter.trim().is_empty()
            || self.repository.is_some()
            || self.agent.is_some()
            || self.made_by_agent
    }
}

// ----- views -----

/// A short line in a tone: a row's last-run note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationNoteView {
    pub text: String,
    pub tone: Tone,
}

/// One cell of a row's history strip. A cell with no run (`tone: None`) pads the strip on the
/// left, so the newest run is always the rightmost cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationHistoryCellView {
    /// The run's status ("Completed", "Failed"), or "No run"; the cell's tooltip.
    pub label: String,
    pub tone: Option<Tone>,
}

/// A run of rows under one header.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationGroupView {
    /// `None` when the list is not grouped.
    pub group: Option<AutomationsGroup>,
    /// "Needs you", "Running", "Up next", "Paused"; "Automations" when not grouped.
    pub label: String,
    /// The header is drawn; false when the list is not grouped.
    pub show_header: bool,
    pub tone: Tone,
    pub count: u32,
    pub rows: Vec<AutomationRowView>,
}

/// One entry of the Group menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationsGroupChoiceView {
    pub group_by: AutomationsGroupBy,
    pub label: String,
    pub selected: bool,
}

/// One entry of the Sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationsSortChoiceView {
    pub sort: AutomationsSort,
    pub label: String,
    pub selected: bool,
}

/// Which filter a button sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationsFilterKind {
    Repository,
    Agent,
    MadeByAgent,
}

/// One entry of a filter's menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationsFilterChoiceView {
    pub label: String,
    pub selected: bool,
    pub input: AutomationsInput,
}

/// One of the filter buttons under the tabs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationsFilterView {
    pub kind: AutomationsFilterKind,
    /// "Repository", "Agent", "Made by an agent".
    pub label: String,
    /// What it is set to ("apex", "Claude Code"); `None` while it is off.
    pub value: Option<String>,
    pub active: bool,
    /// A toggle's click (Made by an agent): send it. `None` for a menu filter.
    pub toggle: Option<AutomationsInput>,
    /// A menu filter's entries, "Any …" first; empty for a toggle.
    pub choices: Vec<AutomationsFilterChoiceView>,
}

/// The question a row's Delete asks before it deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationDeleteConfirmView {
    pub automation_id: String,
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

// ----- building -----

/// What the list reads beside the automations: repository and agent names, and the daemon's wake
/// setting for the footer.
pub(crate) struct ListContext<'a> {
    pub catalog: &'a Catalog,
    pub setup: Option<&'a AutomationSetup>,
    /// `None` until the daemon has said.
    pub wake: Option<&'a WakeSetting>,
}

impl ListContext<'_> {
    fn repository_name(&self, id: RepositoryId) -> String {
        self.catalog
            .repository(id)
            .map_or_else(|| "Unknown repository".to_owned(), |r| r.name.clone())
    }

    fn agent_name(&self, driver: &str) -> String {
        self.setup
            .and_then(|s| s.capabilities.iter().find(|c| c.id == driver))
            .map_or_else(|| driver.to_owned(), |c| c.name.clone())
    }
}

/// What a row needs from the screen: whether writes are blocked, and why.
pub(super) struct RowState {
    pub online: bool,
    /// A write for this automation is in flight.
    pub writing: bool,
    /// The in-flight write is the toggle.
    pub toggling: bool,
    /// This app is a paired device, which cannot change a command automation.
    pub remote: bool,
}

pub(super) struct Entry<'a> {
    pub item: &'a AutomationListItem,
    pub group: AutomationsGroup,
    pub repository: String,
    pub agent: String,
}

impl<'a> Entry<'a> {
    pub(super) fn new(item: &'a AutomationListItem, cx: &ListContext<'_>) -> Self {
        let draft = &item.automation.draft;
        Self {
            item,
            group: AutomationsGroup::of(item),
            repository: cx.repository_name(draft.workspace.repository_id()),
            agent: if draft.command().is_some() {
                "Command".to_owned()
            } else {
                cx.agent_name(&draft.driver)
            },
        }
    }

    fn pending(&self) -> bool {
        self.item.automation.approval_state == ApprovalState::Pending
    }

    fn by_agent(&self) -> bool {
        self.item.automation.created_via == AutomationCreatedVia::Mcp
    }

    fn passes(&self, list: &AutomationsList) -> bool {
        let draft = &self.item.automation.draft;
        if list
            .repository
            .is_some_and(|id| draft.workspace.repository_id() != id)
            || list
                .agent
                .as_ref()
                .is_some_and(|d| *d != draft.driver || draft.command().is_some())
            || (list.made_by_agent && !self.by_agent())
        {
            return false;
        }
        let needle = list.filter.trim().to_lowercase();
        needle.is_empty()
            || [
                draft.name.as_str(),
                self.item.description.as_str(),
                self.repository.as_str(),
                self.agent.as_str(),
                draft.command().unwrap_or_default(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(&needle))
    }

    fn next_fire(&self) -> Option<i64> {
        let automation = &self.item.automation;
        automation
            .next_fire_at
            .filter(|_| automation.enabled && !self.pending())
            .map(|t| t.0)
    }

    fn last_run_at(&self) -> Option<i64> {
        self.item.last_run.as_ref().map(|run| {
            run.finished_at
                .or(run.started_at)
                .map_or(run.created_at.0, |t| t.0)
        })
    }

    fn name_key(&self) -> (String, AutomationId) {
        (
            self.item.automation.draft.name.to_lowercase(),
            self.item.automation.id,
        )
    }

    fn compare(&self, other: &Self, sort: AutomationsSort) -> Ordering {
        let first = match sort {
            AutomationsSort::NextRun => {
                // Soonest first, nothing scheduled last.
                let key = |e: &Self| e.next_fire().map_or((1, 0), |at| (0, at));
                key(self).cmp(&key(other))
            }
            AutomationsSort::Name => Ordering::Equal,
            AutomationsSort::LastRun => {
                let key = |e: &Self| {
                    e.last_run_at()
                        .map_or((1, Reverse(0)), |at| (0, Reverse(at)))
                };
                key(self).cmp(&key(other))
            }
        };
        first.then_with(|| self.name_key().cmp(&other.name_key()))
    }

    pub(super) fn row(&self, now: i64, state: &RowState) -> AutomationRowView {
        let automation = &self.item.automation;
        let id = automation.id.to_string();
        let pending = self.pending();
        let block = if !state.online {
            Some(OFFLINE_REASON.to_owned())
        } else if state.writing {
            Some("Saving…".to_owned())
        } else {
            None
        };
        // What a change needs, over what a run needs (plan 735b50a9, C17).
        let change = computer_only(&automation.draft)
            .filter(|_| state.remote)
            .map(str::to_owned)
            .or_else(|| block.clone());
        // A paired device may turn a command off, not on.
        let toggle_block = if automation.enabled {
            block.clone()
        } else {
            change.clone()
        }
        .or_else(|| pending.then(|| APPROVE_FIRST.to_owned()));
        let trigger_label = timing_in(&automation.draft.spec, &self.repository);
        let can_toggle = toggle_block.is_none();
        AutomationRowView {
            meta_label: if automation.draft.spec.watches_items() {
                // The timing names the repository.
                format!("{trigger_label} \u{b7} {}", self.agent)
            } else {
                format!(
                    "{trigger_label} \u{b7} {} \u{b7} {}",
                    self.repository, self.agent
                )
            },
            trigger_label,
            id: id.clone(),
            name: automation.draft.name.clone(),
            next_run_label: if pending {
                AWAITING_APPROVAL.to_owned()
            } else {
                next_run_label(
                    &automation.draft.spec,
                    automation.enabled,
                    automation.next_fire_at.map(|t| t.0),
                    now,
                )
            },
            next_run_ms: automation
                .next_fire_at
                .filter(|_| automation.enabled)
                .map(|t| t.0),
            last_run: self
                .item
                .last_run
                .as_ref()
                .map(|run| last_run_view(run, now)),
            enabled: automation.enabled,
            can_toggle,
            toggle_disabled_reason: toggle_block,
            toggling: state.toggling,
            toggle_locked: pending,
            imported_cron: automation.imported_cron.clone(),
            approval_pending: pending,
            made_by_agent: self.by_agent(),
            group: self.group,
            dot_tone: self.dot_tone(),
            repository_label: self.repository.clone(),
            agent_label: self.agent.clone(),
            check_note: self.check_note(now),
            wait_note: self.item.last_run.as_ref().and_then(wait_note),
            last_run_note: self.note(now),
            history: self.history(),
            toggle_key: can_toggle.then(|| Intent::SetAutomationEnabled {
                automation_id: id.clone(),
                enabled: !automation.enabled,
            }),
            run_now_key: (block.is_none() && !pending).then(|| Intent::Automations {
                input: AutomationsInput::RunNow {
                    automation_id: id.clone(),
                },
            }),
            duplicate_key: change.is_none().then(|| Intent::Automations {
                input: AutomationsInput::Duplicate {
                    automation_id: id.clone(),
                },
            }),
            menu: self.menu(&id, block.as_deref(), change.as_deref(), state),
        }
    }

    fn dot_tone(&self) -> Tone {
        match self.group {
            AutomationsGroup::NeedsYou => match &self.item.last_run {
                Some(run) if !self.pending() && run.status == AutomationRunStatus::Failed => {
                    Tone::Danger
                }
                _ => Tone::Warning,
            },
            AutomationsGroup::Running => match &self.item.last_run {
                Some(run) if wait_note(run).is_some() => Tone::Neutral,
                _ => Tone::Active,
            },
            AutomationsGroup::UpNext => Tone::Success,
            AutomationsGroup::Paused => Tone::Neutral,
        }
    }

    /// "Checks for new issues fail. Last worked 2 h ago: sign in to gh".
    fn check_note(&self, now: i64) -> Option<AutomationNoteView> {
        let item = self.item;
        let watch = item.watch.as_ref().filter(|_| item.automation.enabled)?;
        let error = watch.error.as_ref()?;
        let noun = AutomationItemKind::of(&item.automation.draft.spec)?.noun();
        let worked = watch.succeeded_at.map_or_else(
            || "never worked".to_owned(),
            |at| format!("last worked {}", relative_time(now, at.0)),
        );
        Some(AutomationNoteView {
            text: format!("Checking for new {noun}s fails, {worked}: {error}"),
            tone: if watch.offline {
                Tone::Neutral
            } else {
                Tone::Warning
            },
        })
    }

    /// "Failed 2 h ago: exit code 2", "Running now", "Never run".
    fn note(&self, now: i64) -> AutomationNoteView {
        if self.pending() {
            return AutomationNoteView {
                text: "Made by an agent: approve it to start".to_owned(),
                tone: Tone::Warning,
            };
        }
        let Some(run) = &self.item.last_run else {
            return AutomationNoteView {
                text: "Never run".to_owned(),
                tone: Tone::Neutral,
            };
        };
        let LastRunView {
            status_label,
            when_label,
            reason,
            ..
        } = last_run_view(run, now);
        let text = match run.status {
            AutomationRunStatus::Running => "Running now".to_owned(),
            AutomationRunStatus::Queued => "Queued".to_owned(),
            AutomationRunStatus::Waiting => "Needs an answer".to_owned(),
            AutomationRunStatus::Completed if run.permission_denials > 0 => {
                let calls = match run.permission_denials {
                    1 => "1 tool call".to_owned(),
                    n => format!("{n} tool calls"),
                };
                format!("{calls} blocked {when_label}")
            }
            _ => match reason {
                Some(reason) => format!("{status_label} {when_label}: {reason}"),
                None => format!("{status_label} {when_label}"),
            },
        };
        AutomationNoteView {
            text,
            tone: run_tone(run),
        }
    }

    fn history(&self) -> Vec<AutomationHistoryCellView> {
        let runs = &self.item.recent_runs;
        let shown = &runs[runs.len().saturating_sub(HISTORY_CELLS)..];
        let last = shown.len().checked_sub(1);
        let padding = HISTORY_CELLS - shown.len();
        let empty = AutomationHistoryCellView {
            label: "No run".to_owned(),
            tone: None,
        };
        std::iter::repeat_n(empty, padding)
            .chain(shown.iter().enumerate().map(|(i, status)| {
                // Only the newest run is known in full: a blocked success is a warning.
                let tone = match &self.item.last_run {
                    Some(run) if Some(i) == last && run.status == *status => run_tone(run),
                    _ => run_status_tone(*status),
                };
                AutomationHistoryCellView {
                    label: run_status_label(*status).to_owned(),
                    tone: Some(tone),
                }
            }))
            .collect()
    }

    /// The row's ⋯ menu: the action for its state first, then Run now, Edit, Duplicate, Delete.
    /// `block` stops a write; `change` also stops what alters the automation.
    fn menu(
        &self,
        id: &str,
        block: Option<&str>,
        change: Option<&str>,
        state: &RowState,
    ) -> Vec<ToolbarActionView> {
        let open = Intent::OpenAutomation {
            automation_id: id.to_owned(),
        };
        let chat = self
            .item
            .last_run
            .as_ref()
            .and_then(|run| match (&run.command, run.chat_id) {
                (Some(_), _) => Some(Intent::OpenAutomationRun {
                    automation_id: id.to_owned(),
                    run_id: run.id.to_string(),
                }),
                (None, chat_id) => chat_id.map(|chat_id| Intent::OpenChat {
                    chat_id: Some(chat_id.to_string()),
                }),
            });
        let runs_command = self.item.automation.draft.command().is_some();
        let first = match (self.group, chat) {
            _ if self.pending() => ToolbarActionView::new("Review and approve", open),
            // Its page says what is wrong with the check.
            (AutomationsGroup::NeedsYou, _)
                if !self.item.last_run.as_ref().is_some_and(run_needs_you) =>
            {
                ToolbarActionView::new("Open", open)
            }
            (AutomationsGroup::Running, Some(chat)) => ToolbarActionView::new("Open run", chat),
            (AutomationsGroup::NeedsYou, Some(run)) if runs_command => {
                ToolbarActionView::new("Open run", run)
            }
            (AutomationsGroup::NeedsYou, Some(chat)) => ToolbarActionView::new("Open thread", chat),
            _ => ToolbarActionView::new("Open", open),
        };
        let send = |input| Intent::Automations { input };
        let blocked = |action: ToolbarActionView, reason: Option<&str>| match reason {
            Some(reason) => action.disabled(reason),
            None => action,
        };
        let run_block = block.or_else(|| self.pending().then_some(APPROVE_FIRST));
        vec![
            first,
            blocked(
                ToolbarActionView::new(
                    "Run now",
                    send(AutomationsInput::RunNow {
                        automation_id: id.to_owned(),
                    }),
                ),
                run_block,
            ),
            blocked(
                ToolbarActionView::new(
                    "Edit",
                    Intent::OpenAutomationEditor {
                        automation_id: Some(id.to_owned()),
                    },
                ),
                if state.remote && computer_only(&self.item.automation.draft).is_some() {
                    change
                } else {
                    (!state.online).then_some(OFFLINE_REASON)
                },
            ),
            blocked(
                ToolbarActionView::new(
                    "Duplicate",
                    send(AutomationsInput::Duplicate {
                        automation_id: id.to_owned(),
                    }),
                ),
                change,
            ),
            blocked(
                ToolbarActionView::new(
                    "Delete",
                    send(AutomationsInput::Delete {
                        automation_id: id.to_owned(),
                    }),
                ),
                change,
            ),
        ]
    }
}

/// The entries the list shows under `list`'s filters (the tab aside), in no particular order.
pub(super) fn filtered<'a>(entries: &'a [Entry<'a>], list: &AutomationsList) -> Vec<&'a Entry<'a>> {
    entries.iter().filter(|e| e.passes(list)).collect()
}

/// The tabs, each counting the rows it would show under the current filters.
pub(super) fn tab_views(list: &AutomationsList, shown: &[&Entry<'_>]) -> Vec<UnderlineTabView> {
    AutomationsTab::ALL
        .into_iter()
        .map(|tab| {
            let count = shown.iter().filter(|e| tab.matches(e)).count();
            UnderlineTabView::new(
                tab.label(),
                Some(u32::try_from(count).unwrap_or(u32::MAX)),
                tab == list.tab,
            )
        })
        .collect()
}

/// The groups the list draws: the tab applied, sorted, and grouped when asked.
pub(super) fn groups(
    list: &AutomationsList,
    shown: &[&Entry<'_>],
    row: impl Fn(&Entry<'_>) -> AutomationRowView,
) -> Vec<AutomationGroupView> {
    let mut rows: Vec<&Entry<'_>> = shown
        .iter()
        .copied()
        .filter(|e| list.tab.matches(e))
        .collect();
    rows.sort_by(|a, b| a.compare(b, list.sort));
    if rows.is_empty() {
        return Vec::new();
    }
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    match list.group_by {
        AutomationsGroupBy::None => vec![AutomationGroupView {
            group: None,
            label: "Automations".to_owned(),
            show_header: false,
            tone: Tone::Neutral,
            count: count(rows.len()),
            rows: rows.iter().map(|e| row(e)).collect(),
        }],
        AutomationsGroupBy::Status => AutomationsGroup::ALL
            .into_iter()
            .filter_map(|group| {
                let members: Vec<AutomationRowView> = rows
                    .iter()
                    .filter(|e| e.group == group)
                    .map(|e| row(e))
                    .collect();
                (!members.is_empty()).then(|| AutomationGroupView {
                    group: Some(group),
                    label: group.label().to_owned(),
                    show_header: true,
                    tone: group.tone(),
                    count: count(members.len()),
                    rows: members,
                })
            })
            .collect(),
    }
}

/// Repository, Agent and Made by an agent, with their current values and choices.
pub(super) fn filter_views(
    list: &AutomationsList,
    entries: &[Entry<'_>],
) -> Vec<AutomationsFilterView> {
    let mut repositories: Vec<(String, RepositoryId)> = entries
        .iter()
        .map(|e| {
            (
                e.repository.clone(),
                e.item.automation.draft.workspace.repository_id(),
            )
        })
        .collect();
    repositories.sort_by_key(|(name, id)| (name.to_lowercase(), *id));
    repositories.dedup_by_key(|(_, id)| *id);
    let mut agents: Vec<(String, String)> = entries
        .iter()
        .filter(|e| e.item.automation.draft.command().is_none())
        .map(|e| (e.agent.clone(), e.item.automation.draft.driver.clone()))
        .collect();
    agents.sort_by_key(|(name, driver)| (name.to_lowercase(), driver.clone()));
    agents.dedup_by(|a, b| a.1 == b.1);

    let repository_value = list.repository.map(|id| {
        repositories
            .iter()
            .find(|(_, r)| *r == id)
            .map_or_else(|| "Unknown repository".to_owned(), |(name, _)| name.clone())
    });
    let mut repository_choices = vec![AutomationsFilterChoiceView {
        label: "Any repository".to_owned(),
        selected: list.repository.is_none(),
        input: AutomationsInput::SetRepository {
            repository_id: None,
        },
    }];
    repository_choices.extend(
        repositories
            .iter()
            .map(|(name, id)| AutomationsFilterChoiceView {
                label: name.clone(),
                selected: list.repository == Some(*id),
                input: AutomationsInput::SetRepository {
                    repository_id: Some(id.to_string()),
                },
            }),
    );

    let agent_value = list.agent.as_ref().map(|driver| {
        agents
            .iter()
            .find(|(_, d)| d == driver)
            .map_or_else(|| driver.clone(), |(name, _)| name.clone())
    });
    let mut agent_choices = vec![AutomationsFilterChoiceView {
        label: "Any agent".to_owned(),
        selected: list.agent.is_none(),
        input: AutomationsInput::SetAgent { driver: None },
    }];
    agent_choices.extend(
        agents
            .iter()
            .map(|(name, driver)| AutomationsFilterChoiceView {
                label: name.clone(),
                selected: list.agent.as_ref() == Some(driver),
                input: AutomationsInput::SetAgent {
                    driver: Some(driver.clone()),
                },
            }),
    );

    vec![
        AutomationsFilterView {
            kind: AutomationsFilterKind::Repository,
            label: "Repository".to_owned(),
            active: repository_value.is_some(),
            value: repository_value,
            toggle: None,
            choices: repository_choices,
        },
        AutomationsFilterView {
            kind: AutomationsFilterKind::Agent,
            label: "Agent".to_owned(),
            active: agent_value.is_some(),
            value: agent_value,
            toggle: None,
            choices: agent_choices,
        },
        AutomationsFilterView {
            kind: AutomationsFilterKind::MadeByAgent,
            label: "Made by an agent".to_owned(),
            value: None,
            active: list.made_by_agent,
            toggle: Some(AutomationsInput::SetMadeByAgent {
                on: !list.made_by_agent,
            }),
            choices: Vec::new(),
        },
    ]
}

/// The title bar: "Automations", the Group and Sort menus, and New automation.
pub(super) fn toolbar(list: &AutomationsList, online: bool) -> RouteToolbarView {
    let send = |input| Intent::Automations { input };
    let menu = |label: String, entries: Vec<ToolbarActionView>| ToolbarMenuView {
        label,
        tone: Tone::Neutral,
        disabled_reason: None,
        entries,
    };
    let mut new_automation = ToolbarActionView::new(
        "New automation",
        Intent::OpenAutomationEditor {
            automation_id: None,
        },
    );
    if !online {
        new_automation = new_automation.disabled(OFFLINE_REASON);
    }
    RouteToolbarView {
        breadcrumb: Some(BreadcrumbView::new(Vec::new(), "Automations")),
        menus: vec![
            menu(
                format!("Group: {}", list.group_by.label()),
                AutomationsGroupBy::ALL
                    .into_iter()
                    .map(|group_by| {
                        ToolbarActionView::new(
                            group_by.label(),
                            send(AutomationsInput::SetGroupBy { group_by }),
                        )
                    })
                    .collect(),
            ),
            menu(
                format!("Sort: {}", list.sort.label()),
                AutomationsSort::ALL
                    .into_iter()
                    .map(|sort| {
                        ToolbarActionView::new(
                            sort.label(),
                            send(AutomationsInput::SetSort { sort }),
                        )
                    })
                    .collect(),
            ),
        ],
        primary: Some(PrimaryActionView::new(new_automation)),
        ..RouteToolbarView::default()
    }
}

pub(super) fn group_choices(list: &AutomationsList) -> Vec<AutomationsGroupChoiceView> {
    AutomationsGroupBy::ALL
        .into_iter()
        .map(|group_by| AutomationsGroupChoiceView {
            group_by,
            label: group_by.label().to_owned(),
            selected: group_by == list.group_by,
        })
        .collect()
}

pub(super) fn sort_choices(list: &AutomationsList) -> Vec<AutomationsSortChoiceView> {
    AutomationsSort::ALL
        .into_iter()
        .map(|sort| AutomationsSortChoiceView {
            sort,
            label: sort.label().to_owned(),
            selected: sort == list.sort,
        })
        .collect()
}

/// The footer's line: runs happen on this Mac, and when it next wakes for one.
pub(super) fn footer_note(wake: Option<&WakeSetting>, now: i64) -> String {
    const HERE: &str = "Runs happen on this Mac";
    match wake {
        Some(w) if w.supported && w.enabled && w.error.is_none() => match w.next_wake_at {
            Some(at) => format!(
                "{HERE}. It wakes for the next one {}.",
                relative_time(now, at.0)
            ),
            None => format!("{HERE}. It wakes for each one; none is coming up."),
        },
        Some(w) if w.supported && w.enabled => {
            format!("{HERE}, only while it is awake: it could not set a wake.")
        }
        _ => format!("{HERE}, only while it is awake."),
    }
}

/// The footer's link to the wake setting.
pub(super) fn footer_link() -> ToolbarActionView {
    ToolbarActionView::new(
        "Wake settings",
        Intent::OpenSettingsPage {
            page: SettingsPage::General,
        },
    )
}

/// The key strip under the list: the keys every list has.
pub(super) fn key_hints() -> Vec<ProjectKeyHintView> {
    vec![
        ProjectKeyHintView::new("J K", "move"),
        ProjectKeyHintView::new("\u{21b5}", "open"),
        ProjectKeyHintView::new("E", "enable or pause"),
        ProjectKeyHintView::new("R", "run now"),
        ProjectKeyHintView::new("D", "duplicate"),
        ProjectKeyHintView::new("N", "new automation"),
        ProjectKeyHintView::new("/", "filter"),
    ]
}

// ----- empty states -----

/// Which empty state the list shows in place of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationsEmptyKind {
    /// No automation exists yet (artboard 4): the clock icon on the heading's line, New automation and
    /// the examples.
    FirstRun,
    /// Automations exist but the filters hide them all: names the filters, offers Clear filters.
    NoMatch,
    /// Automations exist but this tab has none, with no filter set.
    EmptyTab,
    /// The first load is on its way.
    Loading,
    /// Not connected, and nothing loaded yet.
    Offline,
}

/// One of the first-run screen's examples: picking it opens the editor prefilled (`action`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationExampleView {
    /// "Morning briefing".
    pub title: String,
    /// "Weekdays at 09:00".
    pub timing_label: String,
    /// "What changed since yesterday, and what needs you today".
    pub summary: String,
    /// `Intent::OpenAutomationExample`; disabled offline.
    pub action: ToolbarActionView,
}

/// What the list shows in place of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationsEmptyView {
    pub kind: AutomationsEmptyKind,
    /// "No automations yet", "Nothing matches these filters".
    pub title: String,
    /// The line under the title; may be empty.
    pub message: String,
    /// The buttons under the message, the first one primary: New automation, or Clear filters.
    pub actions: Vec<ToolbarActionView>,
    /// "Start from an example"; empty when there are no examples.
    pub examples_title: String,
    pub examples: Vec<AutomationExampleView>,
}

impl AutomationsEmptyView {
    fn plain(kind: AutomationsEmptyKind, title: impl Into<String>) -> Self {
        Self {
            kind,
            title: title.into(),
            message: String::new(),
            actions: Vec::new(),
            examples_title: String::new(),
            examples: Vec::new(),
        }
    }
}

/// The first-run screen: no automation exists yet.
pub(super) fn first_run(online: bool) -> AutomationsEmptyView {
    let gate = |action: ToolbarActionView| {
        if online {
            action
        } else {
            action.disabled(OFFLINE_REASON)
        }
    };
    AutomationsEmptyView {
        kind: AutomationsEmptyKind::FirstRun,
        title: "No automations yet".to_owned(),
        message: "An automation runs a prompt on a clock: every weekday morning, every few hours, \
                  or once at a set time. Each run starts an agent in its own thread, on this Mac, \
                  and you read what it did when you are back."
            .to_owned(),
        actions: vec![gate(ToolbarActionView::new(
            "New automation",
            Intent::OpenAutomationEditor {
                automation_id: None,
            },
        ))],
        examples_title: "Start from an example".to_owned(),
        examples: AutomationExample::ALL
            .into_iter()
            .map(|example| AutomationExampleView {
                title: example.name().to_owned(),
                timing_label: describe(&example.spec()),
                summary: example.summary().to_owned(),
                action: gate(ToolbarActionView::new(
                    format!("Start from \u{201c}{}\u{201d}", example.name()),
                    Intent::OpenAutomationExample { example },
                )),
            })
            .collect(),
    }
}

/// What the list says in place of rows when automations exist but none is shown: with a filter
/// set, which filters are in the way and Clear filters; else that the tab is empty.
pub(super) fn filtered_empty(list: &AutomationsList, cx: &ListContext<'_>) -> AutomationsEmptyView {
    if !list.filtered() {
        return AutomationsEmptyView::plain(
            AutomationsEmptyKind::EmptyTab,
            list.tab.empty_message(),
        );
    }
    let mut parts = Vec::new();
    let text = list.filter.trim();
    if !text.is_empty() {
        parts.push(format!("the text \u{201c}{text}\u{201d}"));
    }
    if let Some(id) = list.repository {
        parts.push(format!("the repository {}", cx.repository_name(id)));
    }
    if let Some(driver) = &list.agent {
        parts.push(format!("the agent {}", cx.agent_name(driver)));
    }
    if list.made_by_agent {
        parts.push("made by an agent".to_owned());
    }
    let which = match list.tab {
        AutomationsTab::All => "No automation",
        AutomationsTab::NeedsYou => "No automation that needs you",
        AutomationsTab::Enabled => "No enabled automation",
        AutomationsTab::Paused => "No paused automation",
    };
    let joined = match parts.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    AutomationsEmptyView {
        message: format!("{which} matches {joined}."),
        actions: vec![ToolbarActionView::new(
            "Clear filters",
            Intent::Automations {
                input: AutomationsInput::ClearFilters,
            },
        )],
        ..AutomationsEmptyView::plain(
            AutomationsEmptyKind::NoMatch,
            "Nothing matches these filters",
        )
    }
}

/// The list before anything has loaded.
pub(super) fn waiting(online: bool) -> AutomationsEmptyView {
    if online {
        AutomationsEmptyView::plain(AutomationsEmptyKind::Loading, "Loading automations…")
    } else {
        AutomationsEmptyView {
            message: "Automations live in the daemon on this Mac.".to_owned(),
            ..AutomationsEmptyView::plain(
                AutomationsEmptyKind::Offline,
                "Connect to the daemon to see your automations.",
            )
        }
    }
}
