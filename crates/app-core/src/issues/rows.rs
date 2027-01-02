//! The list's rows: the keyboard's focus, the changes made from a row (shown at once, put back
//! with an error toast and Retry when the tracker refuses) and the pieces of the list's chrome
//! that depend on them: the filter buttons, the key strip, the title bar and the footer note.

use ot_client::domain::{IssueFilter, IssuePriority, IssueSort, IssueState, IssueTransition};

use super::pickers::Previous;
use super::{
    ASSIGNEE_ME, Gate, IssueFilterButtonView, IssueFilterKind, IssueGroupBy, IssueKeyHintView,
    IssuePickerKind, IssueSummary, IssueWrite, IssuesInput, IssuesScreen, parse_filter, rank_label,
    sort_label,
};
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarMenuView, ToolbarStatusView,
};
use crate::stepper::StepperView;
use crate::toasts::{RetryTarget, Toast};
use crate::{Intent, Tab};
use ot_client::domain::RepositoryId;

/// Which field of a row a change touches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowKind {
    Status,
    Assignees,
    Labels,
    Priority,
}

impl RowKind {
    /// The row field an issue write changes, if it is one a row can make.
    pub(super) const fn of(write: &IssueWrite) -> Option<Self> {
        match write {
            IssueWrite::SetAssignees { .. } => Some(Self::Assignees),
            IssueWrite::SetLabels { .. } => Some(Self::Labels),
            IssueWrite::SetPriority { .. } => Some(Self::Priority),
            _ => None,
        }
    }

    const fn of_picker(kind: IssuePickerKind) -> Option<Self> {
        match kind {
            IssuePickerKind::RowStatus => Some(Self::Status),
            IssuePickerKind::RowAssignees => Some(Self::Assignees),
            IssuePickerKind::RowLabels => Some(Self::Labels),
            IssuePickerKind::RowPriority => Some(Self::Priority),
            _ => None,
        }
    }
}

/// A change shown before the tracker answered.
#[derive(Debug)]
pub(super) struct RowUndo {
    repository_id: RepositoryId,
    key: String,
    kind: RowKind,
    previous: Previous,
    /// What Retry sends after the change was refused.
    retry: IssuesInput,
}

/// The moves the status picker offers for the row it was opened on.
#[derive(Debug)]
pub(super) struct RowMoves {
    pub(super) token: u64,
    pub(super) key: String,
    pub(super) loading: bool,
    pub(super) moves: Vec<IssueTransition>,
}

impl IssuesScreen {
    // ----- focus -----

    /// Whether `key` is a row of the shown list.
    pub(super) fn focus_key(&self, key: &str) -> bool {
        self.list
            .as_ref()
            .is_some_and(|l| l.issues.iter().any(|i| i.key == key))
    }

    /// The keyboard's row.
    #[must_use]
    pub fn focused_key(&self) -> Option<String> {
        self.focus.clone().filter(|key| self.focus_key(key))
    }

    /// The rows' keys in the order J and K walk them.
    fn ordered_keys(&self) -> Vec<String> {
        self.groups()
            .into_iter()
            .flat_map(|group| group.rows)
            .map(|row| row.key)
            .collect()
    }

    /// Keep the focus on a row that is there: else the first one.
    pub(super) fn ensure_focus(&mut self) {
        if self.focused_key().is_some() {
            return;
        }
        self.focus = self.ordered_keys().into_iter().next();
    }

    /// J (`next`) and K: step along the rows with the shared stepper, wrapping at both ends.
    pub(super) fn step_focus(&mut self, next: bool) -> Vec<Effect> {
        let keys = self.ordered_keys();
        let at = self
            .focused_key()
            .and_then(|focus| keys.iter().position(|k| *k == focus));
        let to = match at {
            Some(at) => StepperView::around(&keys, at, "K", "J").and_then(|stepper| {
                if next {
                    stepper.next_id
                } else {
                    stepper.prev_id
                }
            }),
            None if next => keys.first().cloned(),
            None => keys.last().cloned(),
        };
        if to.is_some() {
            self.focus = to;
        }
        Vec::new()
    }

    /// Start a thread for the focused row: its token, or `None` while offline or one is starting.
    pub(crate) fn start_row_link(&mut self) -> Option<u64> {
        if !self.online || self.row_link.is_some() {
            return None;
        }
        let token = super::token_after(&mut self.next_token);
        self.row_link = Some(token);
        Some(token)
    }

    // ----- changes made from a row -----

    fn row(&self, key: &str) -> Option<&IssueSummary> {
        self.list.as_ref()?.issues.iter().find(|i| i.key == key)
    }

    /// Whether the row's picker (or write) is on offer: left out when the tracker or viewer rules
    /// it out, disabled with a reason while a write cannot be made.
    pub(super) fn row_access(&self, kind: IssuePickerKind, key: &str) -> Gate {
        if self.repository.is_none() || self.row(key).is_none() {
            return Gate::Hidden;
        }
        let Some((caps, perms)) = self.repo_caps() else {
            return Gate::Hidden;
        };
        let allowed = match kind {
            IssuePickerKind::RowStatus => true,
            IssuePickerKind::RowAssignees => {
                caps.set_assignees && perms.is_none_or(|p| p.can_set_assignees)
            }
            IssuePickerKind::RowLabels => caps.set_labels && perms.is_none_or(|p| p.can_set_labels),
            IssuePickerKind::RowPriority => caps.set_priority,
            _ => false,
        };
        if !allowed {
            return Gate::Hidden;
        }
        let kind = RowKind::of_picker(kind);
        if !self.online {
            Gate::Disabled(OFFLINE_REASON)
        } else if self
            .row_undo
            .iter()
            .any(|u| u.key == key && Some(u.kind) == kind)
        {
            Gate::Disabled("Another change is being made")
        } else {
            Gate::Enabled
        }
    }

    /// Read the moves the status picker offers for `key`.
    pub(super) fn load_row_moves(&mut self, key: &str) -> Vec<Effect> {
        let Some(repository_id) = self.repository else {
            return Vec::new();
        };
        let token = super::token_after(&mut self.next_token);
        let kept = self
            .row_moves
            .take()
            .filter(|m| m.key == key)
            .map(|m| m.moves)
            .unwrap_or_default();
        self.row_moves = Some(RowMoves {
            token,
            key: key.to_owned(),
            loading: self.online,
            moves: kept,
        });
        if !self.online {
            return Vec::new();
        }
        vec![Effect::LoadIssueTransitions {
            token,
            repository_id,
            key: key.to_owned(),
        }]
    }

    pub(super) fn row_moves_loaded(
        &mut self,
        result: Result<Vec<IssueTransition>, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(moves) = self.row_moves.as_mut() else {
            return Vec::new();
        };
        moves.loading = false;
        match result {
            Ok(list) => {
                moves.moves = list;
                Vec::new()
            }
            Err(failure) => Toast::action_failed("Could not read the issue's moves", &failure),
        }
    }

    /// The moves of the row the status picker is on.
    pub(super) fn row_moves_for(&self, key: &str) -> (&[IssueTransition], bool) {
        self.row_moves
            .as_ref()
            .filter(|m| m.key == key)
            .map_or((&[], false), |m| (m.moves.as_slice(), m.loading))
    }

    fn start_row_change(
        &mut self,
        key: &str,
        kind: RowKind,
        previous: Previous,
        retry: IssuesInput,
    ) -> Option<RepositoryId> {
        let repository_id = self.repository?;
        self.row_undo.push(RowUndo {
            repository_id,
            key: key.to_owned(),
            kind,
            previous,
            retry,
        });
        Some(repository_id)
    }

    /// Replace a row's assignees: shown at once, sent as one write, put back if refused.
    pub(super) fn set_row_assignees(&mut self, key: &str, ids: Vec<String>) -> Vec<Effect> {
        if self.row_access(IssuePickerKind::RowAssignees, key) != Gate::Enabled {
            return Vec::new();
        }
        let Some(previous) = self.row(key).map(|r| r.assignees.clone()) else {
            return Vec::new();
        };
        let Some(repository_id) = self.start_row_change(
            key,
            RowKind::Assignees,
            Previous::Assignees(previous),
            IssuesInput::SetRowAssignees {
                key: key.to_owned(),
                assignees: ids.clone(),
            },
        ) else {
            return Vec::new();
        };
        let users = self.users_named(repository_id, &ids);
        self.change_summary(repository_id, key, |s| s.assignees.clone_from(&users));
        vec![Effect::WriteIssue {
            repository_id,
            key: key.to_owned(),
            write: IssueWrite::SetAssignees { assignees: ids },
        }]
    }

    pub(super) fn set_row_labels(&mut self, key: &str, names: Vec<String>) -> Vec<Effect> {
        if self.row_access(IssuePickerKind::RowLabels, key) != Gate::Enabled {
            return Vec::new();
        }
        let Some(previous) = self.row(key).map(|r| r.labels.clone()) else {
            return Vec::new();
        };
        let Some(repository_id) = self.start_row_change(
            key,
            RowKind::Labels,
            Previous::Labels(previous),
            IssuesInput::SetRowLabels {
                key: key.to_owned(),
                labels: names.clone(),
            },
        ) else {
            return Vec::new();
        };
        let labels = self.labels_named(repository_id, &names);
        self.change_summary(repository_id, key, |s| s.labels.clone_from(&labels));
        vec![Effect::WriteIssue {
            repository_id,
            key: key.to_owned(),
            write: IssueWrite::SetLabels { labels: names },
        }]
    }

    pub(super) fn set_row_priority(
        &mut self,
        key: &str,
        priority_id: Option<String>,
    ) -> Vec<Effect> {
        if self.row_access(IssuePickerKind::RowPriority, key) != Gate::Enabled {
            return Vec::new();
        }
        let Some(repository_id) = self.repository else {
            return Vec::new();
        };
        let chosen: Option<IssuePriority> = match &priority_id {
            Some(id) => match self
                .kept
                .priorities(repository_id)
                .iter()
                .find(|p| p.id == *id)
            {
                Some(priority) => Some(priority.clone()),
                None => return Vec::new(),
            },
            None => None,
        };
        let Some(previous) = self.row(key).map(|r| r.priority.clone()) else {
            return Vec::new();
        };
        if self
            .start_row_change(
                key,
                RowKind::Priority,
                Previous::Priority(previous),
                IssuesInput::SetRowPriority {
                    key: key.to_owned(),
                    priority_id: priority_id.clone(),
                },
            )
            .is_none()
        {
            return Vec::new();
        }
        self.change_summary(repository_id, key, |s| s.priority.clone_from(&chosen));
        vec![Effect::WriteIssue {
            repository_id,
            key: key.to_owned(),
            write: IssueWrite::SetPriority { priority_id },
        }]
    }

    /// Move a row to the state a transition leads to.
    pub(super) fn set_row_status(&mut self, key: &str, transition_id: &str) -> Vec<Effect> {
        if self.row_access(IssuePickerKind::RowStatus, key) != Gate::Enabled {
            return Vec::new();
        }
        let (moves, _) = self.row_moves_for(key);
        let Some(transition) = moves.iter().find(|t| t.id == transition_id).cloned() else {
            return Vec::new();
        };
        let Some(previous) = self.row(key).map(|r| r.state.clone()) else {
            return Vec::new();
        };
        let Some(repository_id) = self.start_row_change(
            key,
            RowKind::Status,
            Previous::State(previous),
            IssuesInput::SetRowStatus {
                key: key.to_owned(),
                transition_id: transition_id.to_owned(),
            },
        ) else {
            return Vec::new();
        };
        let to: IssueState = transition.to.clone();
        self.change_summary(repository_id, key, |s| s.state.clone_from(&to));
        vec![Effect::TransitionIssue {
            repository_id,
            key: key.to_owned(),
            transition: transition.id,
            reason: None,
            duplicate_of: None,
        }]
    }

    /// The tracker took a row's change: nothing to put back.
    pub(super) fn row_settled(&mut self, repository_id: RepositoryId, key: &str, kind: RowKind) {
        self.row_undo
            .retain(|u| !(u.repository_id == repository_id && u.key == key && u.kind == kind));
    }

    /// The tracker refused a row's change: put the row back and raise an error toast with Retry.
    /// `None` when the change was not made from a row.
    pub(super) fn row_refused(
        &mut self,
        repository_id: RepositoryId,
        key: &str,
        kind: RowKind,
        title: &str,
        failure: &ClientFailure,
    ) -> Option<Vec<Effect>> {
        let at = self
            .row_undo
            .iter()
            .position(|u| u.repository_id == repository_id && u.key == key && u.kind == kind)?;
        let undo = self.row_undo.remove(at);
        self.undo(repository_id, key, undo.previous);
        Some(Toast::action_failed_retry(
            title,
            failure,
            Intent::Issues { input: undo.retry },
            RetryTarget::Issues(repository_id),
        ))
    }

    // ----- the list's chrome -----

    /// Assignee, Label, Priority and Has a thread, each with what it is set to.
    pub(super) fn filter_buttons(&self) -> Vec<IssueFilterButtonView> {
        let filter = self.filter();
        let parsed = parse_filter(&self.query);
        let mut buttons = Vec::new();
        let mut picker = |kind: IssuePickerKind, filter_kind, value: Option<String>| {
            if let Some(control) = self.control(kind) {
                buttons.push(IssueFilterButtonView {
                    kind: filter_kind,
                    label: control.label.clone(),
                    active: value.is_some(),
                    value,
                    input: IssuesInput::OpenPicker { kind },
                    disabled_reason: control.disabled_reason,
                });
            }
        };
        let person = parsed.assignee.clone().or_else(|| {
            (self.assignee_mode == super::IssueAssigneeMode::Someone && !self.assignee.is_empty())
                .then(|| self.assignee.clone())
        });
        picker(
            IssuePickerKind::FilterAssignee,
            IssueFilterKind::Assignee,
            person.map(|p| if p == ASSIGNEE_ME { "Me".to_owned() } else { p }),
        );
        picker(
            IssuePickerKind::FilterLabels,
            IssueFilterKind::Label,
            (!filter.labels.is_empty()).then(|| filter.labels.join(", ")),
        );
        picker(
            IssuePickerKind::FilterPriority,
            IssueFilterKind::Priority,
            filter.priority.map(|rank| rank_label(rank).to_owned()),
        );
        if self.repository.is_some() && self.unavailable.is_none() {
            let active = self.has_thread == Some(true);
            buttons.push(IssueFilterButtonView {
                kind: IssueFilterKind::HasThread,
                label: "Has a thread".to_owned(),
                value: active.then(|| "Yes".to_owned()),
                active,
                input: IssuesInput::SetHasThread {
                    value: (!active).then_some(true),
                },
                disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            });
        }
        buttons
    }

    /// The shortcuts of the list, for the strip under it.
    pub(super) fn key_strip(&self) -> Vec<IssueKeyHintView> {
        let mut strip = vec![
            IssueKeyHintView::new("J K", "move"),
            IssueKeyHintView::new("\u{21b5}", "open"),
            IssueKeyHintView::new("S", "status"),
            IssueKeyHintView::new("A", "assignee"),
            IssueKeyHintView::new("L", "labels"),
        ];
        if self.repo_caps().is_some_and(|(caps, _)| caps.set_priority) {
            strip.push(IssueKeyHintView::new("P", "priority"));
        }
        strip.push(IssueKeyHintView::new("T", "start a thread"));
        strip
    }

    /// "Showing the 50 most recently updated", when the listing stopped at its limit.
    pub(super) fn footer_label(&self, filter: &IssueFilter) -> Option<String> {
        let shown = self.list.as_ref()?.issues.len();
        if shown == 0 || shown < filter.capped_limit() {
            return None;
        }
        let order = match filter.sort {
            IssueSort::Updated => "most recently updated",
            IssueSort::Created => "newest",
            IssueSort::Priority => "most urgent",
        };
        Some(format!("Showing the {shown} {order}"))
    }

    /// The title bar: the way back to Issues, Group and Sort, how fresh the rows are, New issue.
    pub(super) fn toolbar(
        &self,
        repository_name: &str,
        create_disabled: Option<&'static str>,
    ) -> RouteToolbarView {
        let send = |input| Intent::Issues { input };
        let menu = |label: String, entries: Vec<ToolbarActionView>| ToolbarMenuView {
            label,
            tone: Tone::Neutral,
            disabled_reason: None,
            entries,
        };
        let mut new_issue = ToolbarActionView::new("New issue", send(IssuesInput::StartNewIssue));
        if let Some(reason) = create_disabled {
            new_issue = new_issue.disabled(reason);
        } else if self.new_issue.is_some() {
            new_issue = new_issue.disabled("Finish the new issue first");
        }
        RouteToolbarView {
            breadcrumb: Some(BreadcrumbView::new(
                vec![CrumbView::new(
                    "Issues",
                    Intent::OpenTab { tab: Tab::Issues },
                )],
                repository_name,
            )),
            menus: vec![
                menu(
                    format!("Group: {}", self.group_by.label()),
                    IssueGroupBy::ALL
                        .into_iter()
                        .map(|group| {
                            ToolbarActionView::new(
                                group.label(),
                                send(IssuesInput::SetGroupBy { group }),
                            )
                        })
                        .collect(),
                ),
                menu(
                    format!("Sort: {}", sort_label(self.sort)),
                    super::list::SORTS
                        .into_iter()
                        .map(|(sort, label)| {
                            ToolbarActionView::new(label, send(IssuesInput::SetSort { sort }))
                        })
                        .collect(),
                ),
            ],
            primary: Some(PrimaryActionView::new(new_issue)),
            status: self.synced_at.map(|at| ToolbarStatusView {
                label: format!(
                    "Synced {}",
                    crate::automations::relative_time(self.clock.now_ms(), at)
                ),
                tone: Tone::Neutral,
                details: None,
            }),
            ..RouteToolbarView::default()
        }
    }
}
