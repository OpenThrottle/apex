//! The thread screen's chrome (plan on the threads UX round): what surrounds the transcript.
//!
//! * the **toolbar**, a [`RouteToolbarView`]: a "Threads / title" breadcrumb, the status pill
//!   (`Working · 4m`, `Needs you · 18m`, `Done`), Changes with its diff stat, Terminal, Open
//!   worktree, Stop while a turn runs, and a more menu with the session actions;
//! * the **properties column** ([`ThreadPropertiesView`]), which replaced the session drawer's
//!   top: Status, Project, Agent, Access, Context, Started and the branch with Copy branch, then
//!   the OpenThrottle work (plan, pull requests), the changed files and the keys;
//! * whether the **strip** of repositories and linked issues shows ([`strip_visible`]).
//!
//! Everything arrives decided: the UIs draw labels, tones and the intents each control sends.

use ot_client::domain::{ChatPullRequest, ChatRule, ChatSecretFile};

use crate::PropertyRowView;
use crate::chat_changes::{ChangesInput, ChangesView};
use crate::chat_list::RowAction;
use crate::common::Tone;
use crate::conversation::{ActivityVisibility, WakeOnPrView};
use crate::dev_servers::DevServerRowView;
use crate::drawer::{ContextView, SessionView};
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarMenuView, ToolbarStatusView,
};
use crate::session_commands::SessionActionView;
use crate::thread_details::{ThreadDetails, ThreadDetailsMenuView};
use crate::thread_repositories::{ThreadRepositoriesInput, ThreadRepositoriesView};
use crate::{Intent, Tab};

/// Files the properties column lists before it points at the changes panel for the rest.
pub const CHANGED_FILES_SHOWN: usize = 8;

/// Where a thread stands, as the toolbar's pill and the Status row say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadStatus {
    /// A turn is running and needs nothing; `since_ms` is when it started.
    Working {
        since_ms: i64,
    },
    /// A prompt or question waits on the user, since `since_ms` when known.
    NeedsYou {
        since_ms: Option<i64>,
    },
    /// The latest turn finished.
    Done,
    /// The latest turn failed or was lost.
    Failed,
    /// The latest turn was stopped.
    Stopped,
    Archived,
}

/// The status, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadStatusView {
    /// "Working", "Needs you", "Done", "Failed", "Stopped" or "Archived": the Status row.
    pub label: String,
    /// The pill's text: the label, then how long it has been so ("Working · 4m").
    pub pill: String,
    pub tone: Tone,
}

impl ThreadStatus {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Working { .. } => "Working",
            Self::NeedsYou { .. } => "Needs you",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
            Self::Archived => "Archived",
        }
    }

    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::Working { .. } => Tone::Active,
            Self::NeedsYou { .. } => Tone::Warning,
            Self::Done => Tone::Success,
            Self::Failed => Tone::Danger,
            Self::Stopped | Self::Archived => Tone::Neutral,
        }
    }

    /// The view as of `now_ms`.
    #[must_use]
    pub fn view(self, now_ms: i64) -> ThreadStatusView {
        let since = match self {
            Self::Working { since_ms } => Some(since_ms),
            Self::NeedsYou { since_ms } => since_ms,
            _ => None,
        };
        let label = self.label();
        ThreadStatusView {
            label: label.to_owned(),
            pill: match since {
                Some(since) => {
                    format!("{label} · {}", short_duration(now_ms.saturating_sub(since)))
                }
                None => label.to_owned(),
            },
            tone: self.tone(),
        }
    }
}

/// A span as the pill writes it: "45s", "4m", "1h 5m".
#[must_use]
pub fn short_duration(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => match secs % 3600 / 60 {
            0 => format!("{}h", secs / 3600),
            minutes => format!("{}h {minutes}m", secs / 3600),
        },
    }
}

/// What the toolbar needs of the thread.
#[derive(Debug)]
pub struct ToolbarInput<'a> {
    pub title: &'a str,
    /// The thread has started; a new thread has only its breadcrumb.
    pub chat_id: Option<&'a str>,
    pub status: Option<&'a ThreadStatusView>,
    pub changes: &'a ChangesView,
    /// The thread's pull requests, oldest first: the primary action opens one.
    pub pull_requests: &'a [ChatPullRequest],
    /// Terminals running now: the badge on Terminal.
    pub terminals_running: u32,
    /// A turn is running (or stopping): Stop shows.
    pub stop_visible: bool,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<&'a str>,
    /// Why Open worktree cannot open one; none when it can.
    pub worktree_block: Option<&'a str>,
    pub session_actions: &'a [SessionActionView],
    pub repositories: &'a ThreadRepositoriesView,
    pub archived: bool,
    /// Regenerate title can run: a turn has finished and the daemon is reachable.
    pub can_regenerate_title: bool,
    /// A new title is being written.
    pub regenerating_title: bool,
    /// Offer "Continue on another machine…": an idle thread and a linked machine.
    pub can_continue_on: bool,
    /// How much of a turn's work threads show: the view menu's choice.
    pub visibility: ActivityVisibility,
}

/// The thread's view menu: how much of each turn's work shows.
fn view_menu(current: ActivityVisibility) -> ToolbarMenuView {
    ToolbarMenuView {
        // A longer label crowds the title out; the menu checks the current choice.
        label: "View".to_owned(),
        tone: Tone::Neutral,
        disabled_reason: None,
        entries: ActivityVisibility::ALL
            .into_iter()
            .map(|visibility| {
                ToolbarActionView::new(
                    visibility.label(),
                    Intent::SetActivityVisibility { visibility },
                )
                .with_checked(visibility == current)
            })
            .collect(),
    }
}

/// The thread's title-bar toolbar.
#[must_use]
pub fn toolbar(input: &ToolbarInput<'_>) -> RouteToolbarView {
    let breadcrumb = BreadcrumbView::new(
        vec![CrumbView::new(
            "Threads",
            Intent::OpenTab { tab: Tab::Chats },
        )],
        input.title,
    );
    let Some(chat_id) = input.chat_id else {
        return RouteToolbarView {
            breadcrumb: Some(breadcrumb),
            ..RouteToolbarView::default()
        };
    };
    let changes = input.changes;
    let mut diff = ToolbarActionView::new(
        "Changes",
        Intent::Changes {
            input: ChangesInput::SetOpen {
                open: !changes.open,
            },
        },
    );
    if changes.additions > 0 || changes.deletions > 0 {
        diff = diff.with_stat(changes.additions, changes.deletions);
    }
    let mut terminal = ToolbarActionView::new("Terminal", Intent::ToggleTerminalPanel);
    if input.terminals_running > 0 {
        terminal = terminal.with_count(input.terminals_running);
    }
    let mut worktree = ToolbarActionView::new("Open worktree", Intent::OpenThreadWorktree);
    if let Some(reason) = input.worktree_block {
        worktree = worktree.disabled(reason);
    }
    // Stop while a turn runs; otherwise Open pull request N when the thread has one.
    let primary = if input.stop_visible {
        let mut stop = ToolbarActionView::new("Stop", Intent::StopChat);
        if !input.can_stop {
            stop = stop.disabled(input.stop_disabled_reason.unwrap_or("Stopping…"));
        }
        Some(PrimaryActionView::new(stop))
    } else {
        pull_request_action(input.pull_requests).map(PrimaryActionView::new)
    };
    let mut more: Vec<ToolbarActionView> = input
        .session_actions
        .iter()
        .map(|action| {
            let entry = ToolbarActionView::new(
                action.label.clone(),
                Intent::RunSessionCommand {
                    command: action.command,
                },
            );
            if action.enabled {
                entry
            } else {
                entry.disabled(
                    action
                        .disabled_reason
                        .clone()
                        .unwrap_or_else(|| "Not available now".to_owned()),
                )
            }
        })
        .collect();
    if input.repositories.visible {
        let mut add = ToolbarActionView::new(
            input.repositories.add_label.clone(),
            Intent::ThreadRepositories {
                input: ThreadRepositoriesInput::OpenPicker,
            },
        );
        if let Some(reason) = &input.repositories.add_disabled_reason {
            add = add.disabled(reason.clone());
        }
        more.push(add);
    }
    // Regenerate title: the open thread's own menu, next to the row's (shortcut `E`).
    let mut regenerate = ToolbarActionView::new(
        if input.regenerating_title {
            "Regenerating title…"
        } else {
            RowAction::RegenerateTitle.label()
        },
        Intent::ChatRowAction {
            chat_id: chat_id.to_owned(),
            action: RowAction::RegenerateTitle,
        },
    );
    if input.regenerating_title {
        regenerate = regenerate.disabled("Writing a new title");
    } else if !input.can_regenerate_title {
        regenerate = regenerate.disabled("Needs a finished turn");
    }
    more.push(regenerate);
    // Only while it can run: no entry for a running thread or with no linked machine.
    if input.can_continue_on {
        more.push(ToolbarActionView::new(
            crate::continue_on::LABEL,
            Intent::ContinueOn {
                input: crate::continue_on::ContinueOnInput::Open,
            },
        ));
    }
    more.push(ToolbarActionView::new(
        RowAction::AddToContext.label(),
        Intent::ChatRowAction {
            chat_id: chat_id.to_owned(),
            action: RowAction::AddToContext,
        },
    ));
    let archive = if input.archived {
        RowAction::Unarchive
    } else {
        RowAction::Archive
    };
    more.push(ToolbarActionView::new(
        archive.label(),
        Intent::ChatRowAction {
            chat_id: chat_id.to_owned(),
            action: archive,
        },
    ));
    RouteToolbarView {
        breadcrumb: Some(breadcrumb),
        secondary: vec![diff, terminal, worktree],
        menus: vec![view_menu(input.visibility)],
        more,
        primary,
        status: input.status.map(|status| ToolbarStatusView {
            label: status.pill.clone(),
            tone: status.tone,
            details: None,
        }),
        ..RouteToolbarView::default()
    }
}

/// The toolbar for a UI that draws the status strip above the composer (the Dioxus app): the
/// strip is then the thread's one status, so the toolbar drops its status pill and its Stop.
#[must_use]
pub fn without_run_status(toolbar: &RouteToolbarView) -> RouteToolbarView {
    RouteToolbarView {
        status: None,
        primary: toolbar
            .primary
            .clone()
            .filter(|p| p.action.intent != Intent::StopChat),
        ..toolbar.clone()
    }
}

/// The toolbar for a UI that draws the Chat / Changes / Terminal switch in the thread header (the
/// Dioxus app): the switch reaches the changes and the terminal, so the toolbar drops its own
/// Changes and Terminal buttons.
#[must_use]
pub fn without_pane_actions(toolbar: &RouteToolbarView) -> RouteToolbarView {
    RouteToolbarView {
        secondary: toolbar
            .secondary
            .iter()
            .filter(|action| {
                !matches!(
                    action.intent,
                    Intent::ToggleTerminalPanel
                        | Intent::Changes {
                            input: ChangesInput::SetOpen { .. }
                        }
                )
            })
            .cloned()
            .collect(),
        ..toolbar.clone()
    }
}

/// Opening a thread's pull request: its page when its number is known, else its address.
fn pull_request_intent(pr: &ChatPullRequest) -> Intent {
    crate::pull_request_detail::open_intent(
        Some(pr.repository_id),
        pr.number.and_then(|n| u64::try_from(n).ok()),
        &pr.url,
    )
}

/// "Open pull request 96": the newest pull request still open, else the newest one.
#[must_use]
pub fn pull_request_action(pull_requests: &[ChatPullRequest]) -> Option<ToolbarActionView> {
    let pr = pull_requests
        .iter()
        .rev()
        .find(|pr| pr.merged_at.is_none())
        .or_else(|| pull_requests.last())?;
    let label = pr.number.map_or_else(
        || "Open pull request".to_owned(),
        |number| format!("Open pull request {number}"),
    );
    Some(ToolbarActionView::new(label, pull_request_intent(pr)))
}

/// Whether the strip under the toolbar shows: more than one repository (queued ones count), or
/// a linked issue. A thread with one repository and no issue has nothing to say there; Add a
/// repository is then in the more menu.
#[must_use]
pub fn strip_visible(repositories: &ThreadRepositoriesView, linked_issues: usize) -> bool {
    let repository_count = repositories.in_thread.len() + repositories.pending.len();
    (repositories.visible && repository_count > 1) || linked_issues > 0
}

/// The OpenThrottle plan a thread belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanLink {
    pub plan_id: String,
    pub title: String,
    /// Tasks done and in all, when the plan's tasks are known.
    pub progress: Option<(usize, usize)>,
}

/// One changed file in the properties column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFileRowView {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    /// Opens the changes panel at the file.
    pub intent: Intent,
}

/// The branch row: the name and its Copy branch action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRowView {
    pub branch: String,
    pub copy: ToolbarActionView,
}

/// One "always allow in this thread" rule in the properties column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedRuleView {
    pub rule_id: String,
    /// What the rule covers, exactly as it matches (`cargo test`): drawn in mono.
    pub label: String,
    /// "Revoke": the next request it covered asks again.
    pub revoke: ToolbarActionView,
}

/// One secret file of the thread in the properties column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretFileRowView {
    pub secret_id: String,
    pub name: String,
    /// "23h 59m left".
    pub left: String,
    pub remove: ToolbarActionView,
}

/// The properties column's top, the sections the session drawer did not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadPropertiesView {
    /// Status, Project, Agent, Access, Context and Started.
    pub rows: Vec<PropertyRowView>,
    /// A shown "full access on a primary checkout" warning, under the rows.
    pub warning: Option<String>,
    pub branch: Option<BranchRowView>,
    /// "Work in OpenThrottle": the plan, its progress and the pull requests.
    pub work: Vec<PropertyRowView>,
    /// The switch under the pull requests: only with an open one, and while their rows show.
    pub wake_on_pr: Option<WakeOnPrView>,
    /// Up to [`CHANGED_FILES_SHOWN`] files, each opening the changes at it.
    pub files: Vec<ChangedFileRowView>,
    /// "Review all 12 files" when there are more than shown, else "Review changes" when any.
    pub review: Option<ToolbarActionView>,
    /// "Allowed in this thread": the rules the user made, oldest first; none draws no section.
    pub allowed: Vec<AllowedRuleView>,
    /// "Secrets in this thread" (plan 01a2c5bb): its private files that are there now, oldest
    /// first; none draws no section.
    pub secrets: Vec<SecretFileRowView>,
    /// "Running dev servers" (plan 01a27bad): the local URLs the thread's running terminals
    /// printed, each with Open; none draws no section.
    pub dev_servers: Vec<DevServerRowView>,
    pub keys: Vec<PropertyRowView>,
    /// "Show in details" on the column's header. It is drawn whatever is hidden, so a column
    /// with every row hidden still offers them back.
    pub menu: ThreadDetailsMenuView,
}

/// What the properties column needs.
#[derive(Debug)]
pub struct PropertiesInput<'a> {
    pub status: Option<&'a ThreadStatusView>,
    pub project: Option<&'a str>,
    pub session: Option<&'a SessionView>,
    pub context: Option<&'a ContextView>,
    pub started_at_ms: Option<i64>,
    pub branch: Option<&'a str>,
    pub plan: Option<&'a PlanLink>,
    pub pull_requests: &'a [ChatPullRequest],
    /// The thread's "Wake on PR activity" switch, once read.
    pub wake_on_pr: Option<WakeOnPrView>,
    pub changes: &'a ChangesView,
    /// A turn can be stopped with Esc.
    pub can_stop: bool,
    /// The thread's "always allow" rules.
    pub allowed: &'a [ChatRule],
    /// The thread's live secret files.
    pub secrets: &'a [ChatSecretFile],
    pub now_ms: i64,
    /// The thread's running dev servers ([`crate::dev_servers::rows`]).
    pub dev_servers: Vec<DevServerRowView>,
    /// The rows and sections this device shows ("Show in details").
    pub shown: ThreadDetails,
}

/// The properties column's rows: those the device shows ([`PropertiesInput::shown`]) that have
/// something to say.
#[must_use]
pub fn properties(input: &PropertiesInput<'_>) -> ThreadPropertiesView {
    let shown = input.shown;
    let mut rows = Vec::new();
    if let Some(status) = input.status.filter(|_| shown.status) {
        rows.push(PropertyRowView::new("Status", status.label.clone()).with_tone(status.tone));
    }
    if shown.project {
        rows.push(PropertyRowView::or_none("Project", input.project));
    }
    if let Some(session) = input.session {
        if shown.agent {
            let mut agent = vec![session.driver.clone(), session.model.clone()];
            agent.extend(session.effort.clone());
            rows.push(PropertyRowView::new("Agent", agent.join(" · ")));
        }
        if shown.access {
            rows.push(PropertyRowView::new("Access", session.access.clone()));
        }
    }
    if let Some(context) = input.context.filter(|_| shown.context) {
        let value = context
            .percent_label
            .clone()
            .or_else(|| context.amount_label.clone());
        rows.push(PropertyRowView::or_none("Context", value.as_deref()));
    }
    if let Some(at) = input.started_at_ms.filter(|_| shown.started) {
        rows.push(PropertyRowView::at("Started", at));
    }
    let branch = input
        .branch
        .filter(|b| shown.branch && !b.trim().is_empty())
        .map(|branch| BranchRowView {
            branch: branch.to_owned(),
            copy: ToolbarActionView::new(
                "Copy branch",
                Intent::CopyText {
                    text: branch.to_owned(),
                    label: "branch".to_owned(),
                },
            ),
        });
    let mut work = Vec::new();
    if let Some(plan) = input.plan.filter(|_| shown.plan) {
        work.push(
            PropertyRowView::new("Plan", plan.title.clone()).with_link(Intent::OpenPlan {
                plan_id: plan.plan_id.clone(),
            }),
        );
        if let Some((done, total)) = input.plan.and_then(|p| p.progress) {
            work.push(PropertyRowView::new(
                "Progress",
                format!("{done} of {total} tasks"),
            ));
        }
    }
    let pull_requests = if shown.pull_requests {
        input.pull_requests
    } else {
        &[]
    };
    if shown.pull_requests && pull_requests.is_empty() {
        let mut none = PropertyRowView::new("Pull request", "Not opened yet");
        none.muted = true;
        work.push(none);
    }
    for pr in pull_requests {
        let mut text = pr
            .number
            .map_or_else(|| "Open".to_owned(), |number| format!("#{number}"));
        if pr.merged_at.is_some() {
            text.push_str(" · merged");
        }
        let mut row = PropertyRowView::new("Pull request", text)
            .with_link(pull_request_intent(pr))
            .with_unlink(Intent::UnlinkPullRequest {
                url: pr.url.clone(),
            });
        if pr.merged_at.is_some() {
            row = row.with_tone(Tone::Success);
        }
        work.push(row);
    }
    let all_files: Vec<ChangedFileRowView> = input
        .changes
        .groups
        .iter()
        .filter(|_| shown.changed_files)
        .flat_map(|group| {
            group.files.iter().map(|file| ChangedFileRowView {
                path: file.path.clone(),
                additions: file.additions,
                deletions: file.deletions,
                intent: Intent::Changes {
                    input: ChangesInput::Reveal {
                        key: group.key.clone(),
                        path: file.path.clone(),
                    },
                },
            })
        })
        .collect();
    let total = all_files.len();
    let review = (total > 0).then(|| {
        let label = if total > CHANGED_FILES_SHOWN {
            format!("Review all {total} files")
        } else {
            "Review changes".to_owned()
        };
        ToolbarActionView::new(
            label,
            Intent::Changes {
                input: ChangesInput::SetOpen { open: true },
            },
        )
    });
    let files = all_files.into_iter().take(CHANGED_FILES_SHOWN).collect();
    let allowed = input
        .allowed
        .iter()
        .filter(|_| shown.allowed)
        .map(|rule| AllowedRuleView {
            rule_id: rule.id.to_string(),
            label: rule.subject(),
            revoke: ToolbarActionView::new(
                "Revoke",
                Intent::RevokeAllowedRule {
                    rule_id: rule.id.to_string(),
                },
            ),
        })
        .collect();
    let secrets = input
        .secrets
        .iter()
        .filter(|_| shown.secrets)
        .map(|file| SecretFileRowView {
            secret_id: file.id.to_string(),
            name: file.name.clone(),
            left: crate::conversation::secret_file_left(file, input.now_ms),
            remove: ToolbarActionView::new(
                "Remove",
                Intent::RemoveSecret {
                    secret_id: file.id.to_string(),
                },
            ),
        })
        .collect();
    let mut keys = Vec::new();
    if input.can_stop && shown.keys {
        keys.push(PropertyRowView::shortcut("Stop the running turn", "Esc"));
    }
    ThreadPropertiesView {
        rows,
        warning: input.session.and_then(|s| s.warning.clone()),
        branch,
        work,
        wake_on_pr: input
            .wake_on_pr
            .clone()
            .filter(|_| pull_requests.iter().any(|pr| pr.merged_at.is_none())),
        files,
        review,
        allowed,
        secrets,
        dev_servers: if shown.dev_servers {
            input.dev_servers.clone()
        } else {
            Vec::new()
        },
        keys,
        menu: shown.menu(),
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{RepositoryId, UnixMillis};

    use super::*;
    use crate::chat_changes::{ChangeGroupView, ChangedFileView};
    use crate::session_commands::SessionCommand;
    use crate::thread_repositories::ThreadRepositoryChipView;

    fn changes(files: &[(&str, u32, u32)], open: bool) -> ChangesView {
        let group = ChangeGroupView {
            key: "g1".to_owned(),
            files: files
                .iter()
                .map(|(path, additions, deletions)| ChangedFileView {
                    path: (*path).to_owned(),
                    additions: *additions,
                    deletions: *deletions,
                    ..ChangedFileView::default()
                })
                .collect(),
            additions: files.iter().map(|f| f.1).sum(),
            deletions: files.iter().map(|f| f.2).sum(),
            ..ChangeGroupView::default()
        };
        ChangesView {
            visible: true,
            additions: group.additions,
            deletions: group.deletions,
            groups: vec![group],
            open,
            ..ChangesView::default()
        }
    }

    fn chip(name: &str) -> ThreadRepositoryChipView {
        ThreadRepositoryChipView {
            repository_id: RepositoryId::new_v7().to_string(),
            name: name.to_owned(),
            branch: Some("main".to_owned()),
            pending: false,
            status_label: None,
            can_remove: false,
            remove_disabled_reason: None,
            removing: false,
        }
    }

    fn repositories(count: usize) -> ThreadRepositoriesView {
        ThreadRepositoriesView {
            visible: true,
            in_thread: (0..count).map(|n| chip(&format!("repo{n}"))).collect(),
            add_label: "Add repositories".to_owned(),
            can_add: true,
            ..ThreadRepositoriesView::default()
        }
    }

    fn input<'a>(
        changes: &'a ChangesView,
        repositories: &'a ThreadRepositoriesView,
        actions: &'a [SessionActionView],
    ) -> ToolbarInput<'a> {
        ToolbarInput {
            visibility: ActivityVisibility::default(),
            title: "Fix login",
            chat_id: Some("c1"),
            status: None,
            changes,
            pull_requests: &[],
            terminals_running: 0,
            stop_visible: false,
            can_stop: false,
            stop_disabled_reason: None,
            worktree_block: None,
            session_actions: actions,
            repositories,
            archived: false,
            can_regenerate_title: true,
            regenerating_title: false,
            can_continue_on: false,
        }
    }

    #[test]
    fn continue_on_another_machine_is_in_the_menu_only_when_offered() {
        let changes = ChangesView::default();
        let repos = ThreadRepositoriesView::default();
        let mut i = input(&changes, &repos, &[]);
        let has = |i: &ToolbarInput<'_>| {
            toolbar(i)
                .more
                .iter()
                .any(|a| a.label == crate::continue_on::LABEL)
        };
        // A running thread, or no linked machine, is `can_continue_on: false`.
        assert!(!has(&i));
        i.can_continue_on = true;
        assert!(has(&i));
    }

    #[test]
    fn the_pill_says_how_long_it_has_been_so() {
        let working = ThreadStatus::Working { since_ms: 0 }.view(4 * 60_000 + 5_000);
        assert_eq!(
            (working.pill.as_str(), working.label.as_str(), working.tone),
            ("Working · 4m", "Working", Tone::Active)
        );
        let waiting = ThreadStatus::NeedsYou {
            since_ms: Some(1_000),
        }
        .view(18 * 60_000 + 1_000);
        assert_eq!(
            (waiting.pill.as_str(), waiting.tone),
            ("Needs you · 18m", Tone::Warning)
        );
        let unknown = ThreadStatus::NeedsYou { since_ms: None }.view(5);
        assert_eq!(unknown.pill, "Needs you");
        let done = ThreadStatus::Done.view(9_000_000);
        assert_eq!((done.pill.as_str(), done.tone), ("Done", Tone::Success));
        assert_eq!(ThreadStatus::Failed.view(0).tone, Tone::Danger);
        assert_eq!(ThreadStatus::Stopped.view(0).pill, "Stopped");
    }

    #[test]
    fn durations_are_short() {
        assert_eq!(short_duration(-5), "0s");
        assert_eq!(short_duration(45_000), "45s");
        assert_eq!(short_duration(60_000), "1m");
        assert_eq!(short_duration(3_600_000), "1h");
        assert_eq!(short_duration(3_900_000), "1h 5m");
    }

    #[test]
    fn the_strip_hides_for_one_repository_and_no_issue() {
        assert!(!strip_visible(&repositories(1), 0));
        assert!(!strip_visible(&repositories(0), 0));
        assert!(strip_visible(&repositories(2), 0));
        assert!(strip_visible(&repositories(1), 1));
        let mut queued = repositories(1);
        queued.pending.push(chip("queued"));
        assert!(strip_visible(&queued, 0));
        let mut hidden = repositories(3);
        hidden.visible = false;
        assert!(!strip_visible(&hidden, 0));
    }

    #[test]
    fn a_new_thread_has_only_its_breadcrumb() {
        let (c, r) = (ChangesView::default(), ThreadRepositoriesView::default());
        let mut i = input(&c, &r, &[]);
        i.chat_id = None;
        let bar = toolbar(&i);
        assert_eq!(
            bar.breadcrumb.as_ref().map(BreadcrumbView::text).as_deref(),
            Some("Threads / Fix login")
        );
        assert!(bar.secondary.is_empty() && bar.more.is_empty() && bar.primary.is_none());
    }

    #[test]
    fn the_toolbar_carries_changes_terminal_worktree_and_stop() {
        let changes = changes(&[("a.rs", 88, 41)], false);
        let repos = repositories(1);
        let status = ThreadStatus::Working { since_ms: 0 }.view(240_000);
        let mut i = input(&changes, &repos, &[]);
        i.status = Some(&status);
        i.terminals_running = 2;
        i.stop_visible = true;
        i.can_stop = true;
        let bar = toolbar(&i);
        let labels: Vec<&str> = bar.secondary.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Changes", "Terminal", "Open worktree"]);
        let stat = bar.secondary[0].stat.expect("stat");
        assert_eq!((stat.additions, stat.deletions), (88, 41));
        assert_eq!(
            bar.secondary[0].intent,
            Intent::Changes {
                input: ChangesInput::SetOpen { open: true }
            }
        );
        assert_eq!(bar.secondary[1].count, Some(2));
        assert_eq!(bar.secondary[1].intent, Intent::ToggleTerminalPanel);
        assert_eq!(bar.secondary[2].intent, Intent::OpenThreadWorktree);
        let stop = bar.primary.clone().expect("stop").action;
        assert_eq!((stop.label.as_str(), stop.enabled()), ("Stop", true));
        assert_eq!(stop.intent, Intent::StopChat);
        assert_eq!(bar.status.as_ref().expect("pill").label, "Working · 4m");

        // Where the status strip shows the run, the toolbar keeps the rest but not the status.
        let quiet = without_run_status(&bar);
        assert!(quiet.status.is_none() && quiet.primary.is_none());
        assert_eq!(quiet.secondary, bar.secondary);

        // Where the header's switch reaches the changes and the terminal, the toolbar drops them.
        let switched = without_pane_actions(&bar);
        let labels: Vec<&str> = switched
            .secondary
            .iter()
            .map(|a| a.label.as_str())
            .collect();
        assert_eq!(labels, ["Open worktree"]);
        assert_eq!(switched.more, bar.more);
    }

    #[test]
    fn changes_toggles_and_a_clean_thread_has_no_stat() {
        let open = changes(&[], true);
        let repos = repositories(1);
        let bar = toolbar(&input(&open, &repos, &[]));
        assert_eq!(bar.secondary[0].stat, None);
        assert_eq!(
            bar.secondary[0].intent,
            Intent::Changes {
                input: ChangesInput::SetOpen { open: false }
            }
        );
        assert!(bar.primary.is_none(), "no Stop without a turn");
    }

    #[test]
    fn the_primary_action_opens_the_newest_open_pull_request_and_stop_wins_while_a_turn_runs() {
        use ot_client::domain::UnixMillis;
        let pr = |number: Option<i64>, merged: bool| ChatPullRequest {
            repository_id: RepositoryId::new_v7(),
            url: format!("https://github.com/o/r/pull/{}", number.unwrap_or(0)),
            number,
            merged_at: merged.then_some(UnixMillis(5)),
        };
        let changes = changes(&[], false);
        let repos = repositories(1);
        let prs = [pr(Some(94), false), pr(Some(96), false), pr(Some(97), true)];
        let mut i = input(&changes, &repos, &[]);
        i.pull_requests = &prs;
        let action = toolbar(&i).primary.expect("pull request").action;
        assert_eq!(action.label, "Open pull request 96");
        // A pull request with a number opens its page in the app.
        assert_eq!(
            action.intent,
            Intent::OpenPullRequest {
                repository_id: prs[1].repository_id.to_string(),
                number: 96,
            }
        );
        // Every one merged: the newest still opens.
        let merged = [pr(Some(94), true), pr(Some(97), true)];
        i.pull_requests = &merged;
        assert_eq!(
            toolbar(&i).primary.expect("newest").action.label,
            "Open pull request 97"
        );
        // A pull request known only by address.
        let bare = [pr(None, false)];
        i.pull_requests = &bare;
        let bare_action = toolbar(&i).primary.expect("bare").action;
        assert_eq!(bare_action.label, "Open pull request");
        assert!(matches!(bare_action.intent, Intent::OpenUrl { .. }));
        // A running turn keeps Stop as the primary action.
        i.pull_requests = &prs;
        i.stop_visible = true;
        i.can_stop = true;
        assert_eq!(toolbar(&i).primary.expect("stop").action.label, "Stop");
    }

    #[test]
    fn stop_and_worktree_keep_their_disabled_reasons() {
        let changes = changes(&[], false);
        let repos = repositories(1);
        let mut i = input(&changes, &repos, &[]);
        i.stop_visible = true;
        i.stop_disabled_reason = Some("You are offline");
        i.worktree_block = Some("Send a message first");
        let bar = toolbar(&i);
        let stop = bar.primary.expect("stop").action;
        assert_eq!(stop.disabled_reason.as_deref(), Some("You are offline"));
        assert_eq!(
            bar.secondary[2].disabled_reason.as_deref(),
            Some("Send a message first")
        );
        i.stop_disabled_reason = None;
        let stopping = toolbar(&i).primary.expect("stop").action;
        assert_eq!(stopping.disabled_reason.as_deref(), Some("Stopping…"));
    }

    #[test]
    fn the_more_menu_has_the_session_actions_add_repository_and_archive() {
        let changes = changes(&[], false);
        let mut repos = repositories(1);
        repos.can_add = false;
        repos.add_disabled_reason = Some("You are offline".to_owned());
        let actions: Vec<SessionActionView> = SessionCommand::ALL
            .into_iter()
            .map(|command| SessionActionView {
                command,
                label: command.label().to_owned(),
                enabled: command != SessionCommand::Compact,
                disabled_reason: (command == SessionCommand::Compact)
                    .then(|| "Send a prompt first".to_owned()),
            })
            .collect();
        let mut i = input(&changes, &repos, &actions);
        let bar = toolbar(&i);
        let labels: Vec<&str> = bar.more.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Clear context",
                "Compact context",
                "Restart agent session",
                "Fork thread",
                "Add repositories",
                "Regenerate title",
                "Add to project context…",
                "Archive"
            ]
        );
        assert_eq!(
            bar.more[1].disabled_reason.as_deref(),
            Some("Send a prompt first")
        );
        assert!(bar.more[0].enabled());
        assert_eq!(
            bar.more[4].disabled_reason.as_deref(),
            Some("You are offline")
        );
        i.archived = true;
        assert_eq!(
            toolbar(&i).more.last().map(|a| a.label.as_str()),
            Some("Unarchive")
        );
    }

    fn session() -> SessionView {
        SessionView {
            driver: "Claude Code".to_owned(),
            model: "Opus".to_owned(),
            effort: Some("medium".to_owned()),
            access: "Ask first".to_owned(),
            warning: None,
        }
    }

    #[test]
    fn the_property_rows_read_status_project_agent_access_context_started() {
        let status = ThreadStatus::NeedsYou { since_ms: None }.view(0);
        let context = ContextView {
            percent_label: Some("38% used".to_owned()),
            amount_label: Some("380K / 1M".to_owned()),
            fraction: Some(0.38),
            rows: Vec::new(),
        };
        let session = session();
        let changes = changes(&[], false);
        let view = properties(&PropertiesInput {
            status: Some(&status),
            project: Some("OpenThrottle Apex"),
            session: Some(&session),
            context: Some(&context),
            started_at_ms: Some(5),
            branch: Some("fix/otd-startup"),
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: true,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        });
        let rows: Vec<(&str, &str)> = view
            .rows
            .iter()
            .map(|r| (r.label.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("Status", "Needs you"),
                ("Project", "OpenThrottle Apex"),
                ("Agent", "Claude Code · Opus · medium"),
                ("Access", "Ask first"),
                ("Context", "38% used"),
                ("Started", ""),
            ]
        );
        assert_eq!(view.rows[0].tone, Tone::Warning);
        assert_eq!(view.rows[5].at_ms, Some(5));
        let branch = view.branch.expect("branch");
        assert_eq!(branch.branch, "fix/otd-startup");
        assert_eq!(
            branch.copy.intent,
            Intent::CopyText {
                text: "fix/otd-startup".to_owned(),
                label: "branch".to_owned()
            }
        );
        assert_eq!(view.keys.len(), 1);
    }

    #[test]
    fn a_secret_file_is_listed_with_its_time_left_and_remove() {
        use ot_client::domain::{ChatId, ChatSecretId};
        let file = ChatSecretFile {
            id: ChatSecretId::new_v7(),
            chat_id: ChatId::new_v7(),
            name: "STRIPE_KEY".to_owned(),
            path: "/s/STRIPE_KEY".to_owned(),
            created_at: UnixMillis(0),
            expires_at: UnixMillis(86_400_000),
            removed_at: None,
        };
        let changes = changes(&[], false);
        let mut input = PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: None,
            started_at_ms: None,
            branch: None,
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: false,
            allowed: &[],
            secrets: std::slice::from_ref(&file),
            now_ms: 60_000,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        };
        let row = properties(&input).secrets.remove(0);
        assert_eq!(
            (row.name.as_str(), row.left.as_str()),
            ("STRIPE_KEY", "23h 59m left")
        );
        assert_eq!(
            row.remove.intent,
            Intent::RemoveSecret {
                secret_id: file.id.to_string()
            }
        );
        input.now_ms = 86_399_000;
        let last = &properties(&input).secrets[0];
        assert_eq!(last.left, "Less than a minute left");
        input.shown.secrets = false;
        assert!(properties(&input).secrets.is_empty());
    }

    #[test]
    fn allowed_rules_list_oldest_first_each_with_a_revoke_intent() {
        use ot_client::domain::{ChatId, ChatRuleId, RuleSpec};
        let rule = |command: &str| ChatRule {
            id: ChatRuleId::new_v7(),
            chat_id: ChatId::new_v7(),
            spec: RuleSpec::for_request("Bash", &serde_json::json!({ "command": command }), None)
                .expect("a rule"),
            created_at: UnixMillis(1),
        };
        let rules = [rule("cargo check"), rule("git push origin x")];
        let changes = changes(&[], false);
        let input = |allowed| PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: None,
            started_at_ms: None,
            branch: None,
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: false,
            allowed,
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        };
        let view = properties(&input(&rules));
        let listed: Vec<(&str, &str)> = view
            .allowed
            .iter()
            .map(|r| (r.label.as_str(), r.revoke.label.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("cargo check", "Revoke"),
                ("git push origin x (this exact command)", "Revoke")
            ]
        );
        assert_eq!(
            view.allowed[0].revoke.intent,
            Intent::RevokeAllowedRule {
                rule_id: rules[0].id.to_string()
            }
        );
        assert!(properties(&input(&[])).allowed.is_empty());
    }

    #[test]
    fn a_missing_project_and_context_read_as_none() {
        let changes = changes(&[], false);
        let view = properties(&PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: Some(&ContextView {
                percent_label: None,
                amount_label: None,
                fraction: None,
                rows: Vec::new(),
            }),
            started_at_ms: None,
            branch: Some("  "),
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: false,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        });
        assert!(view.rows.iter().all(|r| r.muted));
        assert!(view.branch.is_none() && view.keys.is_empty());
    }

    #[test]
    fn work_in_openthrottle_has_the_plan_with_progress_and_the_pull_requests() {
        let changes = changes(&[], false);
        let plan = PlanLink {
            plan_id: "p1".to_owned(),
            title: "App: bring otd up".to_owned(),
            progress: Some((0, 7)),
        };
        let pr = ChatPullRequest {
            repository_id: RepositoryId::new_v7(),
            url: "https://example.com/pull/12".to_owned(),
            number: Some(12),
            merged_at: Some(UnixMillis(1)),
        };
        let view = properties(&PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: None,
            started_at_ms: None,
            branch: None,
            plan: Some(&plan),
            pull_requests: &[pr],
            wake_on_pr: None,
            changes: &changes,
            can_stop: false,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        });
        let work: Vec<(&str, &str)> = view
            .work
            .iter()
            .map(|r| (r.label.as_str(), r.value.as_str()))
            .collect();
        assert_eq!(
            work,
            [
                ("Plan", "App: bring otd up"),
                ("Progress", "0 of 7 tasks"),
                ("Pull request", "#12 · merged"),
            ]
        );
        assert_eq!(
            view.work[0].link,
            Some(Intent::OpenPlan {
                plan_id: "p1".to_owned()
            })
        );
        assert_eq!(view.work[2].tone, Tone::Success);
        let none = properties(&PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: None,
            started_at_ms: None,
            branch: None,
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: false,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        });
        assert_eq!(none.work.len(), 1);
        assert_eq!(none.work[0].value, "Not opened yet");
        assert!(none.work[0].muted);
    }

    #[test]
    fn hidden_rows_and_sections_leave_the_column_but_the_menu_stays() {
        use crate::thread_details::ThreadDetail;
        let status = ThreadStatus::Done.view(0);
        let context = ContextView {
            percent_label: Some("38% used".to_owned()),
            amount_label: None,
            fraction: Some(0.38),
            rows: Vec::new(),
        };
        let session = session();
        let changes = changes(&[("a.rs", 1, 0)], false);
        let input = |shown| PropertiesInput {
            status: Some(&status),
            project: Some("Apex"),
            session: Some(&session),
            context: Some(&context),
            started_at_ms: Some(5),
            branch: Some("feat/x"),
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &changes,
            can_stop: true,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown,
        };
        let mut shown = ThreadDetails::default();
        shown.set(ThreadDetail::Context, false);
        shown.set(ThreadDetail::Started, false);
        let view = properties(&input(shown));
        let labels: Vec<&str> = view.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["Status", "Project", "Agent", "Access"]);
        assert!(view.branch.is_some() && !view.files.is_empty());
        let context_option = &view.menu.options[4];
        assert_eq!(
            (context_option.label.as_str(), context_option.on),
            ("Context", false)
        );
        assert!(view.menu.can_reset);

        let mut none = ThreadDetails::default();
        for detail in ThreadDetail::ALL {
            none.set(detail, false);
        }
        let empty = properties(&input(none));
        assert!(empty.rows.is_empty() && empty.work.is_empty() && empty.keys.is_empty());
        assert!(empty.branch.is_none() && empty.files.is_empty() && empty.review.is_none());
        assert_eq!(empty.menu.options.len(), ThreadDetail::ALL.len());

        let all = properties(&input(ThreadDetails::default()));
        assert_eq!(all.rows.len(), 6);
        assert!(!all.menu.can_reset);
        // A row with nothing to say stays out, whatever the choice.
        assert!(all.dev_servers.is_empty() && all.allowed.is_empty());
    }

    #[test]
    fn changed_files_open_the_changes_at_the_file_and_are_capped() {
        let names: Vec<String> = (0..10).map(|n| format!("f{n}.rs")).collect();
        let files: Vec<(&str, u32, u32)> = names.iter().map(|n| (n.as_str(), 1, 0)).collect();
        let many = changes(&files, false);
        let view = properties(&PropertiesInput {
            status: None,
            project: None,
            session: None,
            context: None,
            started_at_ms: None,
            branch: None,
            plan: None,
            pull_requests: &[],
            wake_on_pr: None,
            changes: &many,
            can_stop: false,
            allowed: &[],
            secrets: &[],
            now_ms: 0,
            dev_servers: Vec::new(),
            shown: ThreadDetails::default(),
        });
        assert_eq!(view.files.len(), CHANGED_FILES_SHOWN);
        assert_eq!(
            view.files[0].intent,
            Intent::Changes {
                input: ChangesInput::Reveal {
                    key: "g1".to_owned(),
                    path: "f0.rs".to_owned()
                }
            }
        );
        let review = view.review.expect("review");
        assert_eq!(review.label, "Review all 10 files");
        assert_eq!(
            review.intent,
            Intent::Changes {
                input: ChangesInput::SetOpen { open: true }
            }
        );
    }

    #[test]
    fn the_view_menu_checks_the_current_choice() {
        let menu = view_menu(ActivityVisibility::Zen);
        assert_eq!(menu.label, "View");
        let checked: Vec<_> = menu
            .entries
            .iter()
            .map(|e| (e.label.as_str(), e.checked))
            .collect();
        assert_eq!(
            checked,
            [
                ("Show all", Some(false)),
                ("Hide successful", Some(false)),
                ("Hide all", Some(false)),
                ("Zen", Some(true)),
            ]
        );
    }

    #[test]
    fn wake_on_pr_shows_only_with_an_open_pull_request() {
        let changes = ChangesView::default();
        let pr = |merged: bool| ChatPullRequest {
            repository_id: RepositoryId::new_v7(),
            url: "https://example.com/pull/12".to_owned(),
            number: Some(12),
            merged_at: merged.then_some(UnixMillis(1)),
        };
        let shown = |pull_requests: &[ChatPullRequest], details: ThreadDetails| {
            properties(&PropertiesInput {
                status: None,
                project: None,
                session: None,
                context: None,
                started_at_ms: None,
                branch: None,
                plan: None,
                pull_requests,
                wake_on_pr: Some(WakeOnPrView {
                    label: "Wake on PR activity".to_owned(),
                    description: String::new(),
                    on: true,
                    can_toggle: true,
                    disabled_reason: None,
                }),
                changes: &changes,
                can_stop: false,
                allowed: &[],
                secrets: &[],
                now_ms: 0,
                dev_servers: Vec::new(),
                shown: details,
            })
            .wake_on_pr
            .is_some()
        };
        assert!(shown(&[pr(false)], ThreadDetails::default()));
        assert!(shown(&[pr(true), pr(false)], ThreadDetails::default()));
        assert!(!shown(&[], ThreadDetails::default()));
        assert!(!shown(&[pr(true)], ThreadDetails::default()));
        let mut hidden = ThreadDetails::default();
        hidden.set(crate::thread_details::ThreadDetail::PullRequests, false);
        assert!(!shown(&[pr(false)], hidden));
    }
}
