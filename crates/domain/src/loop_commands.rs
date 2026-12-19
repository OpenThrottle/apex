//! A repository's loop commands (decisions 3, 4 and 8 of the per-repository loop commands plan): the three lists of shell
//! commands an OT Loop run can run (`setup`, per-task `validation`, and `final` validation), the
//! per-repository setting that holds them in otd, and the user's approval of a list that came out
//! of the repository's own `.openthrottle/ot-loop.json`.
//!
//! Reading that file and hashing a list is `ot-git`'s (`ot_git::loop_config`); these are the shapes
//! that cross the API and sit in the store.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{PlanId, RepositoryId, StatusParseError};

/// How long one loop agent turn may run when nothing sets `turnTimeoutMinutes`: 5 h, about 30 %
/// over the longest real turn measured (231 min, plan 01a28f12).
pub const DEFAULT_TURN_TIMEOUT_MINUTES: u32 = 300;
/// The largest `turnTimeoutMinutes` accepted: one day.
pub const MAX_TURN_TIMEOUT_MINUTES: u32 = 1440;

/// Which of the three lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoopListKind {
    /// Once before the first task a run works.
    Setup,
    /// After each task's agent turn.
    Validation,
    /// Once on the squashed head.
    Final,
}

impl LoopListKind {
    /// Every list, in the order a run uses them.
    pub const ALL: [Self; 3] = [Self::Setup, Self::Validation, Self::Final];

    /// The name in the API and in the store's `repository_loop_commands.list`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Validation => "validation",
            Self::Final => "final",
        }
    }

    /// The `kind` an approval of this list has in `worktree_command_approvals`.
    #[must_use]
    pub const fn approval_kind(self) -> &'static str {
        match self {
            Self::Setup => "loopSetup",
            Self::Validation => "loopValidation",
            Self::Final => "loopFinal",
        }
    }
}

impl fmt::Display for LoopListKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LoopListKind {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "setup" => Ok(Self::Setup),
            "validation" => Ok(Self::Validation),
            "final" => Ok(Self::Final),
            other => Err(StatusParseError::new(other.to_owned())),
        }
    }
}

/// One list: commands run in order, each allowed `timeout_minutes` (absent: the runner's default
/// for that list).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopCommandList {
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_minutes: Option<u32>,
}

/// Why a setting is refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoopCommandsError {
    #[error("the {0} timeout must be at least 1 minute")]
    ZeroTimeout(LoopListKind),
}

/// A repository's loop commands setting: per list, `None` is "not set here", so the committed file
/// (or nothing) applies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopCommandsSetting {
    #[serde(default)]
    pub setup: Option<LoopCommandList>,
    #[serde(default)]
    pub validation: Option<LoopCommandList>,
    #[serde(default, rename = "final")]
    pub final_validation: Option<LoopCommandList>,
}

impl LoopCommandsSetting {
    #[must_use]
    pub const fn list(&self, kind: LoopListKind) -> Option<&LoopCommandList> {
        match kind {
            LoopListKind::Setup => self.setup.as_ref(),
            LoopListKind::Validation => self.validation.as_ref(),
            LoopListKind::Final => self.final_validation.as_ref(),
        }
    }

    fn slot(&mut self, kind: LoopListKind) -> &mut Option<LoopCommandList> {
        match kind {
            LoopListKind::Setup => &mut self.setup,
            LoopListKind::Validation => &mut self.validation,
            LoopListKind::Final => &mut self.final_validation,
        }
    }

    /// The setting as it is stored: blank commands dropped, and a list with no commands and no
    /// timeout dropped (it is "not set"). A timeout of 0 is refused.
    ///
    /// # Errors
    /// [`LoopCommandsError::ZeroTimeout`] for a `timeout_minutes` of 0.
    pub fn normalized(mut self) -> Result<Self, LoopCommandsError> {
        for kind in LoopListKind::ALL {
            let slot = self.slot(kind);
            let Some(list) = slot.as_mut() else {
                continue;
            };
            if list.timeout_minutes == Some(0) {
                return Err(LoopCommandsError::ZeroTimeout(kind));
            }
            list.commands.retain(|command| !command.trim().is_empty());
            if list.commands.is_empty() && list.timeout_minutes.is_none() {
                *slot = None;
            }
        }
        Ok(self)
    }
}

/// One list of the repository's `.openthrottle/ot-loop.json`, as it reads now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopFileList {
    pub kind: LoopListKind,
    pub commands: Vec<String>,
    pub timeout_minutes: Option<u32>,
    /// Lower-case hex SHA-256 of the list's commands (`ot_git::loop_config::list_hash`); what an
    /// approval is keyed on.
    pub hash: String,
    /// Whether the user has approved exactly these commands for this repository.
    pub approved: bool,
}

/// Where a resolved list's commands came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LoopListSource {
    /// The plan's run config.
    Plan,
    /// The repository's setting in otd.
    Setting,
    /// The repository's committed `.openthrottle/ot-loop.json`.
    File,
    /// Nothing sets this list.
    None,
}

/// One loop list as a run resolves it: the commands to run, where they came from, whether they may
/// run and each command's time limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLoopList {
    pub kind: LoopListKind,
    /// In order, `{taskStartSha}` as written (the caller fills it). Empty when `source` is `none`.
    pub commands: Vec<String>,
    pub source: LoopListSource,
    /// Whether the list may run: false only for a file's list the user has not approved.
    pub approved: bool,
    /// The hash an approval of a file's list is keyed on; only for a list from the file.
    pub hash: Option<String>,
    /// The limit for each command, in whole minutes.
    pub timeout_minutes: u32,
}

/// The three lists a run of a plan uses in a worktree (`loopCommands.resolve`): the runner's own
/// resolution, so what it reports is what a run would do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLoopCommands {
    pub plan_id: PlanId,
    /// The worktree the file was read from.
    pub worktree_path: String,
    pub setup: ResolvedLoopList,
    pub validation: ResolvedLoopList,
    #[serde(rename = "final")]
    pub final_validation: ResolvedLoopList,
    /// Why a run may not start on these lists (an unapproved file list, and where to approve it);
    /// `None` when every list may run.
    pub refusal: Option<String>,
    /// The file's `validation.skipBeforeFinal`, true only when the validation list comes from the
    /// file: the plan's last open task skips the validation list when an approved, non-empty
    /// final list follows.
    #[serde(default)]
    pub skip_validation_before_final: bool,
}

/// The `kind` an approval of the file's `verify` block has in `worktree_command_approvals`.
pub const LOOP_VERIFY_APPROVAL_KIND: &str = "loopVerify";

/// The `verify` block of the repository's `.openthrottle/ot-loop.json`, as it reads now (plan
/// 01a26879): the commands a loop run's agent may run to see the UI, and what its prompt says
/// about them. It comes from the file only: there is no setting or run config for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopVerifyFile {
    /// In order, at least one; each a prefix the agent may run with further arguments.
    pub commands: Vec<String>,
    /// Short text the prompt carries as written; empty when the file gives none.
    #[serde(default)]
    pub about: String,
    /// Lower-case hex SHA-256 of `commands` and `about` together
    /// (`ot_git::loop_config::verify_hash`); what an approval is keyed on.
    pub hash: String,
    /// Whether the user has approved exactly these commands and this `about` for this repository.
    pub approved: bool,
}

/// A repository's loop commands: what the setting holds, and what its committed file offers with
/// each list's approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopCommands {
    pub repository_id: RepositoryId,
    pub setting: LoopCommandsSetting,
    /// The lists the file has with at least one command, in `setup`, `validation`, `final` order.
    pub file: Vec<LoopFileList>,
    /// Why the file could not be used (unreadable, malformed, too big); `file` is empty and
    /// `verify` absent then.
    pub file_error: Option<String>,
    /// The file's `verify` block with its approval; `None` when the file has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<LoopVerifyFile>,
}
