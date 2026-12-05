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
use ot_client::{RewindConfirm, RewindPreview, RewindRepo, RewindResult};
use ot_toast::ToastDuration;

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of};
use crate::effect::Effect;
use crate::toasts::Toast;

/// What the user can do in the rewind picker. A UI sends these through `Intent::Rewind`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindInput {
    /// A turn's Rewind button (`TurnView::id`): read what rewinding to before it would do.
    Start { turn_id: String },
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

/// The rewind picker, ready to draw. Absent while no rewind is under way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RewindView {
    pub turn_id: String,
    pub stage: RewindStage,
    pub title: String,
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
    RewindRepoView {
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

impl RewindModel {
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

    fn reset(&mut self) {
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
                if self.stage != Some(RewindStage::Confirm) || self.confirm_block().is_some() {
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

    /// The picker as drawn, or none while no rewind is under way.
    #[must_use]
    pub fn view(&self) -> Option<RewindView> {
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
        Some(RewindView {
            turn_id: turn_id.to_string(),
            stage,
            title: "Rewind this thread to before this message".to_owned(),
            repos,
            blocked: self.preview.as_ref().and_then(|p| p.blocked.clone()),
            note: self.preview.as_ref().and_then(|p| p.note.clone()),
            requires_drop_pushed: self.requires_drop_pushed(),
            drop_pushed: self.drop_pushed,
            drop_pushed_label: "Drop the commits that were already pushed".to_owned(),
            requires_primary_checkouts: self.requires_primary(),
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
        assert_eq!(model.view().map(|v| v.stage), Some(RewindStage::Loading));
        model.update(Event::Previewed {
            turn_id: turn,
            outcome: Ok(preview(turn, repos)),
        });
        (model, chat, turn)
    }

    #[test]
    fn the_confirmation_lists_each_repository_and_a_plain_rewind_confirms_at_once() {
        let (mut model, chat, turn) = started(vec![repo("apex"), repo("web")]);
        let view = model.view().expect("view");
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
        assert_eq!(model.view().map(|v| v.stage), Some(RewindStage::Working));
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
        let view = model.view().expect("view");
        assert_eq!(view.repos[0].warnings, ["Pushed commits will be dropped"]);
        assert_eq!(view.repos[1].warnings, ["Primary checkout"]);
        assert_eq!(view.repos[1].outside_changes, ["scripts/local.sh"]);
        assert!(view.requires_drop_pushed && view.requires_primary_checkouts);
        assert!(!view.can_confirm);
        // Confirm does nothing until both are set.
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
        model.update(Event::Input(RewindInput::SetDropPushed { value: true }));
        assert_eq!(
            model.view().and_then(|v| v.confirm_disabled_reason),
            Some("Tick that you want the primary checkouts rewound".to_owned())
        );
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
        model.update(Event::Input(RewindInput::SetPrimaryCheckouts {
            value: true,
        }));
        assert!(model.view().is_some_and(|v| v.can_confirm));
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
        let view = model.view().expect("view");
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
        assert!(model.view().is_none());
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
        let view = model.view().expect("view");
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
        let result = model.view().and_then(|v| v.result).expect("result");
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
        let view = model.view().expect("view");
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
        assert_eq!(model.view().map(|v| v.repos.len()), Some(1));
        model.set_online(false);
        assert_eq!(
            model.view().and_then(|v| v.confirm_disabled_reason),
            Some(OFFLINE_REASON.to_owned())
        );
        assert!(model.update(Event::Input(RewindInput::Confirm)).is_empty());
    }
}
