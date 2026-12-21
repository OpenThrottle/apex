//! Rewinding a chat to before one of its turns (OT plan a2a61f62): every repository of the thread
//! goes back to how it was, in one step, and a marker turn says so.
//!
//! The model belongs to one conversation. A turn's Rewind button sends [`RewindInput::Start`]; the
//! model asks the daemon what the rewind would do (`chat.rewindPreview`) and the view becomes a
//! confirmation. The confirmation lists each repository (files changed, commits dropped, and the
//! two warnings that need an explicit tick: a pushed commit that would be dropped, and a primary
//! checkout). **Confirm is disabled** while the rewind is blocked, and until every required box is
//! ticked. The answer (`chat.rewind`) becomes a result: each repository restored or not, and for
//! `undoFailed` (some repositories rewound and some not) an error that stays until the user closes
//! it.

use ot_client::domain::{ChatId, ChatTurnId};
use ot_client::{
    ComposerStashContent, EditFromResult, RewindConfirm, RewindPreview, RewindRepo, RewindResult,
};
use ot_toast::ToastDuration;

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of, when_label};
use crate::effect::Effect;
use crate::toasts::Toast;

/// What the user can do in the rewind picker. A UI sends these through `Intent::Rewind`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindInput {
    /// A turn's Rewind button (`TurnView::id`): read what rewinding to before it would do.
    Start { turn_id: String },
    /// A message's Edit from here button.
    StartEdit { turn_id: String },
    /// Tick "Also restore files", while editing.
    SetRestoreFiles { value: bool },
    /// Tick "Drop the commits already pushed".
    SetDropPushed { value: bool },
    /// Tick "Rewind the primary checkouts".
    SetPrimaryCheckouts { value: bool },
    /// Rewind.
    Confirm,
    /// Close the confirmation, or the result.
    Cancel,
}

/// What can happen to the rewind picker.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(RewindInput),
    Previewed {
        turn_id: ChatTurnId,
        outcome: Result<RewindPreview, ClientFailure>,
    },
    /// Edit from here was confirmed, with the draft the composer has to stash first (none when
    /// it is empty), or why it cannot be stashed now.
    ConfirmEdit {
        stash: Result<Option<ComposerStashContent>, String>,
    },
    Edited {
        turn_id: ChatTurnId,
        outcome: Result<EditFromResult, ClientFailure>,
    },
    Done {
        turn_id: ChatTurnId,
        outcome: Result<RewindResult, ClientFailure>,
    },
}

/// Where the picker is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewindStage {
    /// Reading what the rewind would do.
    Loading,
    /// The confirmation.
    Confirm,
    /// The rewind is running.
    Working,
    /// The answer.
    Done,
}

/// One repository of the rewind, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindRepoView {
    pub name: String,
    pub path: String,
    pub files_changed: u32,
    /// "3 files changed".
    pub files_label: String,
    pub commits_dropped: u32,
    /// "2 commits dropped", or "No commits dropped".
    pub commits_label: String,
    pub is_primary_checkout: bool,
    /// The branch's remote holds commits this rewind drops.
    pub remote_has_dropped_commits: bool,
    /// "Pushed commits will be dropped" and "Primary checkout", as they apply.
    pub warnings: Vec<String>,
    /// Paths changed outside the chat (primary checkouts), shown under the warning.
    pub outside_changes: Vec<String>,
    /// Why this repository cannot be restored.
    pub problem: Option<String>,
    /// What the rewind undoes there, in one line: "3 files changed, 1 commit dropped", or
    /// "Nothing to undo".
    pub summary: String,
    /// No files differ and no commits are dropped: a repository the thread works in with nothing
    /// to undo.
    pub nothing_to_undo: bool,
}

/// One way to rewind, drawn as a radio row. Only what the daemon does is offered: a rewind puts
/// the conversation and every repository of the thread back together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindScopeView {
    pub id: String,
    /// "Conversation and files".
    pub label: String,
    /// One line on what picking it does.
    pub consequence: String,
    pub selected: bool,
}

/// One line of "What this undoes": the conversation, or a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindUndoRowView {
    /// "Conversation", or the repository's name.
    pub name: String,
    /// The repository's path (empty for the conversation).
    pub path: String,
    /// The name is a repository: drawn in the mono face.
    pub mono: bool,
    /// "2 turns, 1 queued message", "3 files changed, 1 commit dropped" or "Nothing to undo".
    pub summary: String,
    /// "conversation" or "files": which half of the rewind this line is.
    pub tag: String,
    pub nothing_to_undo: bool,
    /// "Pushed commits will be dropped" and "Primary checkout", as they apply.
    pub warnings: Vec<String>,
    /// Paths changed outside the chat (primary checkouts), shown under the warning.
    pub outside_changes: Vec<String>,
    /// Why this repository cannot be restored.
    pub problem: Option<String>,
}

/// What the rewind is about, read from the conversation by whoever builds the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RewindSubject {
    /// The message the thread goes back to before.
    pub prompt: String,
    /// The target is a rewind's marker: this rewind undoes that one.
    pub is_marker: bool,
    pub at_ms: i64,
    /// Turns from the target on that ran or are running (not markers, not queued).
    pub turns: u32,
    /// Messages waiting behind a running turn.
    pub queued: u32,
    pub now_ms: i64,
    pub utc_offset_secs: i32,
}

/// One repository after the rewind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewoundRepoView {
    pub path: String,
    /// The repository's name when the preview had it, else the last part of the path.
    pub name: String,
    pub restored: bool,
    /// "Restored", or why not.
    pub status_label: String,
    pub error: Option<String>,
}

/// What `chat.rewind` answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindResultView {
    pub repos: Vec<RewoundRepoView>,
    pub applied: bool,
    /// Some repositories were rewound and some are not. Shown as an error that does not go away
    /// by itself (`stays`).
    pub undo_failed: bool,
    /// "Rewound 2 repositories", or the failure in a sentence.
    pub headline: String,
    pub message: Option<String>,
    /// The user has to close it: never auto-dismiss it.
    pub stays: bool,
}

/// What Edit from here adds to the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindEditView {
    /// The "Also restore files" box.
    pub restore_files: bool,
    pub restore_label: String,
}

/// The rewind picker, ready to draw. Absent while no rewind is under way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindView {
    pub turn_id: String,
    pub stage: RewindStage,
    /// "Rewind to 11:40 AM".
    pub title: String,
    /// "Back to just before “Show a toast…”", the message cut short.
    pub intro: String,
    /// The group's accessible label.
    pub scopes_label: String,
    pub scopes: Vec<RewindScopeView>,
    /// "What this undoes".
    pub undo_heading: String,
    /// The conversation first, then every repository of the thread, those with nothing to undo
    /// included.
    pub undo: Vec<RewindUndoRowView>,
    pub confirm_label: String,
    pub cancel_label: String,
    pub repos: Vec<RewindRepoView>,
    /// Why the rewind cannot run now (a turn is running, a repository is on another branch).
    /// Confirm is disabled while it is set.
    pub blocked: Option<String>,
    /// To tell before confirming: the remote is not changed.
    pub note: Option<String>,
    /// A repository's remote holds commits that would be dropped: the box below must be ticked.
    pub requires_drop_pushed: bool,
    pub drop_pushed: bool,
    pub drop_pushed_label: String,
    /// A repository is a primary checkout: the box below must be ticked.
    pub requires_primary_checkouts: bool,
    pub primary_checkouts: bool,
    pub primary_checkouts_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    /// Reading the preview failed, or the rewind was refused.
    pub error: Option<String>,
    pub result: Option<RewindResultView>,
    /// Set when this is Edit from here: `scopes` is empty, and the repositories are listed only
    /// with `restore_files`.
    pub edit: Option<RewindEditView>,
}

/// The rewind picker's model.
#[derive(Debug, Default)]
pub struct RewindModel {
    chat_id: Option<ChatId>,
    online: bool,
    turn_id: Option<ChatTurnId>,
    stage: Option<RewindStage>,
    preview: Option<RewindPreview>,
    drop_pushed: bool,
    primary_checkouts: bool,
    error: Option<String>,
    result: Option<RewindResult>,
    /// A rewind went through since the conversation last asked ([`Self::take_applied`]).
    applied: bool,
    /// The picker is Edit from here's.
    edit: bool,
    restore_files: bool,
    /// An edit went through since the conversation last asked ([`Self::take_edited`]).
    edited: bool,
}

fn plural(count: u32, one: &str, many: &str) -> String {
    count_of(count, one, many)
}

fn repo_view(repo: &RewindRepo) -> RewindRepoView {
    let mut warnings = Vec::new();
    if repo.remote_has_dropped_commits {
        warnings.push("Pushed commits will be dropped".to_owned());
    }
    if repo.is_primary_checkout {
        warnings.push("Primary checkout".to_owned());
    }
    let nothing_to_undo = repo.files_changed == 0 && repo.commits_dropped == 0;
    let mut parts = Vec::new();
    if repo.files_changed > 0 {
        parts.push(plural(repo.files_changed, "file changed", "files changed"));
    }
    if repo.commits_dropped > 0 {
        parts.push(format!(
            "{} dropped",
            plural(repo.commits_dropped, "commit", "commits")
        ));
    }
    RewindRepoView {
        summary: if nothing_to_undo {
            "Nothing to undo".to_owned()
        } else {
            parts.join(", ")
        },
        nothing_to_undo,
        name: repo.name.clone(),
        path: repo.path.clone(),
        files_changed: repo.files_changed,
        files_label: plural(repo.files_changed, "file changed", "files changed"),
        commits_dropped: repo.commits_dropped,
        commits_label: if repo.commits_dropped == 0 {
            "No commits dropped".to_owned()
        } else {
            format!(
                "{} dropped",
                plural(repo.commits_dropped, "commit", "commits")
            )
        },
        is_primary_checkout: repo.is_primary_checkout,
        remote_has_dropped_commits: repo.remote_has_dropped_commits,
        warnings,
        outside_changes: repo.outside_changes.clone(),
        problem: repo.problem.clone().or_else(|| {
            (!repo.has_snapshot).then(|| "No snapshot of this repository was kept".to_owned())
        }),
    }
}

fn last_part(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .to_owned()
}

/// The message cut to `max` characters, on one line.
fn quote(prompt: &str, max: usize) -> String {
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let kept: String = flat.chars().take(max).collect();
    format!("{}…", kept.trim_end())
}

fn conversation_row(subject: Option<&RewindSubject>) -> RewindUndoRowView {
    let (turns, queued) = subject.map_or((0, 0), |s| (s.turns, s.queued));
    let mut parts = Vec::new();
    if turns > 0 {
        parts.push(plural(turns, "turn", "turns"));
    }
    if queued > 0 {
        parts.push(plural(queued, "queued message", "queued messages"));
    }
    let nothing_to_undo = parts.is_empty();
    RewindUndoRowView {
        name: "Conversation".to_owned(),
        path: String::new(),
        mono: false,
        summary: if nothing_to_undo {
            "Nothing to undo".to_owned()
        } else {
            parts.join(", ")
        },
        tag: "conversation".to_owned(),
        nothing_to_undo,
        warnings: Vec::new(),
        outside_changes: Vec::new(),
        problem: None,
    }
}

fn repo_row(repo: &RewindRepoView) -> RewindUndoRowView {
    RewindUndoRowView {
        name: repo.name.clone(),
        path: repo.path.clone(),
        mono: true,
        summary: repo.summary.clone(),
        tag: "files".to_owned(),
        nothing_to_undo: repo.nothing_to_undo,
        warnings: repo.warnings.clone(),
        outside_changes: repo.outside_changes.clone(),
        problem: repo.problem.clone(),
    }
}

impl RewindModel {
    /// The turn the rewind is for, to read its message and times from the conversation.
    pub(crate) fn turn_id(&self) -> Option<ChatTurnId> {
        self.turn_id
    }

    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    pub(crate) const fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online
            && matches!(
                self.stage,
                Some(RewindStage::Loading | RewindStage::Working)
            )
        {
            // The answer may never come: let the user try again.
            self.stage = self.preview.is_some().then_some(RewindStage::Confirm);
        }
    }

    /// Whether a rewind went through since the last call: the thread and its changes are to be
    /// read again (the marker turn is new, and the repositories moved).
    pub(crate) fn take_applied(&mut self) -> bool {
        std::mem::take(&mut self.applied)
    }

    /// Whether an edit went through since the last call: the thread is to be read again.
    pub(crate) fn take_edited(&mut self) -> bool {
        std::mem::take(&mut self.edited)
    }

    /// Edit from here is waiting to be confirmed, so confirming takes the composer's draft.
    pub(crate) fn confirms_edit(&self) -> bool {
        self.edit && self.stage == Some(RewindStage::Confirm) && self.confirm_block().is_none()
    }

    fn restore(&self) -> Option<RewindConfirm> {
        self.restore_files.then_some(RewindConfirm {
            drop_pushed_commits: self.drop_pushed,
            primary_checkouts: self.primary_checkouts,
        })
    }

    fn reset(&mut self) {
        self.edit = false;
        self.restore_files = false;
        self.turn_id = None;
        self.stage = None;
        self.preview = None;
        self.drop_pushed = false;
        self.primary_checkouts = false;
        self.error = None;
        self.result = None;
    }

    fn requires_drop_pushed(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|p| p.repos.iter().any(|r| r.remote_has_dropped_commits))
    }

    fn requires_primary(&self) -> bool {
        self.preview
            .as_ref()
            .is_some_and(|p| p.repos.iter().any(|r| r.is_primary_checkout))
    }

    fn confirm_block(&self) -> Option<String> {
        // Editing without the files needs nothing from the preview.
        if self.edit && !self.restore_files {
            return (!self.online).then(|| OFFLINE_REASON.to_owned());
        }
        let preview = self.preview.as_ref()?;
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if let Some(reason) = &preview.blocked {
            Some(reason.clone())
        } else if let Some(problem) = preview.repos.iter().find_map(|r| {
            r.problem
                .clone()
                .or_else(|| (!r.has_snapshot).then(|| "No snapshot was kept".to_owned()))
                .map(|p| format!("{}: {p}", r.name))
        }) {
            Some(problem)
        } else if preview.repos.is_empty() {
            Some("This turn has nothing to restore".to_owned())
        } else if self.requires_drop_pushed() && !self.drop_pushed {
            Some("Tick that you want the pushed commits dropped".to_owned())
        } else if self.requires_primary() && !self.primary_checkouts {
            Some("Tick that you want the primary checkouts rewound".to_owned())
        } else {
            None
        }
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input),
            Event::Previewed { turn_id, outcome } => {
                if self.turn_id != Some(turn_id) || self.stage != Some(RewindStage::Loading) {
                    return Vec::new();
                }
                match outcome {
                    Ok(preview) => {
                        self.preview = Some(preview);
                        self.error = None;
                        self.stage = Some(RewindStage::Confirm);
                    }
                    Err(failure) => {
                        self.error = failure.display().or(Some(failure.message.clone()));
                        self.stage = Some(RewindStage::Confirm);
                    }
                }
                Vec::new()
            }
            Event::ConfirmEdit { stash } => {
                if !self.confirms_edit() {
                    return Vec::new();
                }
                let (Some(chat_id), Some(turn_id)) = (self.chat_id, self.turn_id) else {
                    return Vec::new();
                };
                match stash {
                    Ok(stash) => {
                        self.stage = Some(RewindStage::Working);
                        self.error = None;
                        vec![Effect::EditFrom {
                            chat_id,
                            turn_id,
                            stash,
                            restore: self.restore(),
                        }]
                    }
                    Err(why) => {
                        self.error = Some(why);
                        Vec::new()
                    }
                }
            }
            Event::Edited { turn_id, outcome } => {
                if self.turn_id != Some(turn_id) || self.stage != Some(RewindStage::Working) {
                    return Vec::new();
                }
                match outcome {
                    Ok(result) if result.applied => {
                        self.applied = self.applied || result.rewind.is_some();
                        self.edited = true;
                        self.reset();
                        Vec::new()
                    }
                    // The files could not be restored: the rewind's own answer says why.
                    Ok(result) => match result.rewind {
                        Some(rewind) => self.done(Ok(rewind)),
                        None => {
                            self.stage = Some(RewindStage::Confirm);
                            Vec::new()
                        }
                    },
                    Err(failure) => {
                        self.error = Some(failure.message.clone());
                        self.stage = Some(RewindStage::Confirm);
                        Toast::action_failed("Could not edit from here", &failure)
                    }
                }
            }
            Event::Done { turn_id, outcome } => {
                if self.turn_id != Some(turn_id) || self.stage != Some(RewindStage::Working) {
                    return Vec::new();
                }
                self.done(outcome)
            }
        }
    }

    fn done(&mut self, outcome: Result<RewindResult, ClientFailure>) -> Vec<Effect> {
        match outcome {
            Err(failure) => {
                // Refused (a turn started meanwhile, a box was not ticked): back to the
                // confirmation with the reason, and the picker reads the preview again.
                self.error = Some(failure.message.clone());
                self.stage = Some(RewindStage::Confirm);
                let mut effects = Toast::action_failed("Could not rewind", &failure);
                if let (Some(chat_id), Some(turn_id)) = (self.chat_id, self.turn_id) {
                    effects.push(Effect::PreviewRewind { chat_id, turn_id });
                }
                effects
            }
            Ok(result) => {
                self.stage = Some(RewindStage::Done);
                let toast = self.result_toast(&result);
                self.applied = self.applied || result.applied;
                self.result = Some(result);
                vec![Effect::Toast(toast)]
            }
        }
    }

    fn name_of(&self, path: &str) -> String {
        self.preview
            .iter()
            .flat_map(|p| &p.repos)
            .find(|r| r.path == path)
            .map_or_else(|| last_part(path), |r| r.name.clone())
    }

    fn result_toast(&self, result: &RewindResult) -> Toast {
        if result.undo_failed {
            let detail = result
                .message
                .clone()
                .unwrap_or_else(|| "Some repositories were rewound and some were not.".to_owned());
            return Toast::error("The rewind was only partly undone", detail)
                .with_duration(ToastDuration::Sticky)
                .with_key("rewind");
        }
        if result.applied {
            let n = u32::try_from(result.repos.len()).unwrap_or(u32::MAX);
            return Toast::success(format!(
                "Rewound {}",
                count_of(n, "repository", "repositories")
            ))
            .with_key("rewind");
        }
        let detail = result
            .message
            .clone()
            .unwrap_or_else(|| "Nothing was changed.".to_owned());
        Toast::error("Could not rewind", detail).with_key("rewind")
    }

    fn input(&mut self, input: RewindInput) -> Vec<Effect> {
        match input {
            RewindInput::StartEdit { turn_id } => {
                let effects = self.input(RewindInput::Start { turn_id });
                self.edit = !effects.is_empty();
                effects
            }
            RewindInput::SetRestoreFiles { value } => {
                if self.edit && self.stage == Some(RewindStage::Confirm) {
                    self.restore_files = value;
                    self.error = None;
                }
                Vec::new()
            }
            RewindInput::Start { turn_id } => {
                let (Some(chat_id), Ok(turn_id)) = (
                    self.chat_id.filter(|_| self.online),
                    turn_id.parse::<ChatTurnId>(),
                ) else {
                    return Vec::new();
                };
                self.reset();
                self.turn_id = Some(turn_id);
                self.stage = Some(RewindStage::Loading);
                vec![Effect::PreviewRewind { chat_id, turn_id }]
            }
            RewindInput::SetDropPushed { value } => {
                if self.stage == Some(RewindStage::Confirm) {
                    self.drop_pushed = value;
                }
                Vec::new()
            }
            RewindInput::SetPrimaryCheckouts { value } => {
                if self.stage == Some(RewindStage::Confirm) {
                    self.primary_checkouts = value;
                }
                Vec::new()
            }
            RewindInput::Confirm => {
                // An edit is confirmed with the composer's draft (`Event::ConfirmEdit`).
                if self.edit
                    || self.stage != Some(RewindStage::Confirm)
                    || self.confirm_block().is_some()
                {
                    return Vec::new();
                }
                let (Some(chat_id), Some(turn_id)) = (self.chat_id, self.turn_id) else {
                    return Vec::new();
                };
                self.stage = Some(RewindStage::Working);
                self.error = None;
                vec![Effect::RewindChat {
                    chat_id,
                    turn_id,
                    confirm: RewindConfirm {
                        drop_pushed_commits: self.drop_pushed,
                        primary_checkouts: self.primary_checkouts,
                    },
                }]
            }
            RewindInput::Cancel => {
                // A running rewind cannot be cancelled: its answer comes.
                if self.stage != Some(RewindStage::Working) {
                    self.reset();
                }
                Vec::new()
            }
        }
    }

    /// The picker as drawn, or none while no rewind is under way. `subject` is what the
    /// conversation says about the turn rewound to.
    #[must_use]
    pub(crate) fn view(&self, subject: Option<&RewindSubject>) -> Option<RewindView> {
        let stage = self.stage?;
        let turn_id = self.turn_id?;
        let repos: Vec<RewindRepoView> = self
            .preview
            .iter()
            .flat_map(|p| &p.repos)
            .map(repo_view)
            .collect();
        let block = if stage == RewindStage::Confirm && self.preview.is_some() {
            self.confirm_block()
        } else if stage == RewindStage::Confirm {
            Some("Could not read what the rewind would do".to_owned())
        } else {
            Some("Working…".to_owned())
        };
        let at = subject.map(|s| when_label(s.now_ms, s.at_ms, s.utc_offset_secs));
        let is_marker = subject.is_some_and(|s| s.is_marker);
        let title = match (&at, is_marker) {
            (_, true) => "Undo this rewind".to_owned(),
            (Some(at), false) => format!("Rewind to {at}"),
            (None, false) => "Rewind to before this message".to_owned(),
        };
        let intro = match subject {
            Some(s) if !s.is_marker && !s.prompt.trim().is_empty() => {
                format!("Back to just before “{}”", quote(&s.prompt, 120))
            }
            Some(s) if s.is_marker => {
                "Put the thread back to how it was before that rewind".to_owned()
            }
            _ => "Back to just before this message".to_owned(),
        };
        let back_to = at.map_or_else(String::new, |at| format!(" at {at}"));
        let consequence = match self.preview.as_ref().map(|p| p.repos.len()) {
            None => format!("The thread and its repositories go back to how they were{back_to}."),
            Some(0) => format!("The thread goes back to how it was{back_to}."),
            Some(1) => format!("The thread and its repository go back to how they were{back_to}."),
            Some(n) => {
                format!("The thread and its {n} repositories go back to how they were{back_to}.")
            }
        };
        let mut undo = vec![conversation_row(subject)];
        if !self.edit || self.restore_files {
            undo.extend(repos.iter().map(repo_row));
        }
        let files = !self.edit || self.restore_files;
        let (title, intro) = if self.edit {
            (
                "Edit from this message".to_owned(),
                "The message goes back into the composer. It and the turns after it are hidden, \
                 and the agent starts a new session that knows what is left. You can undo until \
                 your next send."
                    .to_owned(),
            )
        } else {
            (title, intro)
        };
        Some(RewindView {
            turn_id: turn_id.to_string(),
            stage,
            title,
            intro,
            scopes_label: "What to rewind".to_owned(),
            scopes: if self.edit {
                Vec::new()
            } else {
                vec![RewindScopeView {
                    id: "conversation-and-files".to_owned(),
                    label: "Conversation and files".to_owned(),
                    consequence,
                    selected: true,
                }]
            },
            undo_heading: if self.edit {
                "What this hides"
            } else {
                "What this undoes"
            }
            .to_owned(),
            undo,
            confirm_label: if self.edit {
                "Edit from here"
            } else if is_marker {
                "Undo rewind"
            } else {
                "Rewind"
            }
            .to_owned(),
            cancel_label: "Cancel".to_owned(),
            repos,
            blocked: self
                .preview
                .as_ref()
                .filter(|_| files)
                .and_then(|p| p.blocked.clone()),
            note: self
                .preview
                .as_ref()
                .filter(|_| files)
                .and_then(|p| p.note.clone()),
            requires_drop_pushed: files && self.requires_drop_pushed(),
            drop_pushed: self.drop_pushed,
            drop_pushed_label: "Drop the commits that were already pushed".to_owned(),
            requires_primary_checkouts: files && self.requires_primary(),
            primary_checkouts: self.primary_checkouts,
            primary_checkouts_label:
                "Rewind the primary checkouts, including changes made outside the chat".to_owned(),
            can_confirm: stage == RewindStage::Confirm && block.is_none(),
            confirm_disabled_reason: if stage == RewindStage::Confirm {
                block
            } else {
                None
            },
            error: self.error.clone(),
            edit: self.edit.then(|| RewindEditView {
                restore_files: self.restore_files,
                restore_label: "Also restore files".to_owned(),
            }),
            result: self.result.as_ref().map(|result| RewindResultView {
                repos: result
                    .repos
                    .iter()
                    .map(|r| RewoundRepoView {
                        path: r.path.clone(),
                        name: self.name_of(&r.path),
                        restored: r.restored,
                        status_label: if r.restored {
                            "Restored".to_owned()
                        } else {
                            r.error.clone().unwrap_or_else(|| "Not restored".to_owned())
                        },
                        error: r.error.clone().filter(|_| !r.restored),
                    })
                    .collect(),
                applied: result.applied,
                undo_failed: result.undo_failed,
                headline: if result.undo_failed {
                    "The rewind was only partly undone".to_owned()
                } else if result.applied {
                    format!(
                        "Rewound {}",
                        count_of(
                            u32::try_from(result.repos.len()).unwrap_or(u32::MAX),
                            "repository",
                            "repositories"
                        )
                    )
                } else {
                    "Nothing was rewound".to_owned()
                },
                message: result.message.clone(),
                stays: result.undo_failed,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::RewoundRepo;
    use ot_client::domain::{CheckoutId, RepositoryId};

    use super::*;
    use crate::client::FailureKind;
    use crate::toasts::ToastAction;

    fn repo(name: &str) -> RewindRepo {
        RewindRepo {
            checkout_id: Some(CheckoutId::new_v7()),
            repository_id: RepositoryId::new_v7(),
            path: format!("/work/{name}"),
            name: name.to_owned(),
            is_primary_checkout: false,
            has_snapshot: true,
            files_changed: 3,
            commits_dropped: 1,
            unpushed_only: true,
            remote_has_dropped_commits: false,
            outside_changes: Vec::new(),
            problem: None,
        }
    }

    fn preview(turn_id: ChatTurnId, repos: Vec<RewindRepo>) -> RewindPreview {
        RewindPreview {
            turn_id,
            repos,
            blocked: None,
            note: None,
        }
    }

    fn started(repos: Vec<RewindRepo>) -> (RewindModel, ChatId, ChatTurnId) {
        let (chat, turn) = (ChatId::new_v7(), ChatTurnId::new_v7());
        let mut model = RewindModel::new(Some(chat));
        model.set_online(true);
        let effects = model.update(Event::Input(RewindInput::Start {
            turn_id: turn.to_string(),
        }));
        assert_eq!(
            effects,
            [Effect::PreviewRewind {
                chat_id: chat,
                turn_id: turn
            }]
        );
        assert_eq!(
            model.view(None).map(|v| v.stage),
            Some(RewindStage::Loading)
        );
        model.update(Event::Previewed {
            turn_id: turn,
            outcome: Ok(preview(turn, repos)),
        });
        (model, chat, turn)
    }

    #[test]
    fn the_confirmation_lists_each_repository_and_a_plain_rewind_confirms_at_once() {
        let (mut model, chat, turn) = started(vec![repo("apex"), repo("web")]);
        let view = model.view(None).expect("view");
        assert_eq!(view.stage, RewindStage::Confirm);
        assert_eq!(view.repos.len(), 2);
        assert_eq!(view.repos[0].files_label, "3 files changed");
        assert_eq!(view.repos[0].commits_label, "1 commit dropped");
        assert!(view.repos[0].warnings.is_empty());
        assert!(!view.requires_drop_pushed && !view.requires_primary_checkouts);
        assert!(view.can_confirm);
        assert_eq!(
            model.update(Event::Input(RewindInput::Confirm)),
            [Effect::RewindChat {
                chat_id: chat,
                turn_id: turn,
                confirm: RewindConfirm::default()
            }]
        );
        assert_eq!(
            model.view(None).map(|v| v.stage),
            Some(RewindStage::Working)
        );
    }

    #[test]
    fn pushed_commits_and_primary_checkouts_each_need_their_own_box() {
        let mut pushed = repo("apex");
        pushed.remote_has_dropped_commits = true;
        pushed.unpushed_only = false;
        let mut primary = repo("web");
        primary.is_primary_checkout = true;
        primary.outside_changes = vec!["scripts/local.sh".to_owned()];
        let (mut model, chat, turn) = started(vec![pushed, primary]);
        let view = model.view(None).expect("view");
        assert_eq!(view.repos[0].warnings, ["Pushed commits will be dropped"]);
        assert_eq!(view.repos[1].warnings, ["Primary checkout"]);
        assert_eq!(view.repos[1].outside_changes, ["scripts/local.sh"]);
        assert!(view.requires_drop_pushed && view.requires_primary_checkouts);
        assert!(!view.can_confirm);
        // Confirm does nothing until both are set.
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
        model.update(Event::Input(RewindInput::SetDropPushed { value: true }));
        assert_eq!(
            model.view(None).and_then(|v| v.confirm_disabled_reason),
            Some("Tick that you want the primary checkouts rewound".to_owned())
        );
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
        model.update(Event::Input(RewindInput::SetPrimaryCheckouts {
            value: true,
        }));
        assert!(model.view(None).is_some_and(|v| v.can_confirm));
        assert_eq!(
            model.update(Event::Input(RewindInput::Confirm)),
            [Effect::RewindChat {
                chat_id: chat,
                turn_id: turn,
                confirm: RewindConfirm {
                    drop_pushed_commits: true,
                    primary_checkouts: true
                }
            }]
        );
    }

    #[test]
    fn a_blocked_rewind_cannot_be_confirmed_and_says_why() {
        let (chat, turn) = (ChatId::new_v7(), ChatTurnId::new_v7());
        let mut model = RewindModel::new(Some(chat));
        model.set_online(true);
        model.update(Event::Input(RewindInput::Start {
            turn_id: turn.to_string(),
        }));
        let mut blocked = preview(turn, vec![repo("apex")]);
        blocked.blocked = Some("A turn of this chat is running.".to_owned());
        model.update(Event::Previewed {
            turn_id: turn,
            outcome: Ok(blocked),
        });
        let view = model.view(None).expect("view");
        assert!(!view.can_confirm);
        assert_eq!(
            view.blocked.as_deref(),
            Some("A turn of this chat is running.")
        );
        assert_eq!(
            view.confirm_disabled_reason.as_deref(),
            Some("A turn of this chat is running.")
        );
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
        // Close it.
        model.update(Event::Input(RewindInput::Cancel));
        assert!(model.view(None).is_none());
    }

    #[test]
    fn a_rewind_that_applied_toasts_and_shows_each_repository() {
        let (mut model, _, turn) = started(vec![repo("apex"), repo("web")]);
        model.update(Event::Input(RewindInput::Confirm));
        let effects = model.update(Event::Done {
            turn_id: turn,
            outcome: Ok(RewindResult {
                repos: vec![
                    RewoundRepo {
                        path: "/work/apex".to_owned(),
                        restored: true,
                        error: None,
                    },
                    RewoundRepo {
                        path: "/work/web".to_owned(),
                        restored: true,
                        error: None,
                    },
                ],
                marker_turn_id: Some(ChatTurnId::new_v7()),
                applied: true,
                undo_failed: false,
                message: None,
            }),
        });
        assert!(model.take_applied());
        assert!(!model.take_applied());
        let toast = effects
            .iter()
            .find_map(|e| match e {
                Effect::Toast(t) => Some(t.0.clone()),
                _ => None,
            })
            .expect("toast");
        assert_eq!(toast.title, "Rewound 2 repositories");
        let view = model.view(None).expect("view");
        assert_eq!(view.stage, RewindStage::Done);
        let result = view.result.expect("result");
        assert_eq!(result.headline, "Rewound 2 repositories");
        assert_eq!(result.repos[0].name, "apex");
        assert_eq!(result.repos[0].status_label, "Restored");
        assert!(!result.stays);
    }

    #[test]
    fn a_failed_undo_is_an_error_that_stays() {
        let (mut model, _, turn) = started(vec![repo("apex"), repo("web")]);
        model.update(Event::Input(RewindInput::Confirm));
        let effects = model.update(Event::Done {
            turn_id: turn,
            outcome: Ok(RewindResult {
                repos: vec![
                    RewoundRepo {
                        path: "/work/apex".to_owned(),
                        restored: true,
                        error: None,
                    },
                    RewoundRepo {
                        path: "/work/web".to_owned(),
                        restored: false,
                        error: Some("git failed".to_owned()),
                    },
                ],
                marker_turn_id: None,
                applied: false,
                undo_failed: true,
                message: Some("Safety snapshots were kept in refs/ot/rewind.".to_owned()),
            }),
        });
        let toast = effects
            .iter()
            .find_map(|e| match e {
                Effect::Toast(t) => Some(t.0.clone()),
                _ => None,
            })
            .expect("toast");
        assert_eq!(toast.title, "The rewind was only partly undone");
        assert_eq!(toast.duration, ToastDuration::Sticky);
        assert!(!model.take_applied());
        let result = model.view(None).and_then(|v| v.result).expect("result");
        assert!(result.undo_failed && result.stays && !result.applied);
        assert_eq!(result.repos[1].error.as_deref(), Some("git failed"));
        // The toast offers Copy of the message.
        let spec = Toast(toast).into_spec();
        assert!(
            spec.actions
                .iter()
                .any(|a| matches!(a.action, ToastAction::Copy { .. }))
        );
    }

    #[test]
    fn a_refused_rewind_returns_to_the_confirmation_and_reads_the_preview_again() {
        let (mut model, chat, turn) = started(vec![repo("apex")]);
        model.update(Event::Input(RewindInput::Confirm));
        let effects = model.update(Event::Done {
            turn_id: turn,
            outcome: Err(ClientFailure::new(FailureKind::Other, "A turn is running")),
        });
        assert!(effects.contains(&Effect::PreviewRewind {
            chat_id: chat,
            turn_id: turn
        }));
        let view = model.view(None).expect("view");
        assert_eq!(view.stage, RewindStage::Confirm);
        assert_eq!(view.error.as_deref(), Some("A turn is running"));
    }

    #[test]
    fn a_stale_answer_is_ignored_and_offline_blocks_confirm() {
        let (mut model, _, _) = started(vec![repo("apex")]);
        assert!(
            model
                .update(Event::Previewed {
                    turn_id: ChatTurnId::new_v7(),
                    outcome: Ok(preview(ChatTurnId::new_v7(), Vec::new())),
                })
                .is_empty()
        );
        assert_eq!(model.view(None).map(|v| v.repos.len()), Some(1));
        model.set_online(false);
        assert_eq!(
            model.view(None).and_then(|v| v.confirm_disabled_reason),
            Some(OFFLINE_REASON.to_owned())
        );
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
    }

    const NOW: i64 = 1_800_000_000_000;

    fn subject(turns: u32, queued: u32) -> RewindSubject {
        RewindSubject {
            prompt: "Show a toast when a thread’s pull request lands or merges, in both apps."
                .to_owned(),
            is_marker: false,
            at_ms: NOW,
            turns,
            queued,
            now_ms: NOW + 1000,
            utc_offset_secs: 0,
        }
    }

    #[test]
    fn the_title_names_the_time_and_the_intro_quotes_the_message() {
        let (model, _, _) = started(vec![repo("apex")]);
        let view = model.view(Some(&subject(2, 0))).expect("view");
        assert_eq!(view.title, "Rewind to 8:00 AM");
        assert_eq!(
            view.intro,
            "Back to just before “Show a toast when a thread’s pull request lands or merges, in both apps.”"
        );
        assert_eq!(view.confirm_label, "Rewind");
        let mut long = subject(1, 0);
        long.prompt = format!("line one\n{}", "word ".repeat(60));
        let view = model.view(Some(&long)).expect("view");
        assert!(view.intro.starts_with("Back to just before “line one word"));
        assert!(view.intro.ends_with("…”"));
        assert!(!view.intro.contains('\n'));
        // Without the conversation's facts the dialog still reads.
        let view = model.view(None).expect("view");
        assert_eq!(view.title, "Rewind to before this message");
        assert_eq!(view.intro, "Back to just before this message");
    }

    #[test]
    fn a_marker_is_undone_not_rewound_to() {
        let (model, _, _) = started(vec![repo("apex")]);
        let mut marker = subject(0, 0);
        marker.is_marker = true;
        let view = model.view(Some(&marker)).expect("view");
        assert_eq!(view.title, "Undo this rewind");
        assert_eq!(view.confirm_label, "Undo rewind");
    }

    #[test]
    fn only_the_scope_the_daemon_runs_is_offered_and_says_what_it_does() {
        let (model, _, _) = started(vec![repo("apex"), repo("web")]);
        let view = model.view(Some(&subject(1, 0))).expect("view");
        assert_eq!(view.scopes.len(), 1);
        let scope = &view.scopes[0];
        assert_eq!(scope.label, "Conversation and files");
        assert!(scope.selected);
        assert_eq!(
            scope.consequence,
            "The thread and its 2 repositories go back to how they were at 8:00 AM."
        );
        let (one, _, _) = started(vec![repo("apex")]);
        assert_eq!(
            one.view(Some(&subject(1, 0)))
                .map(|v| v.scopes[0].consequence.clone()),
            Some("The thread and its repository go back to how they were at 8:00 AM.".to_owned())
        );
    }

    #[test]
    fn what_this_undoes_lists_the_conversation_and_every_repository_even_an_empty_one() {
        let mut quiet = repo("monorepo");
        quiet.files_changed = 0;
        quiet.commits_dropped = 0;
        let mut busy = repo("apex");
        busy.files_changed = 1;
        busy.commits_dropped = 2;
        let mut files_only = repo("web");
        files_only.commits_dropped = 0;
        let mut pushed = repo("api");
        pushed.remote_has_dropped_commits = true;
        pushed.is_primary_checkout = true;
        let (model, _, _) = started(vec![busy, quiet, files_only, pushed]);
        let view = model.view(Some(&subject(2, 1))).expect("view");
        let rows: Vec<_> = view
            .undo
            .iter()
            .map(|r| (r.name.as_str(), r.summary.as_str(), r.tag.as_str(), r.mono))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "Conversation",
                    "2 turns, 1 queued message",
                    "conversation",
                    false
                ),
                ("apex", "1 file changed, 2 commits dropped", "files", true),
                ("monorepo", "Nothing to undo", "files", true),
                ("web", "3 files changed", "files", true),
                ("api", "3 files changed, 1 commit dropped", "files", true),
            ]
        );
        assert!(view.undo[2].nothing_to_undo && !view.undo[1].nothing_to_undo);
        assert_eq!(
            view.undo[4].warnings,
            ["Pushed commits will be dropped", "Primary checkout"]
        );
        // The repositories the old list drew are unchanged.
        assert_eq!(view.repos.len(), 4);
        assert_eq!(view.repos[1].summary, "Nothing to undo");
    }

    #[test]
    fn a_conversation_with_nothing_after_the_message_says_so_and_a_failed_repository_keeps_its_problem()
     {
        let mut gone = repo("apex");
        gone.has_snapshot = false;
        gone.files_changed = 0;
        gone.commits_dropped = 0;
        let (model, _, _) = started(vec![gone]);
        let view = model.view(Some(&subject(0, 0))).expect("view");
        assert_eq!(view.undo[0].summary, "Nothing to undo");
        assert!(view.undo[0].nothing_to_undo);
        assert_eq!(
            view.undo[1].problem.as_deref(),
            Some("No snapshot of this repository was kept")
        );
    }
}
