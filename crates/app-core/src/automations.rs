//! Automation runs (plan 9be2c046): the list of automations, live from `automation.subscribeList`.
//!
//! Each row carries when it runs in words, when it runs next as a relative time, how its last run
//! ended, and an enabled toggle. An automation's detail is [`crate::automation_detail`], and creating
//! or editing one is [`crate::automation_editor`]. This module also holds the small helpers those
//! screens share: relative times and the run status labels.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ot_client::domain::{
    ApprovalState, AutomationId, AutomationRun, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, AutomationSpec, Checkout, CommandQuestion, DriverCapabilities,
    RepositoryId, UnixMillis,
};
use ot_client::{AutomationListChanged, AutomationListItem};

use crate::app::Intent;
use crate::automation_item_picker::AutomationItemPickerView;
use crate::automation_runs::{AutomationRunLinkView, AutomationRunsFilter};
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::notifications::{self, Notice, NoticeTone, NotifyPrefs};
use crate::projects::ProjectKeyHintView;
use crate::route_toolbar::{RouteToolbarView, ToolbarActionView, UnderlineTabView};
use crate::run_question::{self, OpenRunQuestion};
use crate::toasts::{RetryTarget, Toast, ToastLink};

mod list;

pub(crate) use list::ListContext;
pub use list::{
    AutomationDeleteConfirmView, AutomationExampleView, AutomationGroupView,
    AutomationHistoryCellView, AutomationNoteView, AutomationsEmptyKind, AutomationsEmptyView,
    AutomationsFilterChoiceView, AutomationsFilterKind, AutomationsFilterView, AutomationsGroup,
    AutomationsGroupBy, AutomationsGroupChoiceView, AutomationsInput, AutomationsSort,
    AutomationsSortChoiceView, AutomationsTab, HISTORY_CELLS,
};
use list::{AutomationsList, Entry, RowState};

/// What the automation screens need beyond the automation itself: the drivers' capabilities (models,
/// efforts, access) and every registered checkout, loaded once by the app (`chat.capabilities` and
/// `checkout.list`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AutomationSetup {
    pub capabilities: Vec<DriverCapabilities>,
    pub checkouts: Vec<Checkout>,
}

/// How long before the list resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// One write to an automation, from the list's toggle or the detail's buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationWrite {
    SetEnabled(bool),
    /// Accept an automation an agent made: it is enabled and starts firing.
    Approve,
    /// A copy, created disabled.
    Duplicate,
    Delete,
    /// Fire it now (trigger `runNow`), on `item` when issues or pull requests start it.
    RunNow {
        item: Option<String>,
    },
}

/// What a write answered with.
#[derive(Clone, Debug, PartialEq)]
pub enum AutomationWritten {
    /// The automation as it is now (after enabling or disabling it).
    Item(AutomationListItem),
    /// The new, disabled copy.
    Duplicated(AutomationListItem),
    Deleted,
    /// The run Run now started (the automation itself is unchanged).
    RunStarted,
}

/// What can happen to the automations list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The list came into view: load and follow it unless it is already live.
    Opened,
    /// Load again and resubscribe.
    Refresh,
    Loaded {
        generation: u64,
        items: Vec<AutomationListItem>,
    },
    LoadFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// The list stream is established. `generation` echoes [`Effect::SubscribeAutomationList`].
    Subscribed {
        generation: u64,
    },
    SubscribeFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// An automation changed: created, edited, toggled, deleted, fired, or one of its runs moved.
    Changed {
        generation: u64,
        change: AutomationListChanged,
    },
    StreamEnded {
        generation: u64,
    },
    /// The enabled toggle of a row.
    ToggleTapped {
        automation_id: AutomationId,
        enabled: bool,
    },
    /// A write from the list went through (the app also hands it the detail's writes).
    Written {
        item: AutomationListItem,
    },
    WriteFailed {
        automation_id: AutomationId,
        failure: ClientFailure,
    },
    /// A write that answers with no item for this automation went through: a run started, a copy
    /// was made.
    Settled {
        automation_id: AutomationId,
    },
    /// Something on the list: a choice, or a row's menu (see [`AutomationsInput`]).
    Input(AutomationsInput),
}

/// How an automation's last run went.
#[derive(Clone, Debug, PartialEq)]
pub struct LastRunView {
    /// "Completed", "Failed", "Skipped" …
    pub status_label: String,
    pub tone: Tone,
    /// "2 h ago".
    pub when_label: String,
    /// A skipped (or failed) run's reason, in a line.
    pub reason: Option<String>,
}

/// One automation row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationRowView {
    pub id: String,
    pub name: String,
    /// When it runs, in words: "Weekdays at 09:00", "Every 30 minutes", "Once on 3 Dec at 14:00".
    pub trigger_label: String,
    /// "Next run in 3 h", "Disabled", or "No more runs" (a one-off automation that has fired).
    pub next_run_label: String,
    /// The next fire in Unix milliseconds, for a UI that wants its own formatting.
    pub next_run_ms: Option<i64>,
    pub last_run: Option<LastRunView>,
    pub enabled: bool,
    /// The toggle can be switched: online, and no write for this automation is in flight.
    pub can_toggle: bool,
    pub toggle_disabled_reason: Option<String>,
    /// A toggle is on its way to the daemon.
    pub toggling: bool,
    /// The v1 cron expression this automation was imported from, when it could not be translated
    /// (D14): the automation was imported disabled with a placeholder timing.
    pub imported_cron: Option<String>,
    /// An agent made this automation and it waits for the user's approval (it is off and cannot
    /// run). Show a marker; the detail has the Approve button.
    pub approval_pending: bool,
    /// The toggle is locked until the automation is approved (drawn with a lock, not just greyed).
    pub toggle_locked: bool,
    /// An agent made it (approved or not).
    pub made_by_agent: bool,
    /// The section it sits in when grouped by status.
    pub group: AutomationsGroup,
    /// The status dot.
    pub dot_tone: Tone,
    /// "Weekdays at 09:00 · apex · Claude Code": the timing in words, repository and agent.
    pub meta_label: String,
    pub repository_label: String,
    pub agent_label: String,
    /// Under the name: its check for new issues or pull requests fails, since when and why.
    pub check_note: Option<AutomationNoteView>,
    /// Under the name: what its newest run waits for, while it waits its turn.
    pub wait_note: Option<String>,
    /// "Failed 2 h ago: exit code 2", "2 tool calls blocked 1 d ago", "Never run".
    pub last_run_note: AutomationNoteView,
    /// Always [`HISTORY_CELLS`] cells, oldest first; cells with no run pad the left.
    pub history: Vec<AutomationHistoryCellView>,
    /// The ⋯ menu: the action for the row's state first (Review and approve, Open run, Open
    /// thread or Open), then Run now, Edit, Duplicate and Delete, on every row.
    pub menu: Vec<ToolbarActionView>,
    /// The list's row keys while the row has the keyboard: E enables or pauses it, R runs it now,
    /// D duplicates it. `None` when that action is blocked now (offline, saving, or awaiting
    /// approval), so the key does nothing.
    pub toggle_key: Option<Intent>,
    pub run_now_key: Option<Intent>,
    pub duplicate_key: Option<Intent>,
}

/// The list, ready to draw. Open one with `Intent::OpenAutomation`; start a new one with
/// `Intent::OpenAutomationEditor` and no id.
#[derive(Clone, Debug, PartialEq)]
pub struct AutomationsView {
    /// The shown rows, flat, in the order the groups draw them.
    pub rows: Vec<AutomationRowView>,
    /// The shown rows under their headers (one headerless group when not grouped).
    pub groups: Vec<AutomationGroupView>,
    /// The title bar: "Automations", Group and Sort, and New automation.
    pub toolbar: RouteToolbarView,
    /// All, Needs you, Enabled and Paused: `tabs[i]` is `AutomationsTab::ALL[i]`, each counting the
    /// rows it shows under the current filters.
    pub tabs: Vec<UnderlineTabView>,
    pub tab: AutomationsTab,
    /// The filter box's text.
    pub filter: String,
    pub filter_placeholder: String,
    pub group_by: AutomationsGroupBy,
    pub sort: AutomationsSort,
    pub group_choices: Vec<AutomationsGroupChoiceView>,
    pub sort_choices: Vec<AutomationsSortChoiceView>,
    /// Repository, Agent and Made by an agent.
    pub filters: Vec<AutomationsFilterView>,
    /// A filter beyond the tab is set: "Clear filters" sends `AutomationsInput::ClearFilters`.
    pub can_clear_filters: bool,
    /// The question a row's Delete asks, while it is open.
    pub delete_confirm: Option<AutomationDeleteConfirmView>,
    /// Run now of an automation that issues or pull requests start: pick which.
    pub item_picker: Option<AutomationItemPickerView>,
    /// "Runs": the runs of every automation (`Intent::OpenAutomationRuns`).
    pub runs_link: AutomationRunLinkView,
    /// The key strip at the left of the footer.
    pub key_hints: Vec<ProjectKeyHintView>,
    /// The footer's right side: "Runs happen on this Mac. It wakes for the next one in 3 h."
    pub footer_note: String,
    /// Beside the note: opens the wake setting in Settings.
    pub footer_link: ToolbarActionView,
    /// Every loaded automation that is switched on, whatever the filters.
    pub enabled_count: u32,
    pub loading: bool,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    /// The empty state as one line ("title message"); `None` while rows show or a load is on
    /// its way. `empty` is the structured form the screen draws.
    pub empty_message: Option<String>,
    /// What shows in place of rows: the first-run screen, no match, an empty tab, loading or
    /// offline; `None` while rows show (or a reload keeps old rows up).
    pub empty: Option<AutomationsEmptyView>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// The list's model.
#[derive(Debug)]
pub struct AutomationsScreen {
    /// Newest first.
    rows: Vec<AutomationListItem>,
    generation: u64,
    sub_generation: u64,
    loading: bool,
    loaded: bool,
    live: bool,
    opened: bool,
    /// Followed for the tab's count whether or not it is on screen ([`Self::follow`]).
    counting: bool,
    online: bool,
    /// This app is a paired device, which cannot change a command automation.
    remote: bool,
    error: Option<String>,
    /// The write in flight per automation, from the toggle or a row's menu.
    writing: HashMap<AutomationId, AutomationWrite>,
    /// What the user picked: tab, filters, grouping and sort.
    list: AutomationsList,
    /// The automation a row's Delete is asking about.
    confirming_delete: Option<AutomationId>,
    clock: Clock,
    /// Whether the app tells the user when a run settles, and which runs (see
    /// [`crate::notifications`]); `None` when this app has no notifications.
    notify: Option<NotifyPrefs>,
    /// The runs already seen settled, with when, so each end notifies once and none from before
    /// this client was watching does. One that is resumed ends again.
    seen: HashSet<(AutomationRunId, Option<UnixMillis>)>,
    /// The questions already seen, by run and name.
    asked: HashSet<(AutomationRunId, String)>,
    /// The answers on their way to the daemon, by run and question name.
    answering: HashSet<(AutomationRunId, String)>,
    /// The questions answered from here. A row read before the answer landed still lists them.
    answered: HashSet<(AutomationRunId, String)>,
    /// The current load has arrived: until it has, a change is not known to be new.
    baselined: bool,
}

/// Tell the user `notice`: as a system notification, and as an in-app toast. A shell that is
/// frontmost shows the toast and holds back the banner; one that is not shows the banner only.
fn announce(notice: Notice) -> [Effect; 2] {
    let toast = match notice.tone {
        NoticeTone::Success => Toast::success(notice.title.clone()).with_body(&notice.body),
        NoticeTone::Warning => Toast::warning(notice.title.clone()).with_body(&notice.body),
        NoticeTone::Failure => Toast::error(notice.title.clone(), notice.body.clone()),
    };
    let toast = toast.with_key(format!("automation-run-{}", notice.id));
    let toast = match notice.chat_id {
        Some(chat_id) => toast.with_link("Open chat", ToastLink::Chat(chat_id)),
        None => toast,
    };
    [
        Effect::Notify {
            id: notice.id,
            title: notice.title,
            body: notice.body,
            chat_id: notice.chat_id,
        },
        Effect::NewsToast(toast),
    ]
}

fn key_of(question: &CommandQuestion) -> (AutomationRunId, String) {
    (question.question.run_id, question.question.name.clone())
}

fn sort_key(item: &AutomationListItem) -> (Reverse<i64>, Reverse<AutomationId>) {
    (
        Reverse(item.automation.created_at.0),
        Reverse(item.automation.id),
    )
}

impl AutomationsScreen {
    pub(crate) fn set_remote(&mut self, remote: bool) {
        self.remote = remote;
    }

    #[must_use]
    pub fn new(clock: Clock) -> Self {
        Self {
            rows: Vec::new(),
            generation: 0,
            sub_generation: 0,
            loading: false,
            loaded: false,
            live: false,
            opened: false,
            counting: false,
            online: false,
            remote: false,
            error: None,
            writing: HashMap::new(),
            list: AutomationsList::default(),
            confirming_delete: None,
            clock,
            notify: None,
            seen: HashSet::new(),
            asked: HashSet::new(),
            answering: HashSet::new(),
            answered: HashSet::new(),
            baselined: false,
        }
    }

    /// Tell the user when a run settles, by `prefs` (`None`: never, and no need to follow the list
    /// unless it is open).
    pub(crate) fn set_notify(&mut self, prefs: Option<NotifyPrefs>) {
        self.notify = prefs;
    }

    /// Whether the list must be followed although it is not on screen: notifications are on.
    pub(crate) fn is_watching(&self) -> bool {
        self.notify.is_some_and(|prefs| prefs.enabled)
    }

    /// Start following the list if it is not live yet: what turning notifications on, or
    /// connecting with them on, needs.
    pub(crate) fn watch(&mut self) -> Vec<Effect> {
        if self.loaded && self.live {
            Vec::new()
        } else {
            self.refresh(Duration::ZERO)
        }
    }

    /// Follow the list from now on, on screen or not, so the tab's count stays live: loads it
    /// (again, after a reconnect).
    pub(crate) fn follow(&mut self) -> Vec<Effect> {
        self.counting = true;
        self.refresh(Duration::ZERO)
    }

    /// How many automations the list holds (deleted ones are not listed); `None` until loaded.
    pub(crate) fn count(&self) -> Option<u32> {
        self.loaded
            .then(|| u32::try_from(self.rows.len()).ok())
            .flatten()
    }

    /// How many enabled automations run in a repository `wanted` picks; `None` until loaded.
    pub(crate) fn enabled_where(&self, wanted: impl Fn(RepositoryId) -> bool) -> Option<u32> {
        self.loaded
            .then(|| {
                let enabled = self
                    .rows
                    .iter()
                    .map(|row| &row.automation)
                    .filter(|s| s.enabled && wanted(s.draft.workspace.repository_id()));
                u32::try_from(enabled.count()).ok()
            })
            .flatten()
    }

    /// The notifications a change calls for, and note that its runs and questions have been seen.
    fn observe(&mut self, item: &AutomationListItem) -> Vec<Effect> {
        let Some(prefs) = self.notify else {
            return Vec::new();
        };
        if !self.baselined || item.automation.deleted_at.is_some() {
            return Vec::new();
        }
        let mut effects = Vec::new();
        // In the order they ended.
        for run in item.overtaken_runs.iter().rev().chain(&item.last_run) {
            if notifications::is_decided(run)
                && self.seen.insert((run.id, run.finished_at))
                && let Some(notice) = notifications::notice(&prefs, &item.automation, run)
            {
                effects.extend(announce(notice));
            }
        }
        effects.extend(self.observe_questions(item));
        effects
    }

    /// The notifications for the questions of `item` not seen before.
    fn observe_questions(&mut self, item: &AutomationListItem) -> Vec<Effect> {
        let Some(prefs) = self.notify else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        for asked in &item.questions {
            let key = (asked.question.run_id, asked.question.name.clone());
            if self.asked.insert(key)
                && let Some(notice) =
                    notifications::question_notice(&prefs, &item.automation, asked)
            {
                effects.extend(announce(notice));
            }
        }
        effects
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.live = false;
            self.writing.clear();
            self.answering.clear();
            self.confirming_delete = None;
        }
    }

    /// The list has arrived, so an automation it does not hold is gone.
    pub(crate) const fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Start a run of `id` on `item`, which its picker chose.
    pub(crate) fn run_on(&mut self, id: AutomationId, item: String) -> Vec<Effect> {
        self.write(id, AutomationWrite::RunNow { item: Some(item) })
    }

    /// The questions whose answers are on their way, by run and name.
    pub(crate) const fn answering(&self) -> &HashSet<(AutomationRunId, String)> {
        &self.answering
    }

    /// The questions command runs wait on now, whatever the filters.
    pub(crate) fn questions(&self) -> Vec<OpenRunQuestion> {
        let now = self.clock.now_ms();
        self.rows
            .iter()
            .flat_map(|row| row.questions.iter().map(move |question| (row, question)))
            .filter(|(_, question)| run_question::is_waiting(question, now))
            .map(|(row, question)| (row, question, key_of(question)))
            .filter(|(_, _, key)| !self.answered.contains(key))
            .map(|(row, question, key)| OpenRunQuestion {
                automation_id: row.automation.id,
                automation_name: row.automation.draft.name.clone(),
                question: question.clone(),
                sending: self.answering.contains(&key),
            })
            .collect()
    }

    /// Send `choice` as the answer to the question `name` of `run_id`, once.
    pub(crate) fn answer(
        &mut self,
        run_id: AutomationRunId,
        name: String,
        choice: String,
        note: Option<String>,
    ) -> Vec<Effect> {
        let key = (run_id, name.clone());
        if !self.online || self.answered.contains(&key) || !self.answering.insert(key) {
            return Vec::new();
        }
        vec![Effect::AnswerCommandQuestion {
            run_id,
            name,
            choice,
            note: note
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty()),
        }]
    }

    /// The daemon took the answer, or refused it: someone else may have answered first, so the
    /// list is read again.
    pub(crate) fn answer_landed(
        &mut self,
        run_id: AutomationRunId,
        name: String,
        outcome: Result<(), ClientFailure>,
    ) -> Vec<Effect> {
        let key = (run_id, name);
        self.answering.remove(&key);
        match outcome {
            Ok(()) => {
                self.answered.insert(key);
                Vec::new()
            }
            Err(failure) => {
                let mut effects = Toast::action_failed("Could not send the answer", &failure);
                effects.extend(self.refresh(Duration::ZERO));
                effects
            }
        }
    }

    /// Whether the list was ever opened, so it should follow reconnects.
    pub(crate) const fn is_open(&self) -> bool {
        self.opened
    }

    /// The loaded automation with `id`, if any.
    pub(crate) fn item(&self, id: AutomationId) -> Option<&AutomationListItem> {
        self.rows.iter().find(|row| row.automation.id == id)
    }

    /// Take an automation out of the list (it was deleted).
    pub(crate) fn remove(&mut self, id: AutomationId) {
        self.rows.retain(|row| row.automation.id != id);
        self.writing.remove(&id);
        if self.confirming_delete == Some(id) {
            self.confirming_delete = None;
        }
    }

    /// The loaded automation's name, for the chat list's "Automation" marker.
    pub(crate) fn name_of(&self, id: AutomationId) -> Option<&str> {
        self.item(id).map(|row| row.automation.draft.name.as_str())
    }

    /// Put an automation in the list (a write or a load of one answered with it).
    pub(crate) fn upsert(&mut self, item: AutomationListItem) {
        let id = item.automation.id;
        if item.automation.deleted_at.is_some() {
            self.rows.retain(|row| row.automation.id != id);
            return;
        }
        match self.rows.iter_mut().find(|row| row.automation.id == id) {
            Some(row) => *row = item,
            None => self.rows.push(item),
        }
        self.rows.sort_by_key(sort_key);
    }

    fn refresh(&mut self, delay: Duration) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.sub_generation += 1;
        self.loading = true;
        self.live = false;
        self.baselined = false;
        vec![
            Effect::SubscribeAutomationList {
                generation: self.sub_generation,
                delay,
            },
            Effect::LoadAutomations {
                generation: self.generation,
            },
        ]
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                // Opened offline: the reconnect loads it.
                self.opened = true;
                if self.loaded && self.live {
                    Vec::new()
                } else {
                    self.refresh(Duration::ZERO)
                }
            }
            Event::Refresh => {
                self.opened = true;
                self.refresh(Duration::ZERO)
            }
            Event::Loaded { generation, items } => {
                let mut effects = Vec::new();
                if generation == self.generation {
                    let first = !self.loaded;
                    self.loading = false;
                    self.loaded = true;
                    self.error = None;
                    self.rows = items
                        .into_iter()
                        .filter(|item| item.automation.deleted_at.is_none())
                        .collect();
                    self.rows.sort_by_key(sort_key);
                    // What had settled by now is not news, whatever it was: no flood at launch or
                    // after a reconnect.
                    let settled = self
                        .rows
                        .iter()
                        .flat_map(|row| row.overtaken_runs.iter().chain(&row.last_run))
                        .filter(|run| notifications::is_decided(run))
                        .map(|run| (run.id, run.finished_at));
                    self.seen.extend(settled);
                    self.baselined = true;
                    // A question asked while disconnected still waits for its answer.
                    let rows = std::mem::take(&mut self.rows);
                    for row in &rows {
                        effects.extend(self.observe_questions(row));
                    }
                    self.rows = rows;
                    if first {
                        effects.clear();
                    }
                }
                effects
            }
            Event::LoadFailed {
                generation,
                failure,
            } => {
                if generation == self.generation {
                    self.loading = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Subscribed { generation } => {
                if generation == self.sub_generation {
                    self.live = true;
                }
                Vec::new()
            }
            Event::SubscribeFailed {
                generation,
                failure,
            } => {
                if generation == self.sub_generation {
                    self.live = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Changed { generation, change } => {
                if generation != self.sub_generation {
                    return Vec::new();
                }
                let notify = self.observe(&change.item);
                self.upsert(change.item);
                notify
            }
            Event::StreamEnded { generation } => {
                if generation == self.sub_generation
                    && self.online
                    && (self.opened || self.is_watching() || self.counting)
                {
                    self.refresh(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::ToggleTapped {
                automation_id,
                enabled,
            } => {
                // An automation an agent made is switched on by approving it, not by the toggle.
                let pending = self
                    .item(automation_id)
                    .is_some_and(|item| item.automation.approval_state == ApprovalState::Pending);
                if pending && enabled {
                    return Vec::new();
                }
                self.write(automation_id, AutomationWrite::SetEnabled(enabled))
            }
            Event::Written { item } => {
                self.writing.remove(&item.automation.id);
                self.upsert(item);
                Vec::new()
            }
            Event::Settled { automation_id } => {
                self.writing.remove(&automation_id);
                Vec::new()
            }
            Event::WriteFailed {
                automation_id,
                failure,
            } => {
                let Some(write) = self.writing.remove(&automation_id) else {
                    return Vec::new();
                };
                let id = automation_id.to_string();
                let send = |input| Intent::Automations { input };
                let (title, retry) = match write {
                    AutomationWrite::SetEnabled(enabled) => (
                        "Could not update the automation",
                        Some(Intent::SetAutomationEnabled {
                            automation_id: id,
                            enabled,
                        }),
                    ),
                    AutomationWrite::RunNow { .. } => (
                        "Could not start the run",
                        Some(send(AutomationsInput::RunNow { automation_id: id })),
                    ),
                    AutomationWrite::Duplicate => (
                        "Could not duplicate the automation",
                        Some(send(AutomationsInput::Duplicate { automation_id: id })),
                    ),
                    AutomationWrite::Delete => ("Could not delete the automation", None),
                    AutomationWrite::Approve => ("Could not approve the automation", None),
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::AutomationsList,
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
            Event::Input(input) => self.input(input),
        }
    }

    /// Send `write` for a loaded automation, one at a time per automation, and only online.
    fn write(&mut self, automation_id: AutomationId, write: AutomationWrite) -> Vec<Effect> {
        if !self.online
            || self.item(automation_id).is_none()
            || self.writing.contains_key(&automation_id)
        {
            return Vec::new();
        }
        self.writing.insert(automation_id, write.clone());
        vec![Effect::WriteAutomation {
            automation_id,
            write,
        }]
    }

    fn input(&mut self, input: AutomationsInput) -> Vec<Effect> {
        if self.list.pick(&input) {
            return Vec::new();
        }
        let parse = |id: &str| id.parse::<AutomationId>().ok();
        match input {
            AutomationsInput::RunNow { automation_id } => {
                let Some(id) = parse(&automation_id) else {
                    return Vec::new();
                };
                // An automation an agent made does not run until it is approved.
                if self
                    .item(id)
                    .is_some_and(|i| i.automation.approval_state == ApprovalState::Pending)
                {
                    return Vec::new();
                }
                self.write(id, AutomationWrite::RunNow { item: None })
            }
            AutomationsInput::Duplicate { automation_id } => parse(&automation_id)
                .map_or_else(Vec::new, |id| self.write(id, AutomationWrite::Duplicate)),
            AutomationsInput::Delete { automation_id } => {
                if let Some(id) = parse(&automation_id)
                    && self.online
                    && self.item(id).is_some()
                    && !self.writing.contains_key(&id)
                {
                    self.confirming_delete = Some(id);
                }
                Vec::new()
            }
            AutomationsInput::ConfirmDelete => match self.confirming_delete.take() {
                Some(id) => self.write(id, AutomationWrite::Delete),
                None => Vec::new(),
            },
            AutomationsInput::CancelDelete => {
                self.confirming_delete = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The list as a UI draws it. `cx` names the repositories and agents.
    #[must_use]
    pub(crate) fn view(&self, cx: &ListContext<'_>) -> AutomationsView {
        let now = self.clock.now_ms();
        let entries: Vec<Entry<'_>> = self.rows.iter().map(|item| Entry::new(item, cx)).collect();
        let shown = list::filtered(&entries, &self.list);
        let groups = list::groups(&self.list, &shown, |entry| {
            let write = self.writing.get(&entry.item.automation.id);
            entry.row(
                now,
                &RowState {
                    online: self.online,
                    writing: write.is_some(),
                    toggling: matches!(write, Some(AutomationWrite::SetEnabled(_))),
                    remote: self.remote,
                },
            )
        });
        let rows: Vec<AutomationRowView> = groups.iter().flat_map(|g| g.rows.clone()).collect();
        let empty = (rows.is_empty() && !self.loading).then(|| {
            if !self.rows.is_empty() {
                list::filtered_empty(&self.list, cx)
            } else if self.loaded {
                list::first_run(self.online)
            } else {
                list::waiting(self.online)
            }
        });
        let empty_message = empty.as_ref().map(|e| {
            if e.message.is_empty() {
                e.title.clone()
            } else {
                format!("{} {}", e.title, e.message)
            }
        });
        let delete_confirm = self
            .confirming_delete
            .and_then(|id| self.item(id))
            .map(|item| AutomationDeleteConfirmView {
                automation_id: item.automation.id.to_string(),
                title: format!("Delete \u{201c}{}\u{201d}?", item.automation.draft.name),
                message: "It stops running, and its run history goes with it. Threads it \
                          started stay."
                    .to_owned(),
                confirm_label: "Delete automation".to_owned(),
            });
        AutomationsView {
            enabled_count: u32::try_from(self.rows.iter().filter(|r| r.automation.enabled).count())
                .unwrap_or(u32::MAX),
            empty_message,
            empty,
            tabs: list::tab_views(&self.list, &shown),
            filters: list::filter_views(&self.list, &entries),
            toolbar: list::toolbar(&self.list, self.online),
            group_choices: list::group_choices(&self.list),
            sort_choices: list::sort_choices(&self.list),
            tab: self.list.tab,
            filter: self.list.filter.clone(),
            filter_placeholder: "Filter automations".to_owned(),
            group_by: self.list.group_by,
            sort: self.list.sort,
            can_clear_filters: self.list.filtered(),
            delete_confirm,
            item_picker: None,
            runs_link: AutomationRunLinkView {
                label: "Runs".to_owned(),
                intent: Intent::OpenAutomationRuns {
                    filter: AutomationRunsFilter::default(),
                },
            },
            key_hints: list::key_hints(),
            footer_note: list::footer_note(cx.wake, now),
            footer_link: list::footer_link(),
            rows,
            groups,
            loading: self.loading,
            can_create: self.online,
            create_disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            stale: !self.online,
            banner: self.error.clone(),
            banner_tone: Tone::Danger,
        }
    }
}

/// What an automation an agent made says where its next run would be, until it is approved.
pub(crate) const AWAITING_APPROVAL: &str = "Waiting for your approval";
/// Why an automation an agent made cannot be switched on or run yet.
pub(crate) const APPROVE_FIRST: &str = "Approve it first: an agent made this automation";

/// What an enabled webhook automation says in place of a next run: it has no clock.
pub(crate) const WAITING_FOR_WEBHOOK: &str = "Waiting for a webhook";

/// "Next run in 3 h", "Disabled", "No more runs", "Waiting for a webhook", "When an issue is opened".
pub(crate) fn next_run_label(
    spec: &AutomationSpec,
    enabled: bool,
    next_fire_ms: Option<i64>,
    now: i64,
) -> String {
    match (enabled, next_fire_ms) {
        (false, _) => "Disabled".to_owned(),
        (true, None) if *spec == AutomationSpec::Webhook => WAITING_FOR_WEBHOOK.to_owned(),
        (true, None) if spec.watches_items() => ot_client::domain::describe(spec),
        (true, Some(at)) => format!("Next run {}", relative_time(now, at)),
        (true, None) => "No more runs".to_owned(),
    }
}

/// "When an issue is opened in apex", or any other timing as it is.
pub(crate) fn timing_in(spec: &AutomationSpec, repository: &str) -> String {
    let timing = ot_client::domain::describe(spec);
    if spec.watches_items() {
        format!("{timing} in {repository}")
    } else {
        timing
    }
}

pub(crate) fn last_run_view(run: &AutomationRun, now: i64) -> LastRunView {
    let at = run
        .finished_at
        .or(run.started_at)
        .map_or(run.created_at.0, |t| t.0);
    LastRunView {
        status_label: run_label(run).to_owned(),
        tone: run_tone(run),
        when_label: relative_time(now, at),
        reason: run_reason(run),
    }
}

/// What to say under a run: a skipped run's reason, a failed run's cause, a usage limit's window,
/// and the commands it was refused.
pub(crate) fn run_reason(run: &AutomationRun) -> Option<String> {
    let reason = run_cause(run);
    // A completed run's warning names them already.
    if run.status == AutomationRunStatus::Completed || run.status.is_open() {
        return reason;
    }
    match (reason, run.refused_line()) {
        (Some(reason), Some(refused)) => Some(format!("{reason}. Refused: {refused}")),
        (None, Some(refused)) => Some(format!("Refused: {refused}")),
        (reason, None) => reason,
    }
}

fn run_cause(run: &AutomationRun) -> Option<String> {
    match run.status {
        AutomationRunStatus::Skipped | AutomationRunStatus::Failed => run.outcome.clone(),
        AutomationRunStatus::Completed => run_warning(run),
        AutomationRunStatus::UsageLimited => {
            let limit = match (&run.usage_limit_window, run.outcome.as_ref()) {
                (Some(window), _) => format!("Usage limit reached ({window})"),
                (None, Some(outcome)) => outcome.clone(),
                (None, None) => "Usage limit reached".to_owned(),
            };
            Some(match &run.held_reason {
                Some(held) => format!("{limit}; {held}"),
                None => limit,
            })
        }
        // A Steer automation's run that waited its turn says why it could not join.
        AutomationRunStatus::Queued | AutomationRunStatus::Running => run.queued_reason.clone(),
        _ => None,
    }
}

/// What a run that waits its turn waits for, as a sentence of its own.
pub(crate) fn wait_note(run: &AutomationRun) -> Option<String> {
    let reason = run
        .queued_reason
        .as_ref()
        .filter(|_| run.status == AutomationRunStatus::Queued)?;
    let mut rest = reason.chars();
    let first = rest.next()?;
    Some(first.to_uppercase().chain(rest).collect())
}

/// What a `COMPLETED` run that was refused tool calls says: the agent reports success whatever it
/// could not do, so this is the only sign the work did not happen. `None` for every other run.
pub(crate) fn run_warning(run: &AutomationRun) -> Option<String> {
    if run.status != AutomationRunStatus::Completed || run.permission_denials == 0 {
        return None;
    }
    let calls = match run.permission_denials {
        1 => "1 tool call was".to_owned(),
        n => format!("{n} tool calls were"),
    };
    let named = run
        .refused_line()
        .map_or_else(String::new, |refused| format!(": {refused}"));
    Some(format!(
        "Reported success, but {calls} blocked by permissions{named}. Add the command to the automation's allowed commands, or give it more access."
    ))
}

/// The tone a run is drawn in: its status's, except a completed run that was blocked, which is a
/// warning.
pub(crate) fn run_tone(run: &AutomationRun) -> Tone {
    if run_warning(run).is_some() {
        Tone::Warning
    } else {
        run_status_tone(run.status)
    }
}

/// A run's status word: a quiet run (nothing to report) reads "Quiet" rather than "Completed".
pub(crate) const fn run_label(run: &AutomationRun) -> &'static str {
    if run.quiet && matches!(run.status, AutomationRunStatus::Completed) {
        "Quiet"
    } else {
        run_status_label(run.status)
    }
}

pub(crate) const fn run_status_label(status: AutomationRunStatus) -> &'static str {
    match status {
        AutomationRunStatus::Queued => "Queued",
        AutomationRunStatus::Running => "Running",
        AutomationRunStatus::Waiting => "Needs an answer",
        AutomationRunStatus::Completed => "Completed",
        AutomationRunStatus::Failed => "Failed",
        AutomationRunStatus::Cancelled => "Cancelled",
        AutomationRunStatus::Interrupted => "Interrupted",
        AutomationRunStatus::UsageLimited => "Usage limit",
        AutomationRunStatus::Skipped => "Skipped",
    }
}

pub(crate) const fn run_status_tone(status: AutomationRunStatus) -> Tone {
    match status {
        AutomationRunStatus::Queued | AutomationRunStatus::Skipped => Tone::Neutral,
        AutomationRunStatus::Running => Tone::Active,
        AutomationRunStatus::Completed => Tone::Success,
        AutomationRunStatus::Failed => Tone::Danger,
        AutomationRunStatus::Waiting
        | AutomationRunStatus::Cancelled
        | AutomationRunStatus::Interrupted
        | AutomationRunStatus::UsageLimited => Tone::Warning,
    }
}

pub(crate) const fn trigger_label(trigger: AutomationRunTrigger) -> &'static str {
    match trigger {
        AutomationRunTrigger::Schedule => "Scheduled",
        AutomationRunTrigger::CatchUp => "Catch-up",
        AutomationRunTrigger::RunNow => "Run now",
        AutomationRunTrigger::Resume => "Resumed after usage limit",
        AutomationRunTrigger::Webhook => "Webhook",
        AutomationRunTrigger::Issue => "Issue opened",
        AutomationRunTrigger::PullRequest => "Pull request opened",
    }
}

/// `at` relative to `now`, both Unix milliseconds: "in 3 h", "2 min ago", "just now". The amount
/// rounds to the nearest unit, and a value that would round up to the next unit moves to it
/// ("6 d 23 h" reads "in 7 d", never "in 6 d").
#[must_use]
pub fn relative_time(now: i64, at: i64) -> String {
    let delta = at.saturating_sub(now);
    let secs = delta.unsigned_abs() / 1000;
    let amount = match secs {
        0..=59 => None,
        60..=3569 => Some(format!("{} min", (secs + 30) / 60)),
        3570..=84_599 => Some(format!("{} h", (secs + 1800) / 3600)),
        _ => Some(format!("{} d", (secs + 43_200) / 86_400)),
    };
    match (amount, delta >= 0) {
        (None, true) => "in under a minute".to_owned(),
        (None, false) => "just now".to_owned(),
        (Some(amount), true) => format!("in {amount}"),
        (Some(amount), false) => format!("{amount} ago"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{
        ApprovalState, Automation, AutomationCreatedVia, AutomationDraft, AutomationSpec,
        ChatAccess, Destination, MisfirePolicy, NewAutomation, Weekday, Workspace, describe,
    };
    use ot_client::domain::{CheckoutId, CommandQuestion, NewCommandQuestion, RepositoryId};

    use super::*;
    use crate::automation_editor::AutomationExample;
    use crate::catalog::Catalog;
    use crate::client::FailureKind;
    use crate::route_toolbar::BreadcrumbView;

    pub(crate) const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    pub(crate) fn draft(name: &str) -> AutomationDraft {
        AutomationDraft {
            name: name.to_owned(),
            prompt: "Summarize yesterday's commits".to_owned(),
            driver: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("medium".to_owned()),
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            when_busy: Default::default(),
            compact_between_runs: true,
            workspace: Workspace::Checkout {
                repository_id: RepositoryId::new_v7(),
                checkout_id: CheckoutId::new_v7(),
            },
            spec: AutomationSpec::AtTime {
                time: "09:00".to_owned(),
                weekdays: Weekday::WEEKDAYS.to_vec(),
            },
            timezone: "Europe/London".to_owned(),
            misfire: MisfirePolicy::RunOnce,
            action: Default::default(),
            overlap: Default::default(),
            if_interrupted: Default::default(),
            agent_access: Default::default(),
            timeout_minutes: 15,
            notify_on_success: false,
            allowed_commands: Vec::new(),
            keep_worktrees: 5,
            keep_days: None,
            tags: Vec::new(),
        }
    }

    pub(crate) fn item(name: &str, created: i64, enabled: bool) -> AutomationListItem {
        let draft = draft(name);
        let new = NewAutomation {
            id: None,
            draft: draft.clone(),
            enabled,
            imported_cron: None,
            idempotency_key: None,
        };
        AutomationListItem {
            description: format!("{} ({})", describe(&new.draft.spec), draft.timezone),
            automation: Automation {
                id: AutomationId::new_v7(),
                draft,
                chat_id: None,
                anchor_at: UnixMillis(created),
                enabled,
                next_fire_at: enabled.then_some(UnixMillis(NOW + 3 * HOUR)),
                last_fired_at: None,
                imported_cron: None,
                created_via: AutomationCreatedVia::App,
                approval_state: ApprovalState::Approved,
                deleted_at: None,
                created_at: UnixMillis(created),
                updated_at: UnixMillis(created),
            },
            last_run: None,
            recent_runs: Vec::new(),
            overtaken_runs: Vec::new(),
            questions: Vec::new(),
            watch: None,
        }
    }

    pub(crate) fn run(
        automation: AutomationId,
        status: AutomationRunStatus,
        outcome: Option<&str>,
    ) -> AutomationRun {
        AutomationRun {
            id: AutomationRunId::new_v7(),
            automation_id: automation,
            trigger: AutomationRunTrigger::Schedule,
            status,
            chat_id: None,
            turn_id: None,
            checkout_id: None,
            checkout_path: None,
            scheduled_for: UnixMillis(NOW - 2 * HOUR),
            outcome: outcome.map(str::to_owned),
            usage_limit_window: None,
            usage_limit_resets_at: None,
            created_at: UnixMillis(NOW - 2 * HOUR),
            started_at: Some(UnixMillis(NOW - 2 * HOUR)),
            finished_at: Some(UnixMillis(NOW - 2 * HOUR + 90_000)),
            resume_of: None,
            held_reason: None,
            permission_denials: 0,
            refused_commands: Vec::new(),
            cost_usd: None,
            quiet: false,
            queued_reason: None,
            command: None,
            subject: None,
            tags: Vec::new(),
        }
    }

    /// The list's view with no repository or agent names known.
    pub(crate) fn view(screen: &AutomationsScreen) -> AutomationsView {
        screen.view(&ListContext {
            catalog: &Catalog::default(),
            setup: None,
            wake: None,
        })
    }

    fn screen() -> AutomationsScreen {
        let mut screen = AutomationsScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen
    }

    #[test]
    fn a_resumed_run_says_so_and_a_held_limit_says_why() {
        assert_eq!(
            trigger_label(AutomationRunTrigger::Resume),
            "Resumed after usage limit"
        );
        let automation = AutomationId::new_v7();
        let mut limited = run(automation, AutomationRunStatus::UsageLimited, None);
        limited.usage_limit_window = Some("five_hour".to_owned());
        assert_eq!(
            run_reason(&limited).as_deref(),
            Some("Usage limit reached (five_hour)")
        );
        limited.held_reason = Some("not resumed: the reset time is unknown".to_owned());
        assert_eq!(
            run_reason(&limited).as_deref(),
            Some("Usage limit reached (five_hour); not resumed: the reset time is unknown")
        );
    }

    #[test]
    fn relative_times_read_as_a_few_words() {
        assert_eq!(relative_time(NOW, NOW + 3 * HOUR), "in 3 h");
        assert_eq!(relative_time(NOW, NOW - 120_000), "2 min ago");
        assert_eq!(relative_time(NOW, NOW + 10_000), "in under a minute");
        assert_eq!(relative_time(NOW, NOW - 10_000), "just now");
        assert_eq!(relative_time(NOW, NOW + 50 * HOUR), "in 2 d");
        assert_eq!(relative_time(NOW, NOW - 26 * HOUR), "1 d ago");
    }

    #[test]
    fn relative_times_round_to_the_nearest_unit_and_promote_at_the_edges() {
        const MIN: i64 = 60_000;
        let at = |delta: i64| relative_time(NOW, NOW + delta);
        assert_eq!(at(59_999), "in under a minute");
        assert_eq!(at(MIN), "in 1 min");
        assert_eq!(at(89 * 1000), "in 1 min");
        assert_eq!(at(90 * 1000), "in 2 min");
        assert_eq!(at(59 * MIN + 29_000), "in 59 min");
        assert_eq!(at(59 * MIN + 30_000), "in 1 h", "never 60 min");
        assert_eq!(at(90 * MIN - 1000), "in 1 h");
        assert_eq!(at(90 * MIN), "in 2 h");
        assert_eq!(at(23 * HOUR + 29 * MIN), "in 23 h");
        assert_eq!(at(23 * HOUR + 30 * MIN), "in 1 d", "never 24 h");
        assert_eq!(at(35 * HOUR), "in 1 d");
        assert_eq!(at(36 * HOUR), "in 2 d");
        assert_eq!(at(6 * 24 * HOUR + 23 * HOUR), "in 7 d");
        assert_eq!(at(6 * 24 * HOUR + 11 * HOUR), "in 6 d");
        assert_eq!(relative_time(NOW, NOW - (6 * 24 + 23) * HOUR), "7 d ago");
    }

    #[test]
    fn opening_loads_and_follows_the_list_and_the_rows_say_when_and_how() {
        let mut screen = screen();
        let effects = screen.update(Event::Opened);
        assert_eq!(
            effects,
            [
                Effect::SubscribeAutomationList {
                    generation: 1,
                    delay: Duration::ZERO
                },
                Effect::LoadAutomations { generation: 1 }
            ]
        );
        assert_eq!(
            view(&screen).empty_message.as_deref(),
            None,
            "loading is not empty"
        );

        let mut daily = item("Daily digest", NOW - 2 * HOUR, true);
        daily.last_run = Some(run(
            daily.automation.id,
            AutomationRunStatus::Completed,
            None,
        ));
        let mut paused = item("Weekly sweep", NOW - 3 * HOUR, false);
        paused.last_run = Some(run(
            paused.automation.id,
            AutomationRunStatus::Skipped,
            Some("the previous run was still running"),
        ));
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![paused.clone(), daily.clone()],
        });
        let view = view(&screen);
        assert_eq!(view.enabled_count, 1);
        let [first, second] = view.rows.as_slice() else {
            panic!("two rows");
        };
        assert_eq!(first.name, "Daily digest", "newest first");
        assert_eq!(first.trigger_label, "Weekdays at 09:00");
        assert_eq!(first.next_run_label, "Next run in 3 h");
        let last = first.last_run.as_ref().expect("last run");
        assert_eq!(
            (
                last.status_label.as_str(),
                last.tone,
                last.when_label.as_str()
            ),
            ("Completed", Tone::Success, "2 h ago")
        );
        assert_eq!(second.next_run_label, "Disabled");
        let skipped = second.last_run.as_ref().expect("last run");
        assert_eq!(skipped.status_label, "Skipped");
        assert_eq!(
            skipped.reason.as_deref(),
            Some("the previous run was still running")
        );
    }

    #[test]
    fn a_live_change_replaces_the_row_and_a_deleted_one_leaves() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one.clone()],
        });
        let mut renamed = one.clone();
        renamed.automation.draft.name = "Renamed".to_owned();
        screen.update(Event::Changed {
            generation: 1,
            change: AutomationListChanged {
                event_id: 9,
                item: renamed,
            },
        });
        assert_eq!(view(&screen).rows[0].name, "Renamed");
        // A change from an older stream is ignored.
        let mut stale = one.clone();
        stale.automation.draft.name = "Old".to_owned();
        screen.update(Event::Changed {
            generation: 0,
            change: AutomationListChanged {
                event_id: 10,
                item: stale,
            },
        });
        assert_eq!(view(&screen).rows[0].name, "Renamed");
        let mut gone = one;
        gone.automation.deleted_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: 1,
            change: AutomationListChanged {
                event_id: 11,
                item: gone,
            },
        });
        assert!(view(&screen).rows.is_empty());
    }

    #[test]
    fn the_toggle_writes_once_and_is_blocked_offline() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, true);
        let id = one.automation.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one.clone()],
        });
        let tap = Event::ToggleTapped {
            automation_id: id,
            enabled: false,
        };
        assert_eq!(
            screen.update(tap.clone()),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::SetEnabled(false)
            }]
        );
        assert!(view(&screen).rows[0].toggling);
        assert!(!view(&screen).rows[0].can_toggle);
        assert_eq!(screen.update(tap), [], "one write at a time");
        let mut off = one;
        off.automation.enabled = false;
        off.automation.next_fire_at = None;
        screen.update(Event::Written { item: off });
        let row = &view(&screen).rows[0];
        assert!(!row.enabled && !row.toggling);
        assert_eq!(row.next_run_label, "Disabled");

        screen.set_online(false);
        let view = view(&screen);
        assert!(view.stale && !view.can_create);
        assert_eq!(
            view.rows[0].toggle_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
    }

    #[test]
    fn a_failed_toggle_is_an_error_toast_with_the_daemons_message_and_a_retry() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let one = item("One", NOW - HOUR, false);
        let id = one.automation.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![one],
        });
        screen.update(Event::ToggleTapped {
            automation_id: id,
            enabled: true,
        });
        let effects = screen.update(Event::WriteFailed {
            automation_id: id,
            failure: ClientFailure::new(FailureKind::Other, "checkout is gone"),
        });
        let view = view(&screen);
        assert_eq!(view.banner, None);
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not update the automation", "checkout is gone").with_retry(
                    "Retry",
                    Intent::SetAutomationEnabled {
                        automation_id: id.to_string(),
                        enabled: true,
                    },
                    RetryTarget::AutomationsList
                )
            )]
        );
        assert!(view.rows[0].can_toggle);
    }

    #[test]
    fn an_ended_stream_resubscribes_after_a_pause() {
        let mut screen = screen();
        screen.update(Event::Opened);
        assert_eq!(
            screen.update(Event::StreamEnded { generation: 1 }),
            [
                Effect::SubscribeAutomationList {
                    generation: 2,
                    delay: RESUBSCRIBE_DELAY
                },
                Effect::LoadAutomations { generation: 2 }
            ]
        );
    }

    #[test]
    fn a_pending_agent_automation_is_marked_and_cannot_be_toggled() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let mut waiting = item("Agent's", NOW - HOUR, false);
        waiting.automation.created_via = AutomationCreatedVia::Mcp;
        waiting.automation.approval_state = ApprovalState::Pending;
        let id = waiting.automation.id;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![waiting, item("Mine", NOW - 2 * HOUR, true)],
        });
        let view = view(&screen);
        let row = view
            .rows
            .iter()
            .find(|r| r.name == "Agent's")
            .unwrap_or_else(|| panic!("row"));
        assert!(row.approval_pending);
        assert_eq!(row.next_run_label, "Waiting for your approval");
        assert!(!row.can_toggle);
        assert!(row.toggle_disabled_reason.is_some());
        assert!(
            view.rows
                .iter()
                .any(|r| r.name == "Mine" && !r.approval_pending)
        );
        assert_eq!(
            screen.update(Event::ToggleTapped {
                automation_id: id,
                enabled: true
            }),
            [],
            "the daemon would refuse it; the list does not ask"
        );
    }

    #[test]
    fn an_imported_automation_shows_its_cron() {
        let mut screen = screen();
        screen.update(Event::Opened);
        let mut imported = item("Nightly (v1)", NOW - HOUR, false);
        imported.automation.imported_cron = Some("0 3 1 * *".to_owned());
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![imported],
        });
        assert_eq!(
            view(&screen).rows[0].imported_cron.as_deref(),
            Some("0 3 1 * *")
        );
    }

    fn watching() -> AutomationsScreen {
        let mut screen = screen();
        screen.set_notify(Some(NotifyPrefs::default()));
        assert!(screen.is_watching());
        screen
    }

    fn changed(screen: &mut AutomationsScreen, item: AutomationListItem) -> Vec<Effect> {
        let generation = screen.sub_generation;
        screen.update(Event::Changed {
            generation,
            change: AutomationListChanged { event_id: 1, item },
        })
    }

    fn with_run(
        mut row: AutomationListItem,
        status: AutomationRunStatus,
        chat: Option<ot_client::domain::ChatId>,
    ) -> AutomationListItem {
        let mut run = run(row.automation.id, status, Some("exit code 2"));
        run.chat_id = chat;
        row.last_run = Some(run);
        row
    }

    #[test]
    fn a_run_settling_after_the_load_notifies_once_and_points_at_its_chat() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let row = item("Nightly", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![row.clone()],
        });
        let chat = ot_client::domain::ChatId::new_v7();
        let running = with_run(row.clone(), AutomationRunStatus::Running, Some(chat));
        assert_eq!(changed(&mut screen, running.clone()), []);
        let mut failed = running;
        if let Some(run) = failed.last_run.as_mut() {
            run.status = AutomationRunStatus::Failed;
        }
        let run_id = failed.last_run.as_ref().map(|r| r.id).expect("run");
        let effects = changed(&mut screen, failed.clone());
        assert_eq!(
            effects[0],
            Effect::Notify {
                id: run_id.to_string(),
                title: "Nightly failed".to_owned(),
                body: "exit code 2".to_owned(),
                chat_id: Some(chat),
            }
        );
        // The same news is a sticky error toast that opens the chat.
        let expected = Toast::error("Nightly failed", "exit code 2")
            .with_key(format!("automation-run-{run_id}"))
            .with_link("Open chat", ToastLink::Chat(chat));
        assert_eq!(effects[1..], [Effect::NewsToast(expected)]);
        assert_eq!(
            changed(&mut screen, failed),
            [],
            "an unrelated change that carries the same last run is not news"
        );
    }

    #[test]
    fn runs_settled_before_the_load_do_not_notify() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let old = with_run(
            item("Nightly", NOW - HOUR, true),
            AutomationRunStatus::Failed,
            None,
        );
        // A change that beats the load is not known to be new either.
        assert_eq!(changed(&mut screen, old.clone()), []);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![old.clone()],
        });
        assert_eq!(changed(&mut screen, old.clone()), []);
        // After a reconnect the new load is the baseline again: nothing floods.
        screen.set_online(false);
        screen.set_online(true);
        screen.update(Event::Refresh);
        let missed = with_run(old, AutomationRunStatus::Failed, None);
        screen.update(Event::Loaded {
            generation: 2,
            items: vec![missed.clone()],
        });
        assert_eq!(changed(&mut screen, missed), []);
    }

    #[test]
    fn a_run_behind_a_newer_one_notifies_and_again_when_it_was_resumed() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let row = item("Deploy", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![row.clone()],
        });
        let mut row = with_run(row, AutomationRunStatus::Queued, None);
        let failed = run(
            row.automation.id,
            AutomationRunStatus::Failed,
            Some("exit 1"),
        );
        row.overtaken_runs = vec![failed];
        assert!(matches!(
            changed(&mut screen, row.clone()).as_slice(),
            [Effect::Notify { title, .. }, Effect::NewsToast(_)] if title == "Deploy failed"
        ));
        assert_eq!(changed(&mut screen, row.clone()), []);
        row.overtaken_runs[0].finished_at = Some(UnixMillis(NOW));
        row.overtaken_runs[0].status = AutomationRunStatus::Interrupted;
        assert!(matches!(
            changed(&mut screen, row).as_slice(),
            [Effect::Notify { title, .. }, Effect::NewsToast(_)]
                if title == "Deploy was interrupted"
        ));
    }

    #[test]
    fn a_question_notifies_once_even_when_it_was_asked_while_disconnected() {
        let asked = |row: &mut AutomationListItem, name: &str| {
            row.questions.push(CommandQuestion {
                question: NewCommandQuestion {
                    run_id: AutomationRunId::new_v7(),
                    name: name.to_owned(),
                    title: format!("{name} it?"),
                    choices: vec!["yes".to_owned(), "no".to_owned()],
                    deadline: None,
                },
                asked_at: UnixMillis(NOW),
                answer: None,
            });
        };
        let mut screen = watching();
        screen.update(Event::Opened);
        let mut row = item("Deploy", NOW - HOUR, true);
        asked(&mut row, "Build");
        let load = |screen: &mut AutomationsScreen, generation, row: &AutomationListItem| {
            screen.update(Event::Loaded {
                generation,
                items: vec![row.clone()],
            })
        };
        assert_eq!(
            load(&mut screen, 1, &row),
            [],
            "open before this client was"
        );
        asked(&mut row, "Ship");
        let effects = changed(&mut screen, row.clone());
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Notify { title, body, chat_id: None, .. }, Effect::NewsToast(_)]
                    if title == "Deploy needs an answer" && body == "Ship it? (yes / no)"
            ),
            "{effects:?}"
        );
        assert_eq!(changed(&mut screen, row.clone()), []);

        screen.set_online(false);
        screen.set_online(true);
        screen.update(Event::Refresh);
        asked(&mut row, "Tag");
        let effects = load(&mut screen, 2, &row);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::Notify { body, .. }, Effect::NewsToast(_)] if body.starts_with("Tag it?")
            ),
            "{effects:?}"
        );
        screen.set_notify(Some(NotifyPrefs {
            enabled: false,
            ..NotifyPrefs::default()
        }));
        asked(&mut row, "Tell");
        assert_eq!(changed(&mut screen, row), []);
    }

    #[test]
    fn a_success_notifies_only_by_opt_in_and_a_limit_only_once_held() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let quiet = item("Quiet", NOW - HOUR, true);
        let mut loud = item("Loud", NOW - 2 * HOUR, true);
        loud.automation.draft.notify_on_success = true;
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![quiet.clone(), loud.clone()],
        });
        assert_eq!(
            changed(
                &mut screen,
                with_run(quiet.clone(), AutomationRunStatus::Completed, None)
            ),
            []
        );
        let effects = changed(
            &mut screen,
            with_run(loud, AutomationRunStatus::Completed, None),
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::Notify { title, .. }, Effect::NewsToast(_)] if title == "Loud finished"
        ));

        let mut limited = with_run(
            item("Limited", NOW - 3 * HOUR, true),
            AutomationRunStatus::UsageLimited,
            None,
        );
        assert_eq!(
            changed(&mut screen, limited.clone()),
            [],
            "the daemon may still resume it"
        );
        if let Some(run) = limited.last_run.as_mut() {
            run.held_reason = Some("not resumed: the reset is a day away".to_owned());
        }
        assert!(matches!(
            changed(&mut screen, limited).as_slice(),
            [Effect::Notify { title, body, .. }, Effect::NewsToast(_)]
                if title == "Limited hit a usage limit" && body.contains("a day away")
        ));
    }

    #[test]
    fn nothing_notifies_while_off_but_runs_are_still_counted_as_seen() {
        let mut screen = watching();
        screen.update(Event::Opened);
        let row = item("Nightly", NOW - HOUR, true);
        screen.update(Event::Loaded {
            generation: 1,
            items: vec![row.clone()],
        });
        screen.set_notify(Some(NotifyPrefs {
            enabled: false,
            ..NotifyPrefs::default()
        }));
        assert!(!screen.is_watching());
        let failed = with_run(row, AutomationRunStatus::Failed, None);
        assert_eq!(changed(&mut screen, failed.clone()), []);
        screen.set_notify(Some(NotifyPrefs::default()));
        assert_eq!(
            changed(&mut screen, failed),
            [],
            "turning it on later does not announce the past"
        );
        screen.set_notify(None);
        assert!(!screen.is_watching());
    }

    #[test]
    fn watching_follows_the_list_without_it_being_on_screen() {
        let mut screen = watching();
        assert_eq!(
            screen.watch(),
            [
                Effect::SubscribeAutomationList {
                    generation: 1,
                    delay: Duration::ZERO
                },
                Effect::LoadAutomations { generation: 1 }
            ]
        );
        screen.update(Event::Loaded {
            generation: 1,
            items: Vec::new(),
        });
        screen.update(Event::Subscribed { generation: 1 });
        assert_eq!(screen.watch(), [], "already live");
    }

    #[test]
    fn a_completed_run_the_cli_blocked_is_a_warning_in_the_history_and_the_list() {
        let id = AutomationId::new_v7();
        let mut blocked = run(id, AutomationRunStatus::Completed, None);
        // Nothing blocked: a plain success.
        assert_eq!(run_warning(&blocked), None);
        assert_eq!(run_tone(&blocked), Tone::Success);
        assert_eq!(run_reason(&blocked), None);

        blocked.permission_denials = 2;
        let warning = run_warning(&blocked).expect("warns");
        assert!(warning.contains("2 tool calls were blocked"), "{warning}");
        assert_eq!(run_tone(&blocked), Tone::Warning);
        assert_eq!(run_reason(&blocked), Some(warning.clone()));
        let last = last_run_view(&blocked, NOW);
        assert_eq!(last.status_label, "Completed");
        assert_eq!(last.tone, Tone::Warning);
        assert_eq!(last.reason, Some(warning));

        blocked.permission_denials = 1;
        assert!(run_warning(&blocked).is_some_and(|w| w.contains("1 tool call was blocked")));
        blocked.permission_denials = 3;
        blocked.refused_commands = vec!["git fetch".to_owned(), "gh pr list".to_owned()];
        let named = "blocked by permissions: `git fetch`, `gh pr list` and 1 more. Add";
        assert!(run_warning(&blocked).is_some_and(|w| w.contains(named)));
        // A failure already says so; the count adds nothing.
        let mut failed = run(id, AutomationRunStatus::Failed, Some("boom"));
        failed.permission_denials = 3;
        assert_eq!(run_warning(&failed), None);
        assert_eq!(run_tone(&failed), Tone::Danger);
        assert_eq!(run_reason(&failed).as_deref(), Some("boom"));
        failed.refused_commands = vec!["git fetch".to_owned()];
        assert_eq!(
            run_reason(&failed).as_deref(),
            Some("boom. Refused: `git fetch` and 2 more")
        );
        failed.status = AutomationRunStatus::Cancelled;
        assert_eq!(
            run_reason(&failed).as_deref(),
            Some("Refused: `git fetch` and 2 more")
        );
    }

    // ----- the list's tabs, filters, groups, sort and row menu -----

    #[test]
    fn only_enabled_automations_of_the_wanted_repositories_count() {
        let (on, off, elsewhere) = (
            item("on", 1, true),
            item("off", 2, false),
            item("x", 3, true),
        );
        let mine = [
            on.automation.draft.workspace.repository_id(),
            off.automation.draft.workspace.repository_id(),
        ];
        assert_eq!(screen().enabled_where(|_| true), None, "not loaded yet");
        let screen = loaded(vec![on, off, elsewhere]);
        assert_eq!(screen.enabled_where(|id| mine.contains(&id)), Some(1));
    }

    fn loaded(items: Vec<AutomationListItem>) -> AutomationsScreen {
        let mut screen = screen();
        screen.update(Event::Opened);
        screen.update(Event::Loaded {
            generation: 1,
            items,
        });
        screen
    }

    fn send(screen: &mut AutomationsScreen, input: AutomationsInput) -> Vec<Effect> {
        screen.update(Event::Input(input))
    }

    fn names(view: &AutomationsView) -> Vec<&str> {
        view.rows.iter().map(|r| r.name.as_str()).collect()
    }

    fn row<'a>(view: &'a AutomationsView, name: &str) -> &'a AutomationRowView {
        view.rows
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("no row {name}"))
    }

    fn next_in(mut item: AutomationListItem, hours: i64) -> AutomationListItem {
        item.automation.next_fire_at = Some(UnixMillis(NOW + hours * HOUR));
        item
    }

    fn last(mut item: AutomationListItem, status: AutomationRunStatus) -> AutomationListItem {
        let mut last = run(item.automation.id, status, Some("exit code 2"));
        last.chat_id = Some(ot_client::domain::ChatId::new_v7());
        item.recent_runs = vec![status];
        item.last_run = Some(last);
        item
    }

    fn pending(name: &str) -> AutomationListItem {
        let mut item = item(name, NOW - HOUR, false);
        item.automation.created_via = AutomationCreatedVia::Mcp;
        item.automation.approval_state = ApprovalState::Pending;
        item
    }

    fn blocked(name: &str) -> AutomationListItem {
        let mut item = last(item(name, NOW - HOUR, true), AutomationRunStatus::Completed);
        if let Some(run) = item.last_run.as_mut() {
            run.permission_denials = 2;
        }
        item
    }

    /// One automation in each state: two need you, one runs, two are up next, one is paused.
    fn every_state() -> Vec<AutomationListItem> {
        vec![
            next_in(item("Later", NOW - HOUR, true), 5),
            pending("Agent's"),
            last(
                item("Broken", NOW - HOUR, true),
                AutomationRunStatus::Failed,
            ),
            last(item("Busy", NOW - HOUR, true), AutomationRunStatus::Running),
            next_in(item("Soon", NOW - HOUR, true), 1),
            item("Off", NOW - HOUR, false),
            blocked("Blocked"),
        ]
    }

    #[test]
    fn rows_group_into_needs_you_running_up_next_and_paused() {
        let screen = loaded(every_state());
        let view = view(&screen);
        let groups: Vec<(Option<AutomationsGroup>, Vec<&str>)> = view
            .groups
            .iter()
            .map(|g| (g.group, g.rows.iter().map(|r| r.name.as_str()).collect()))
            .collect();
        assert_eq!(
            groups,
            [
                (
                    Some(AutomationsGroup::NeedsYou),
                    vec!["Blocked", "Broken", "Agent's"]
                ),
                (Some(AutomationsGroup::Running), vec!["Busy"]),
                (Some(AutomationsGroup::UpNext), vec!["Soon", "Later"],),
                (Some(AutomationsGroup::Paused), vec!["Off"]),
            ],
            "Up next is soonest first; an automation with no next run sorts after, by name"
        );
        let labels: Vec<&str> = view.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["Needs you", "Running", "Up next", "Paused"]);
        assert!(view.groups.iter().all(|g| g.show_header));
        assert_eq!(view.groups[0].count, 3);
        assert_eq!(view.groups[0].tone, Tone::Warning);
        assert_eq!(
            names(&view),
            [
                "Blocked", "Broken", "Agent's", "Busy", "Soon", "Later", "Off"
            ],
            "the flat rows follow the groups"
        );
        assert_eq!(row(&view, "Broken").dot_tone, Tone::Danger);
        assert_eq!(row(&view, "Agent's").dot_tone, Tone::Warning);
        assert_eq!(row(&view, "Busy").dot_tone, Tone::Active);
        assert_eq!(row(&view, "Soon").dot_tone, Tone::Success);
        assert_eq!(row(&view, "Off").dot_tone, Tone::Neutral);
    }

    #[test]
    fn an_unapproved_agent_automation_needs_you_with_a_locked_toggle() {
        let screen = loaded(vec![pending("Agent's"), item("Mine", NOW, true)]);
        let view = view(&screen);
        let agents = row(&view, "Agent's");
        assert_eq!(agents.group, AutomationsGroup::NeedsYou);
        assert!(agents.toggle_locked && agents.made_by_agent && !agents.can_toggle);
        assert_eq!(
            agents.toggle_disabled_reason.as_deref(),
            Some(APPROVE_FIRST)
        );
        assert_eq!(
            agents.last_run_note.text,
            "Made by an agent: approve it to start"
        );
        let mine = row(&view, "Mine");
        assert!(!mine.toggle_locked && mine.can_toggle);
    }

    #[test]
    fn the_row_keys_carry_what_e_r_and_d_send_only_while_each_can_run() {
        let mut screen = loaded(vec![
            pending("Agent's"),
            item("On", NOW, true),
            item("Off", NOW, false),
        ]);
        let view = view(&screen);
        let on = row(&view, "On");
        let send = |input| Intent::Automations { input };
        assert_eq!(
            on.toggle_key,
            Some(Intent::SetAutomationEnabled {
                automation_id: on.id.clone(),
                enabled: false,
            })
        );
        assert_eq!(
            on.run_now_key,
            Some(send(AutomationsInput::RunNow {
                automation_id: on.id.clone()
            }))
        );
        assert_eq!(
            on.duplicate_key,
            Some(send(AutomationsInput::Duplicate {
                automation_id: on.id.clone()
            }))
        );
        let off = row(&view, "Off");
        assert!(matches!(
            off.toggle_key,
            Some(Intent::SetAutomationEnabled { enabled: true, .. })
        ));
        let agents = row(&view, "Agent's");
        assert!(
            agents.toggle_key.is_none() && agents.run_now_key.is_none(),
            "E and R wait for the approval"
        );
        assert!(agents.duplicate_key.is_some());
        let hints: Vec<&str> = view.key_hints.iter().map(|h| h.keys.as_str()).collect();
        assert_eq!(hints, ["J K", "\u{21b5}", "E", "R", "D", "N", "/"]);

        screen.set_online(false);
        let offline = super::tests::view(&screen);
        assert!(offline.rows.iter().all(|r| r.toggle_key.is_none()
            && r.run_now_key.is_none()
            && r.duplicate_key.is_none()));
    }

    #[test]
    fn each_tab_shows_its_rows_and_counts_exactly_them() {
        let mut screen = loaded(every_state());
        let expected: [(AutomationsTab, &[&str]); 4] = [
            (
                AutomationsTab::All,
                &[
                    "Blocked", "Broken", "Agent's", "Busy", "Soon", "Later", "Off",
                ],
            ),
            (AutomationsTab::NeedsYou, &["Blocked", "Broken", "Agent's"]),
            (
                AutomationsTab::Enabled,
                &["Blocked", "Broken", "Busy", "Soon", "Later"],
            ),
            (AutomationsTab::Paused, &["Off"]),
        ];
        for (tab, rows) in expected {
            send(&mut screen, AutomationsInput::SetTab { tab });
            let view = view(&screen);
            assert_eq!(view.tab, tab);
            assert_eq!(names(&view), rows, "{tab:?}");
            let i = AutomationsTab::ALL
                .iter()
                .position(|t| *t == tab)
                .unwrap_or(0);
            assert!(view.tabs[i].selected);
            assert_eq!(view.tabs[i].count, Some(rows.len() as u32), "{tab:?}");
        }
        let tabs = view(&screen).tabs;
        let labels: Vec<&str> = tabs.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["All", "Needs you", "Enabled", "Paused"]);
    }

    #[test]
    fn tab_counts_follow_the_filters() {
        let mut screen = loaded(every_state());
        send(
            &mut screen,
            AutomationsInput::SetFilter {
                text: "  b ".to_owned(),
            },
        );
        for tab in AutomationsTab::ALL {
            send(&mut screen, AutomationsInput::SetTab { tab });
            let view = view(&screen);
            let i = AutomationsTab::ALL
                .iter()
                .position(|t| *t == tab)
                .unwrap_or(0);
            assert_eq!(view.tabs[i].count, Some(view.rows.len() as u32), "{tab:?}");
        }
        send(
            &mut screen,
            AutomationsInput::SetTab {
                tab: AutomationsTab::All,
            },
        );
        assert_eq!(names(&view(&screen)), ["Blocked", "Broken", "Busy"]);
    }

    #[test]
    fn the_repository_filter_keeps_that_repositorys_automations() {
        let mut a = item("In apex", NOW, true);
        let mut b = item("In web", NOW, true);
        let apex = a.automation.draft.workspace.repository_id();
        let web = b.automation.draft.workspace.repository_id();
        a.automation.draft.name = "In apex".to_owned();
        b.automation.draft.name = "In web".to_owned();
        let mut catalog = Catalog::default();
        let repo = |id, name: &str| ot_client::domain::Repository {
            id,
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        };
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![repo(apex, "apex"), repo(web, "web")],
        });
        let mut screen = loaded(vec![a, b]);
        let cx = ListContext {
            catalog: &catalog,
            setup: None,
            wake: None,
        };
        let view = screen.view(&cx);
        assert_eq!(row(&view, "In apex").repository_label, "apex");
        assert_eq!(
            row(&view, "In apex").meta_label,
            "Weekdays at 09:00 \u{b7} apex \u{b7} claude"
        );
        let filter = &view.filters[0];
        assert_eq!(filter.kind, AutomationsFilterKind::Repository);
        let choices: Vec<&str> = filter.choices.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(choices, ["Any repository", "apex", "web"]);
        assert!(!filter.active && filter.choices[0].selected);

        send(&mut screen, filter.choices[2].input.clone());
        let view = screen.view(&cx);
        assert_eq!(names(&view), ["In web"]);
        assert_eq!(view.filters[0].value.as_deref(), Some("web"));
        assert!(view.filters[0].active && view.can_clear_filters);
        assert_eq!(view.tabs[0].count, Some(1));
        // Filtering by name finds a repository too.
        send(
            &mut screen,
            AutomationsInput::SetRepository {
                repository_id: None,
            },
        );
        send(
            &mut screen,
            AutomationsInput::SetFilter {
                text: "APEX".to_owned(),
            },
        );
        assert_eq!(names(&screen.view(&cx)), ["In apex"]);
    }

    #[test]
    fn the_agent_filter_keeps_that_agents_automations() {
        let claude = item("Claude's", NOW, true);
        let mut codex = item("Codex's", NOW, true);
        codex.automation.draft.driver = "codex".to_owned();
        let mut screen = loaded(vec![claude, codex]);
        let all = view(&screen);
        assert_eq!(row(&all, "Codex's").agent_label, "codex");
        let choices: Vec<&str> = all.filters[1]
            .choices
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(choices, ["Any agent", "claude", "codex"]);
        send(
            &mut screen,
            AutomationsInput::SetAgent {
                driver: Some("codex".to_owned()),
            },
        );
        let filtered = view(&screen);
        assert_eq!(names(&filtered), ["Codex's"]);
        assert_eq!(filtered.filters[1].value.as_deref(), Some("codex"));
        send(&mut screen, AutomationsInput::SetAgent { driver: None });
        assert_eq!(view(&screen).rows.len(), 2);
    }

    #[test]
    fn a_command_row_names_no_agent_and_is_read_only_on_a_paired_device() {
        let mut one = item("Build", NOW - HOUR, true);
        one.automation.draft.action = ot_client::domain::AutomationAction::Command {
            command: "make release".to_owned(),
        };
        one.automation.draft.driver = String::new();
        let mut screen = AutomationsScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen.upsert(one);
        let row = view(&screen).rows[0].clone();
        assert_eq!(row.agent_label, "Command");
        let enabled = |row: &AutomationRowView| -> Vec<(String, bool)> {
            row.menu
                .iter()
                .map(|a| (a.label.clone(), a.enabled()))
                .collect()
        };
        assert!(enabled(&row).iter().all(|(_, on)| *on));

        screen.set_remote(true);
        let row = view(&screen).rows[0].clone();
        assert_eq!(
            enabled(&row),
            [
                ("Open".to_owned(), true),
                ("Run now".to_owned(), true),
                ("Edit".to_owned(), false),
                ("Duplicate".to_owned(), false),
                ("Delete".to_owned(), false),
            ]
        );
        assert!(row.can_toggle && row.duplicate_key.is_none());
    }

    #[test]
    fn made_by_an_agent_is_a_toggle_and_clear_filters_resets_every_filter() {
        let mut approved = item("Agent approved", NOW, true);
        approved.automation.created_via = AutomationCreatedVia::Mcp;
        let mut screen = loaded(vec![approved, pending("Agent's"), item("Mine", NOW, true)]);
        let toggle = view(&screen).filters[2].clone();
        assert_eq!(toggle.kind, AutomationsFilterKind::MadeByAgent);
        assert!(!toggle.active && toggle.choices.is_empty());
        send(
            &mut screen,
            toggle
                .toggle
                .clone()
                .unwrap_or(AutomationsInput::ClearFilters),
        );
        let view_on = view(&screen);
        assert_eq!(names(&view_on), ["Agent's", "Agent approved"]);
        assert!(view_on.filters[2].active);
        assert_eq!(
            view_on.filters[2].toggle,
            Some(AutomationsInput::SetMadeByAgent { on: false })
        );

        send(
            &mut screen,
            AutomationsInput::SetTab {
                tab: AutomationsTab::Enabled,
            },
        );
        send(
            &mut screen,
            AutomationsInput::SetFilter {
                text: "zzz".to_owned(),
            },
        );
        let empty = view(&screen);
        assert!(empty.rows.is_empty());
        let state = empty.empty.clone().expect("an empty state");
        assert_eq!(state.kind, AutomationsEmptyKind::NoMatch);
        assert_eq!(
            state.message,
            "No enabled automation matches the text \u{201c}zzz\u{201d} and made by an agent."
        );
        assert_eq!(
            state.actions.iter().map(|a| &a.intent).collect::<Vec<_>>(),
            [&Intent::Automations {
                input: AutomationsInput::ClearFilters
            }]
        );
        send(&mut screen, AutomationsInput::ClearFilters);
        let cleared = view(&screen);
        assert!(!cleared.can_clear_filters && cleared.filter.is_empty());
        assert_eq!(cleared.tab, AutomationsTab::Enabled, "the tab stays");
        assert_eq!(names(&cleared), ["Agent approved", "Mine"]);
    }

    #[test]
    fn with_no_automation_the_list_is_the_first_run_screen_with_examples() {
        let screen = loaded(Vec::new());
        let v = view(&screen);
        let state = v.empty.expect("an empty state");
        assert_eq!(state.kind, AutomationsEmptyKind::FirstRun);
        assert_eq!(state.title, "No automations yet");
        assert!(!state.message.is_empty());
        assert_eq!(
            state.actions.iter().map(|a| &a.intent).collect::<Vec<_>>(),
            [&Intent::OpenAutomationEditor {
                automation_id: None
            }]
        );
        assert_eq!(state.examples_title, "Start from an example");
        assert_eq!(state.examples.len(), AutomationExample::ALL.len());
        let first = &state.examples[0];
        assert_eq!(first.title, "Morning briefing");
        assert_eq!(first.timing_label, "Weekdays at 09:00");
        assert_eq!(
            first.action.intent,
            Intent::OpenAutomationExample {
                example: AutomationExample::MorningBriefing
            }
        );
        assert!(state.examples.iter().all(|e| e.action.enabled()));

        // Offline, the buttons say why they cannot be used.
        let mut offline = loaded(Vec::new());
        offline.set_online(false);
        let state = view(&offline).empty.expect("an empty state");
        assert!(state.actions.iter().all(|a| !a.enabled()));
        assert!(state.examples.iter().all(|e| !e.action.enabled()));
    }

    #[test]
    fn no_match_names_every_filter_in_the_way() {
        let mine = item("Mine", NOW, true);
        let repository = mine.automation.draft.workspace.repository_id();
        let mut screen = loaded(vec![mine]);
        send(
            &mut screen,
            AutomationsInput::SetRepository {
                repository_id: Some(repository.to_string()),
            },
        );
        send(
            &mut screen,
            AutomationsInput::SetAgent {
                driver: Some("codex".to_owned()),
            },
        );
        send(
            &mut screen,
            AutomationsInput::SetTab {
                tab: AutomationsTab::Paused,
            },
        );
        let state = view(&screen).empty.expect("an empty state");
        assert_eq!(state.kind, AutomationsEmptyKind::NoMatch);
        assert_eq!(state.title, "Nothing matches these filters");
        assert_eq!(
            state.message,
            "No paused automation matches the repository Unknown repository and the agent codex."
        );
    }

    #[test]
    fn an_empty_tab_says_so_without_filters() {
        let mut screen = loaded(vec![item("Mine", NOW, true)]);
        send(
            &mut screen,
            AutomationsInput::SetTab {
                tab: AutomationsTab::Paused,
            },
        );
        let view = view(&screen);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No automation is paused.")
        );
        let state = view.empty.expect("an empty state");
        assert_eq!(state.kind, AutomationsEmptyKind::EmptyTab);
        assert!(state.actions.is_empty() && state.examples.is_empty());
        assert!(view.groups.is_empty());
    }

    #[test]
    fn sort_orders_rows_within_groups_and_ungrouped_is_one_headerless_group() {
        let mut ran_early = last(item("Bravo", NOW, true), AutomationRunStatus::Completed);
        if let Some(run) = ran_early.last_run.as_mut() {
            run.finished_at = Some(UnixMillis(NOW - 5 * HOUR));
        }
        let ran_late = last(item("alpha", NOW, true), AutomationRunStatus::Completed);
        let never = next_in(item("Charlie", NOW, true), 1);
        let mut screen = loaded(vec![next_in(ran_early, 2), next_in(ran_late, 9), never]);

        assert_eq!(
            names(&view(&screen)),
            ["Charlie", "Bravo", "alpha"],
            "next run"
        );
        send(
            &mut screen,
            AutomationsInput::SetSort {
                sort: AutomationsSort::Name,
            },
        );
        assert_eq!(
            names(&view(&screen)),
            ["alpha", "Bravo", "Charlie"],
            "name, any case"
        );
        send(
            &mut screen,
            AutomationsInput::SetSort {
                sort: AutomationsSort::LastRun,
            },
        );
        assert_eq!(
            names(&view(&screen)),
            ["alpha", "Bravo", "Charlie"],
            "most recent run first, never run last"
        );

        send(
            &mut screen,
            AutomationsInput::SetGroupBy {
                group_by: AutomationsGroupBy::None,
            },
        );
        let view = view(&screen);
        let [group] = view.groups.as_slice() else {
            panic!("one group");
        };
        assert!(!group.show_header && group.group.is_none());
        assert_eq!(group.count, 3);
        assert_eq!(view.toolbar.menus[0].label, "Group: No grouping");
        assert_eq!(view.toolbar.menus[1].label, "Sort: Last run");
        assert!(view.sort_choices[2].selected && view.group_choices[1].selected);
    }

    #[test]
    fn the_footer_says_runs_happen_here_and_when_the_mac_next_wakes() {
        use ot_client::WakeSetting;
        let screen = screen();
        let at = |wake: Option<&WakeSetting>| {
            screen
                .view(&ListContext {
                    catalog: &Catalog::default(),
                    setup: None,
                    wake,
                })
                .footer_note
        };
        assert_eq!(at(None), "Runs happen on this Mac, only while it is awake.");
        let on = WakeSetting {
            enabled: true,
            supported: true,
            next_wake_at: Some(UnixMillis(NOW + 3 * HOUR)),
            error: None,
        };
        assert_eq!(
            at(Some(&on)),
            "Runs happen on this Mac. It wakes for the next one in 3 h."
        );
        let idle = WakeSetting {
            next_wake_at: None,
            ..on.clone()
        };
        assert_eq!(
            at(Some(&idle)),
            "Runs happen on this Mac. It wakes for each one; none is coming up."
        );
        let refused = WakeSetting {
            error: Some("needs an administrator".to_owned()),
            ..on.clone()
        };
        assert_eq!(
            at(Some(&refused)),
            "Runs happen on this Mac, only while it is awake: it could not set a wake."
        );
        let off = WakeSetting {
            enabled: false,
            ..on
        };
        assert_eq!(
            at(Some(&off)),
            "Runs happen on this Mac, only while it is awake."
        );
        let view = view(&screen);
        assert_eq!(view.footer_link.label, "Wake settings");
        assert_eq!(
            view.footer_link.intent,
            Intent::OpenSettingsPage {
                page: crate::settings::SettingsPage::General
            }
        );
        assert_eq!(view.key_hints[5].label, "new automation");
    }

    #[test]
    fn the_toolbar_has_the_title_group_sort_and_new_automation() {
        let mut screen = loaded(Vec::new());
        let toolbar = view(&screen).toolbar;
        assert_eq!(
            toolbar
                .breadcrumb
                .as_ref()
                .map(BreadcrumbView::text)
                .as_deref(),
            Some("Automations")
        );
        let entries: Vec<&str> = toolbar.menus[1]
            .entries
            .iter()
            .map(|e| e.label.as_str())
            .collect();
        assert_eq!(entries, ["Next run", "Name", "Last run"]);
        let primary = toolbar.primary.expect("primary");
        assert_eq!(primary.action.label, "New automation");
        assert_eq!(
            primary.action.intent,
            Intent::OpenAutomationEditor {
                automation_id: None
            }
        );
        assert!(primary.action.enabled());
        screen.set_online(false);
        assert_eq!(
            view(&screen)
                .toolbar
                .primary
                .map(|p| p.action.disabled_reason),
            Some(Some(OFFLINE_REASON.to_owned()))
        );
    }

    #[test]
    fn every_row_menu_has_its_state_action_then_the_same_four() {
        let screen = loaded(every_state());
        let view = view(&screen);
        for row in &view.rows {
            let labels: Vec<&str> = row.menu.iter().map(|a| a.label.as_str()).collect();
            assert_eq!(
                labels[1..],
                ["Run now", "Edit", "Duplicate", "Delete"],
                "{}",
                row.name
            );
        }
        let first = |name: &str| row(&view, name).menu[0].clone();
        assert_eq!(first("Agent's").label, "Review and approve");
        assert!(matches!(
            first("Agent's").intent,
            Intent::OpenAutomation { .. }
        ));
        assert_eq!(first("Busy").label, "Open run");
        assert!(matches!(
            first("Busy").intent,
            Intent::OpenChat { chat_id: Some(_) }
        ));
        assert_eq!(first("Broken").label, "Open thread");
        assert_eq!(first("Blocked").label, "Open thread");
        assert_eq!(first("Soon").label, "Open");
        assert_eq!(first("Off").label, "Open");
        assert_eq!(
            row(&view, "Agent's").menu[1].disabled_reason.as_deref(),
            Some(APPROVE_FIRST),
            "an unapproved automation cannot run"
        );
        assert!(
            row(&view, "Soon")
                .menu
                .iter()
                .all(ToolbarActionView::enabled)
        );
    }

    #[test]
    fn the_last_run_note_and_history_strip_say_how_it_went() {
        let mut broken = last(item("Broken", NOW, true), AutomationRunStatus::Failed);
        broken.recent_runs = vec![
            AutomationRunStatus::Completed,
            AutomationRunStatus::Skipped,
            AutomationRunStatus::Failed,
        ];
        let mut full = blocked("Blocked");
        full.recent_runs = vec![AutomationRunStatus::Failed; 8];
        full.recent_runs.push(AutomationRunStatus::Completed);
        let screen = loaded(vec![broken, full, item("Fresh", NOW, true)]);
        let view = view(&screen);

        let broken = row(&view, "Broken");
        assert_eq!(broken.last_run_note.text, "Failed 2 h ago: exit code 2");
        assert_eq!(broken.last_run_note.tone, Tone::Danger);
        assert_eq!(broken.history.len(), HISTORY_CELLS);
        let tones: Vec<Option<Tone>> = broken.history.iter().map(|c| c.tone).collect();
        assert_eq!(
            tones,
            [
                None,
                None,
                None,
                None,
                Some(Tone::Success),
                Some(Tone::Neutral),
                Some(Tone::Danger)
            ],
            "padded on the left, newest last"
        );
        assert_eq!(broken.history[0].label, "No run");

        let blocked = row(&view, "Blocked");
        assert_eq!(blocked.last_run_note.text, "2 tool calls blocked 2 h ago");
        assert_eq!(blocked.last_run_note.tone, Tone::Warning);
        assert_eq!(blocked.history.len(), HISTORY_CELLS, "at most seven cells");
        assert_eq!(
            blocked.history.last().and_then(|c| c.tone),
            Some(Tone::Warning),
            "the newest run, blocked, is a warning"
        );

        let fresh = row(&view, "Fresh");
        assert_eq!(fresh.last_run_note.text, "Never run");
        assert!(fresh.history.iter().all(|c| c.tone.is_none()));
    }

    #[test]
    fn a_run_that_waits_its_turn_says_for_what_and_does_not_look_running() {
        let mut held = last(item("Held", NOW, true), AutomationRunStatus::Queued);
        if let Some(run) = held.last_run.as_mut() {
            run.queued_reason = Some("waiting for the run before it".to_owned());
        }
        let going = last(item("Going", NOW, true), AutomationRunStatus::Running);
        let view = view(&loaded(vec![held, going]));
        let held = row(&view, "Held");
        assert_eq!(
            held.wait_note.as_deref(),
            Some("Waiting for the run before it")
        );
        assert_eq!(held.last_run_note.text, "Queued");
        assert_eq!(held.dot_tone, Tone::Neutral);
        let going = row(&view, "Going");
        assert_eq!(
            (going.wait_note.as_ref(), going.dot_tone),
            (None, Tone::Active)
        );
    }

    #[test]
    fn a_rows_run_now_and_duplicate_write_once_and_settle() {
        let one = item("One", NOW, true);
        let id = one.automation.id;
        let mut screen = loaded(vec![one, pending("Agent's")]);
        let run_now = AutomationsInput::RunNow {
            automation_id: id.to_string(),
        };
        assert_eq!(
            send(&mut screen, run_now.clone()),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::RunNow { item: None }
            }]
        );
        assert_eq!(
            send(&mut screen, run_now.clone()),
            [],
            "one write at a time"
        );
        let row_now = view(&screen).rows.iter().find(|r| r.name == "One").cloned();
        assert!(row_now.is_some_and(|r| !r.can_toggle
            && !r.toggling
            && r.menu[1].disabled_reason.as_deref() == Some("Saving…")));
        screen.update(Event::Settled { automation_id: id });
        assert_eq!(
            send(
                &mut screen,
                AutomationsInput::Duplicate {
                    automation_id: id.to_string()
                }
            ),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::Duplicate
            }]
        );
        let effects = screen.update(Event::WriteFailed {
            automation_id: id,
            failure: ClientFailure::new(FailureKind::Other, "disk full"),
        });
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not duplicate the automation", "disk full").with_retry(
                    "Retry",
                    Intent::Automations {
                        input: AutomationsInput::Duplicate {
                            automation_id: id.to_string()
                        }
                    },
                    RetryTarget::AutomationsList
                )
            )]
        );
        let agents = view(&screen)
            .rows
            .iter()
            .find(|r| r.name == "Agent's")
            .map(|r| r.id.clone());
        assert_eq!(
            send(
                &mut screen,
                AutomationsInput::RunNow {
                    automation_id: agents.unwrap_or_default()
                }
            ),
            [],
            "not before it is approved"
        );
    }

    #[test]
    fn a_rows_delete_asks_first() {
        let one = item("One", NOW, true);
        let id = one.automation.id;
        let mut screen = loaded(vec![one]);
        let delete = AutomationsInput::Delete {
            automation_id: id.to_string(),
        };
        assert_eq!(send(&mut screen, delete.clone()), []);
        let confirm = view(&screen).delete_confirm.expect("asks");
        assert_eq!(confirm.title, "Delete \u{201c}One\u{201d}?");
        assert_eq!(confirm.automation_id, id.to_string());
        send(&mut screen, AutomationsInput::CancelDelete);
        assert_eq!(view(&screen).delete_confirm, None);
        assert_eq!(
            send(&mut screen, AutomationsInput::ConfirmDelete),
            [],
            "nothing asked"
        );
        send(&mut screen, delete);
        assert_eq!(
            send(&mut screen, AutomationsInput::ConfirmDelete),
            [Effect::WriteAutomation {
                automation_id: id,
                write: AutomationWrite::Delete
            }]
        );
        assert_eq!(view(&screen).delete_confirm, None);
        screen.remove(id);
        assert!(view(&screen).rows.is_empty());
    }
}
