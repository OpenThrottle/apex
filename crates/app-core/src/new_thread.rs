//! The new thread page (the threads UX round): what a new thread shows in place of an empty
//! conversation.
//!
//! * a heading and the composer, with a **setup strip** of five cells under its bar: Works in,
//!   Worktree, Agent, Access and Browser. Each cell is the composer's own picker (targets, worktree,
//!   agent / model / effort, access, browser), so the strip shows exactly what a send will use. The
//!   composer bar does not repeat them on this page;
//! * **Start from an issue**: a few open issues of the repository the thread starts in, read
//!   with `issues.list`. Picking one stages it (a chip above the field and a draft to edit); the
//!   send that creates the thread then links it (`chat.linkIssue`). The card is absent while
//!   nothing is listed: no tracker for the repository, a tracker that cannot be read, no open
//!   issues, or offline;
//! * **Pick a thread back up**: the most recent idle threads of the list, each opening it.
//!
//! Everything arrives decided (labels, which cards show, the rows); the UIs draw it.

use ot_client::domain::{ChatListItem, IssueSummary, RepositoryId};

use crate::automations::relative_time;
use crate::chat_list::{ChatRowState, row_state};
use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::composer::ComposerView;
use crate::effect::Effect;

/// The open issues the card lists.
pub const ISSUES_MAX: usize = 4;
/// The idle threads the card lists.
pub const RECENT_MAX: usize = 5;

/// One cell of the setup strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupCell {
    /// The target picker (`ComposerView::target_groups`).
    WorksIn,
    /// The worktree picker (`ComposerView::worktree`).
    Worktree,
    /// The agent, model and effort pickers.
    Agent,
    /// The access select (`ComposerView::access_modes`).
    Access,
    /// The Browser toggle (`ComposerView::browser`).
    Browser,
}

/// A cell of the setup strip: its label over its current value. The control it opens is the
/// composer's own for `cell`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupCellView {
    pub cell: SetupCell,
    /// "Works in", "Worktree", "Agent", "Access", "Browser".
    pub label: String,
    /// The current value, as a send will use it.
    pub value: String,
    /// Why the cell cannot be changed now.
    pub disabled_reason: Option<String>,
    /// Draw the value as a warning: nothing chosen where something is required, an agent that
    /// cannot run, or access beyond supervised.
    pub warn: bool,
}

/// An open issue offered as a start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewThreadIssueView {
    /// The tracker's key (`42`, `ENG-42`): what `Intent::StartThreadFromIssue` takes.
    pub key: String,
    /// `#42` on a forge, `ENG-42` otherwise.
    pub display_key: String,
    pub title: String,
}

/// The "Start from an issue" card. It is absent (`None` on the view) with nothing to list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewThreadIssuesView {
    pub heading: String,
    pub rows: Vec<NewThreadIssueView>,
}

/// The issue staged for the thread: a chip above the field. `Intent::ClearThreadIssue` removes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedIssueView {
    pub display_key: String,
    pub title: String,
    /// "Linked on send".
    pub note: String,
    /// The remove button's accessible label: "Do not link #42".
    pub remove_label: String,
}

/// An idle thread offered to pick up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentThreadView {
    /// What `Intent::OpenChat` takes.
    pub chat_id: String,
    pub title: String,
    /// "2 h ago".
    pub when: String,
}

/// The "Pick a thread back up" card. It is absent with no idle thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentThreadsView {
    pub heading: String,
    pub rows: Vec<RecentThreadView>,
}

/// The new thread page, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewThreadView {
    pub heading: String,
    /// One line under the heading; it says whether the agent gets its own worktree.
    pub subheading: String,
    /// The five cells, in focus order.
    pub setup: Vec<SetupCellView>,
    /// Where the thread runs, when its repository is on several environments (plan 01a2a1cb,
    /// R12): Auto, or one of them.
    pub host: Option<crate::host_choice::HostPickerView>,
    pub staged_issue: Option<StagedIssueView>,
    pub issues: Option<NewThreadIssuesView>,
    pub recent: Option<RecentThreadsView>,
}

/// The issue staged for the thread being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StagedIssue {
    pub(crate) repository_id: RepositoryId,
    pub(crate) key: String,
    display_key: String,
    title: String,
    /// What `chat.linkIssue` takes: the issue's page, else its key.
    pub(crate) reference: String,
}

/// What the page holds between events: the open issues read for a repository, and the staged one.
#[derive(Debug, Default)]
pub(crate) struct NewThread {
    /// The repository `issues` answers for.
    repository: Option<RepositoryId>,
    token: u64,
    issues: Vec<IssueSummary>,
    staged: Option<StagedIssue>,
    /// The environments the repository is on, and the choice among them (plan 01a2a1cb, R12).
    pub(crate) hosts: crate::host_choice::HostPicker,
    /// The sends (by token) that went to a linked environment: their thread is not this app's
    /// own daemon's.
    remote_sends: std::collections::BTreeSet<u64>,
}

impl NewThread {
    /// Note that the send `token` went to a linked environment.
    pub(crate) fn sent_remotely(&mut self, token: u64) {
        self.remote_sends.insert(token);
    }

    /// Whether the send `token` went to a linked environment (forgetting it).
    pub(crate) fn take_remote(&mut self, token: u64) -> bool {
        self.remote_sends.remove(&token)
    }

    /// A new thread was asked for: forget what the last one held.
    pub(crate) fn reset(&mut self) {
        self.hosts.reset();
        self.repository = None;
        self.issues.clear();
        self.staged = None;
    }

    /// The thread should start from `wanted`'s issues: read them when that changed and the
    /// daemon is reachable. A staged issue of another repository is dropped.
    pub(crate) fn sync(&mut self, wanted: Option<RepositoryId>, online: bool) -> Vec<Effect> {
        if wanted == self.repository {
            return Vec::new();
        }
        let Some(repository_id) = wanted else {
            self.repository = None;
            self.issues.clear();
            self.staged = None;
            return Vec::new();
        };
        if !online {
            return Vec::new();
        }
        self.repository = Some(repository_id);
        self.issues.clear();
        self.token += 1;
        if self
            .staged
            .as_ref()
            .is_some_and(|staged| staged.repository_id != repository_id)
        {
            self.staged = None;
        }
        vec![Effect::LoadNewThreadIssues {
            token: self.token,
            repository_id,
            limit: ISSUES_MAX,
        }]
    }

    /// `issues.list` answered. A stale answer, or a failure, leaves no card.
    pub(crate) fn listed(
        &mut self,
        token: u64,
        repository_id: RepositoryId,
        result: Result<Vec<IssueSummary>, ClientFailure>,
    ) {
        if token != self.token || self.repository != Some(repository_id) {
            return;
        }
        self.issues = result
            .map(|mut issues| {
                issues.truncate(ISSUES_MAX);
                issues
            })
            .unwrap_or_default();
    }

    /// Stage the listed issue `key`; the staged one's id is returned with its prefilled draft.
    pub(crate) fn stage(&mut self, key: &str) -> Option<String> {
        let repository_id = self.repository?;
        let issue = self.issues.iter().find(|issue| issue.key == key)?;
        let display_key = issue.display_key();
        let draft = format!("Work on {display_key}: {}", issue.title);
        self.staged = Some(StagedIssue {
            repository_id,
            key: issue.key.clone(),
            display_key,
            title: issue.title.clone(),
            reference: if issue.url.is_empty() {
                issue.key.clone()
            } else {
                issue.url.clone()
            },
        });
        Some(draft)
    }

    pub(crate) fn clear_staged(&mut self) {
        self.staged = None;
    }

    /// Take the staged issue, as the send that creates the thread links it.
    pub(crate) fn take_staged(&mut self) -> Option<StagedIssue> {
        self.staged.take()
    }

    /// The page as a UI draws it. `rows` are the thread list's; `now_ms` dates them.
    pub(crate) fn view(
        &self,
        composer: &ComposerView,
        online: bool,
        rows: &[ChatListItem],
        now_ms: i64,
    ) -> NewThreadView {
        NewThreadView {
            host: None,
            heading: "What should the agent work on?".to_owned(),
            subheading: if composer.worktree.selected.is_empty() {
                "It works directly in the folders below.".to_owned()
            } else {
                "It works in its own worktree, so your checkout stays as it is.".to_owned()
            },
            setup: setup_cells(composer, online),
            staged_issue: self.staged.as_ref().map(|staged| StagedIssueView {
                display_key: staged.display_key.clone(),
                title: staged.title.clone(),
                note: "Linked on send".to_owned(),
                remove_label: format!("Do not link {}", staged.display_key),
            }),
            issues: (online && !self.issues.is_empty()).then(|| NewThreadIssuesView {
                heading: "Start from an issue".to_owned(),
                rows: self
                    .issues
                    .iter()
                    .take(ISSUES_MAX)
                    .map(|issue| NewThreadIssueView {
                        key: issue.key.clone(),
                        display_key: issue.display_key(),
                        title: issue.title.clone(),
                    })
                    .collect(),
            }),
            recent: recent_threads(rows, now_ms),
        }
    }
}

/// The five cells, from the composer's own values.
fn setup_cells(composer: &ComposerView, online: bool) -> Vec<SetupCellView> {
    let offline = (!online).then(|| OFFLINE_REASON.to_owned());
    let works_in_missing = composer.target_summary.is_empty()
        || (composer.target_required && composer.target_summary == "Choose folders");
    let worktree_reason = if !composer.worktree.visible {
        Some("No repository to make a worktree of".to_owned())
    } else if composer.worktree.can_edit {
        None
    } else {
        composer
            .worktree
            .disabled_reason
            .clone()
            .or(offline.clone())
    };
    let access = composer.access_modes.iter().find(|mode| mode.selected);
    vec![
        SetupCellView {
            cell: SetupCell::WorksIn,
            label: "Works in".to_owned(),
            value: if composer.target_summary.is_empty() {
                "Choose folders".to_owned()
            } else {
                composer.target_summary.clone()
            },
            disabled_reason: offline.clone(),
            warn: works_in_missing,
        },
        SetupCellView {
            cell: SetupCell::Worktree,
            label: "Worktree".to_owned(),
            value: composer.worktree.summary.clone(),
            disabled_reason: worktree_reason,
            warn: false,
        },
        SetupCellView {
            cell: SetupCell::Agent,
            label: "Agent".to_owned(),
            value: if composer.agent_summary.is_empty() {
                if composer.ready {
                    "Choose an agent".to_owned()
                } else {
                    "Loading agents".to_owned()
                }
            } else {
                composer.agent_summary.clone()
            },
            disabled_reason: offline.clone(),
            warn: composer.driver_warning.is_some(),
        },
        SetupCellView {
            cell: SetupCell::Access,
            label: "Access".to_owned(),
            value: access.map_or_else(|| "Not loaded".to_owned(), |mode| mode.label.clone()),
            disabled_reason: offline.clone().or_else(|| {
                composer
                    .access_modes
                    .is_empty()
                    .then(|| "The agent's access modes have not loaded".to_owned())
            }),
            warn: access.is_some_and(|mode| mode.elevated),
        },
        SetupCellView {
            cell: SetupCell::Browser,
            label: "Browser".to_owned(),
            value: if composer.browser.enabled {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
            disabled_reason: offline.or_else(|| composer.browser.disabled_reason.clone()),
            warn: false,
        },
    ]
}

/// The newest idle, listed threads, at most [`RECENT_MAX`].
fn recent_threads(rows: &[ChatListItem], now_ms: i64) -> Option<RecentThreadsView> {
    let mut idle: Vec<&ChatListItem> = rows
        .iter()
        .filter(|item| {
            item.chat.deleted_at.is_none()
                && matches!(row_state(item), ChatRowState::Idle | ChatRowState::ToReview)
        })
        .collect();
    idle.sort_by_key(|item| std::cmp::Reverse(item.chat.updated_at.0));
    idle.truncate(RECENT_MAX);
    if idle.is_empty() {
        return None;
    }
    Some(RecentThreadsView {
        heading: "Pick a thread back up".to_owned(),
        rows: idle
            .into_iter()
            .map(|item| RecentThreadView {
                chat_id: item.chat.id.to_string(),
                title: item.chat.title.clone(),
                when: relative_time(now_ms, item.chat.updated_at.0),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use ot_client::ChatSent;
    use ot_client::domain::{
        ChatAccess, Checkout, CheckoutId, CheckoutKind, DriverCapabilities, IssueState,
        IssueStateCategory, IssueTrackerKind, ModelOption, Repository, UnixMillis,
    };

    use super::*;
    use crate::app::{App, AppConfig, Event, Intent, ScreenView};
    use crate::chat_list::tests::item;
    use crate::connection::ConnectionEvent;
    use crate::{chat_list, composer};

    const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    fn repository() -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn checkout(repository: &Repository) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/Users/demo/Development/apex".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "apex".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn issue(key: &str, title: &str) -> IssueSummary {
        IssueSummary {
            tracker: IssueTrackerKind::GitHub,
            key: key.to_owned(),
            title: title.to_owned(),
            state: IssueState {
                name: "Open".to_owned(),
                category: IssueStateCategory::Open,
                reason: None,
            },
            assignees: Vec::new(),
            labels: Vec::new(),
            url: format!("https://github.com/o/apex/issues/{key}"),
            updated_at: None,
            created_at: None,
            opened_by: None,
            priority: None,
            project: None,
            cycle: None,
            estimate: None,
            parent: None,
        }
    }

    fn capabilities() -> Vec<DriverCapabilities> {
        vec![DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude Code".to_owned(),
            models: vec![ModelOption {
                id: "opus".to_owned(),
                name: "Opus".to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            }],
            efforts: vec!["medium".to_owned(), "high".to_owned()],
            default_effort: "medium".to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 3,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: true,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: false,
            native_subagents: false,
        }]
    }

    fn send(app: &mut App, intent: Intent) -> Vec<Effect> {
        app.update(Event::Intent(intent))
    }

    /// A connected app on a new thread whose setup has loaded (the only checkout is picked by
    /// default), and the effects of that load.
    fn page() -> (App, Repository, Vec<Effect>) {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        send(&mut app, Intent::OpenChat { chat_id: None });
        let repository = repository();
        let checkout = checkout(&repository);
        let effects = app.update(Event::Composer(composer::Event::SetupLoaded {
            capabilities: capabilities(),
            checkouts: vec![checkout],
            repositories: vec![repository.clone()],
        }));
        (app, repository, effects)
    }

    fn view(app: &App) -> NewThreadView {
        let ScreenView::Chat { view, .. } = app.view().screen else {
            panic!("a new thread is a chat screen");
        };
        view.new_thread.expect("the new thread page")
    }

    fn requested(effects: &[Effect]) -> Option<(u64, RepositoryId, usize)> {
        effects.iter().find_map(|effect| match effect {
            Effect::LoadNewThreadIssues {
                token,
                repository_id,
                limit,
            } => Some((*token, *repository_id, *limit)),
            _ => None,
        })
    }

    fn cell(view: &NewThreadView, which: SetupCell) -> &SetupCellView {
        view.setup
            .iter()
            .find(|cell| cell.cell == which)
            .expect("every cell is there")
    }

    #[test]
    fn the_setup_strip_shows_the_composers_defaults_in_focus_order() {
        let (mut app, _, _) = page();
        let page = view(&app);
        let order: Vec<_> = page.setup.iter().map(|c| c.cell).collect();
        assert_eq!(
            order,
            [
                SetupCell::WorksIn,
                SetupCell::Worktree,
                SetupCell::Agent,
                SetupCell::Access,
                SetupCell::Browser
            ]
        );
        let ScreenView::Chat { view: chat, .. } = app.view().screen else {
            panic!("chat");
        };
        let composer = chat.composer;
        assert_eq!(cell(&page, SetupCell::WorksIn).value, "apex · main");
        assert_eq!(
            cell(&page, SetupCell::WorksIn).value,
            composer.target_summary
        );
        assert_eq!(cell(&page, SetupCell::Worktree).value, "No worktree");
        assert_eq!(
            cell(&page, SetupCell::Agent).value,
            "Claude Code · Opus · medium"
        );
        let selected = composer
            .access_modes
            .iter()
            .find(|mode| mode.selected)
            .expect("an access is selected");
        assert_eq!(cell(&page, SetupCell::Access).value, selected.label);
        assert!(page.setup.iter().all(|c| c.disabled_reason.is_none()));
        assert!(!cell(&page, SetupCell::WorksIn).warn);

        // A pick in the composer is what the cell says next.
        send(
            &mut app,
            Intent::SetChatEffort {
                effort: "high".to_owned(),
            },
        );
        assert_eq!(
            cell(&view(&app), SetupCell::Agent).value,
            "Claude Code · Opus · high"
        );
    }

    #[test]
    fn nothing_picked_yet_warns_on_works_in() {
        let (mut app, _, _) = page();
        let ScreenView::Chat { view: chat, .. } = app.view().screen else {
            panic!("chat");
        };
        let picked = chat.composer.target_groups[0].choices[0].id.clone();
        send(
            &mut app,
            Intent::ToggleChatTarget {
                checkout_id: picked,
            },
        );
        let page = view(&app);
        let works_in = cell(&page, SetupCell::WorksIn);
        assert_eq!(works_in.value, "Choose folders");
        assert!(works_in.warn);
    }

    #[test]
    fn the_issue_card_lists_the_first_few_open_issues_of_the_starting_repository() {
        let (mut app, repository, effects) = page();
        let (token, repository_id, limit) =
            requested(&effects).expect("the starting repository's issues are read");
        assert_eq!(repository_id, repository.id);
        assert_eq!(limit, ISSUES_MAX);
        assert_eq!(view(&app).issues, None, "no card before the answer");

        // An answer for another read is dropped.
        app.update(Event::NewThreadIssues {
            token: token + 1,
            repository_id,
            result: Ok(vec![issue("9", "stale")]),
        });
        assert_eq!(view(&app).issues, None);

        let listed: Vec<_> = (1..=6).map(|n| issue(&n.to_string(), "Fix it")).collect();
        app.update(Event::NewThreadIssues {
            token,
            repository_id,
            result: Ok(listed),
        });
        let card = view(&app).issues.expect("the card");
        assert_eq!(card.heading, "Start from an issue");
        let keys: Vec<_> = card.rows.iter().map(|r| r.display_key.as_str()).collect();
        assert_eq!(keys, ["#1", "#2", "#3", "#4"]);
    }

    #[test]
    fn no_issues_or_a_tracker_that_cannot_be_read_leave_no_card() {
        let (mut app, _, effects) = page();
        let (token, repository_id, _) = requested(&effects).expect("read");
        app.update(Event::NewThreadIssues {
            token,
            repository_id,
            result: Ok(Vec::new()),
        });
        assert_eq!(view(&app).issues, None);

        let (mut app, _, effects) = page();
        let (token, repository_id, _) = requested(&effects).expect("read");
        app.update(Event::NewThreadIssues {
            token,
            repository_id,
            result: Err(crate::client::ClientFailure::new(
                crate::client::FailureKind::Invalid,
                "Linear is not connected",
            )),
        });
        assert_eq!(view(&app).issues, None);
    }

    #[test]
    fn offline_the_card_and_the_cells_say_so() {
        let mut page = NewThread::default();
        let effects = page.sync(Some(RepositoryId::new_v7()), true);
        let (token, repository_id) = match effects.first() {
            Some(Effect::LoadNewThreadIssues {
                token,
                repository_id,
                ..
            }) => (*token, *repository_id),
            other => panic!("expected a read, got {other:?}"),
        };
        page.listed(token, repository_id, Ok(vec![issue("1", "a")]));
        let composer = ComposerView::default();
        assert!(page.view(&composer, true, &[], NOW).issues.is_some());
        let offline = page.view(&composer, false, &[], NOW);
        assert!(offline.issues.is_none());
        assert!(
            offline
                .setup
                .iter()
                .filter(|c| c.cell != SetupCell::Worktree)
                .all(|c| c.disabled_reason.as_deref() == Some(OFFLINE_REASON))
        );
        // Offline nothing is read.
        assert!(
            NewThread::default()
                .sync(Some(RepositoryId::new_v7()), false)
                .is_empty()
        );
    }

    #[test]
    fn recent_threads_are_the_newest_idle_ones_capped() {
        let mut rows: Vec<ChatListItem> = (0..8)
            .map(|n| item(&format!("idle {n}"), NOW - (n + 1) * HOUR, false, false))
            .collect();
        rows.push(item("working", NOW - 1, false, true));
        let mut archived = item("archived", NOW - 2, false, false);
        archived.chat.archived_at = Some(UnixMillis(NOW - 2));
        rows.push(archived);
        let mut deleted = item("deleted", NOW - 3, false, false);
        deleted.chat.deleted_at = Some(UnixMillis(NOW - 3));
        rows.push(deleted);
        // The list's own order does not matter.
        rows.reverse();

        let card = recent_threads(&rows, NOW).expect("the card");
        assert_eq!(card.heading, "Pick a thread back up");
        assert_eq!(card.rows.len(), RECENT_MAX);
        let titles: Vec<_> = card.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["idle 0", "idle 1", "idle 2", "idle 3", "idle 4"]);
        assert_eq!(card.rows[0].when, "1 h ago");
        assert_eq!(
            card.rows[0].chat_id,
            rows.iter()
                .find(|r| r.chat.title == "idle 0")
                .map(|r| r.chat.id.to_string())
                .unwrap_or_default()
        );

        assert_eq!(
            recent_threads(&[item("working", NOW, false, true)], NOW),
            None
        );
        assert_eq!(recent_threads(&[], NOW), None);
    }

    #[test]
    fn the_page_lists_the_apps_idle_threads_and_opening_one_leaves_the_page() {
        let (mut app, _, _) = page();
        let effects = app.update(Event::StatusSubscribed);
        let generation = effects
            .iter()
            .find_map(|e| match e {
                Effect::LoadChats { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("the chat list is followed");
        let first = item("Rename the tables", NOW - HOUR, false, false);
        let id = first.chat.id;
        app.update(Event::ChatList(chat_list::Event::Loaded {
            generation,
            more: false,
            page: ot_client::Page {
                items: vec![first],
                next: None,
            },
        }));
        let card = view(&app).recent.expect("the card");
        assert_eq!(card.rows[0].chat_id, id.to_string());
        send(
            &mut app,
            Intent::OpenChat {
                chat_id: Some(card.rows[0].chat_id.clone()),
            },
        );
        let ScreenView::Chat { view: chat, .. } = app.view().screen else {
            panic!("chat");
        };
        assert!(chat.new_thread.is_none(), "an existing thread has no page");
    }

    #[test]
    fn starting_from_an_issue_stages_it_and_the_send_links_it() {
        let (mut app, repository, effects) = page();
        let (token, repository_id, _) = requested(&effects).expect("read");
        app.update(Event::NewThreadIssues {
            token,
            repository_id,
            result: Ok(vec![issue("7", "Show distance"), issue("8", "Other")]),
        });
        assert!(view(&app).staged_issue.is_none());

        send(
            &mut app,
            Intent::StartThreadFromIssue {
                key: "7".to_owned(),
            },
        );
        let ScreenView::Chat { view: chat, .. } = app.view().screen else {
            panic!("chat");
        };
        assert_eq!(chat.composer.draft, "Work on #7: Show distance");
        assert!(chat.focus_composer > 0);
        let staged = chat.new_thread.expect("page").staged_issue.expect("chip");
        assert_eq!(
            (staged.display_key.as_str(), staged.title.as_str()),
            ("#7", "Show distance")
        );
        assert_eq!(staged.remove_label, "Do not link #7");

        let send_effects = send(&mut app, Intent::SendChat);
        let Some(Effect::SendChat { token, .. }) = send_effects
            .iter()
            .find(|e| matches!(e, Effect::SendChat { .. }))
        else {
            panic!("the send goes out: {send_effects:?}");
        };
        let created = crate::chat_list::tests::chat("Work on #7", 5, false);
        let turn = crate::conversation::tests::turn(
            created.id,
            1,
            ot_client::domain::TurnStatus::Running,
            "Work on #7: Show distance",
        );
        let effects = app.update(Event::ChatSendFinished {
            token: *token,
            result: Ok(ChatSent {
                chat: created.clone(),
                turn,
                queued: false,
            }),
        });
        assert!(
            effects.contains(&Effect::LinkChatIssue {
                chat_id: created.id,
                reference: "https://github.com/o/apex/issues/7".to_owned(),
            }),
            "the thread the send created is linked to the issue: {effects:?}"
        );
        drop(repository);
    }

    #[test]
    fn a_typed_draft_is_kept_and_a_cleared_issue_is_not_linked() {
        let (mut app, _, effects) = page();
        let (token, repository_id, _) = requested(&effects).expect("read");
        app.update(Event::NewThreadIssues {
            token,
            repository_id,
            result: Ok(vec![issue("7", "Show distance")]),
        });
        send(
            &mut app,
            Intent::SetChatDraft {
                text: "my own words".to_owned(),
            },
        );
        send(
            &mut app,
            Intent::StartThreadFromIssue {
                key: "7".to_owned(),
            },
        );
        let ScreenView::Chat { view: chat, .. } = app.view().screen else {
            panic!("chat");
        };
        assert_eq!(chat.composer.draft, "my own words");
        assert!(chat.new_thread.expect("page").staged_issue.is_some());

        send(&mut app, Intent::ClearThreadIssue);
        assert!(view(&app).staged_issue.is_none());
        // An issue that was never listed cannot be staged.
        send(
            &mut app,
            Intent::StartThreadFromIssue {
                key: "99".to_owned(),
            },
        );
        assert!(view(&app).staged_issue.is_none());
    }
}
