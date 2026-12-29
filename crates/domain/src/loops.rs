//! Loops: one plan worked task by task to a pull request (OT plan 01a25266). Each try is an
//! **attempt**, a `plan_runs` row ([`crate::PlanRun`]) linked to its loop; a retry is a new attempt
//! of the same loop. A loop exists on its own; a [`crate::Chain`] is an optional wrapper.
//!
//! Loops run concurrently, counted in slots: a loop beyond the cap waits for one, user-started
//! loops before agent-delegated ones, then oldest first ([`LoopOrigin::slot_rank`]). A running
//! loop's agent may **delegate** children (loops or chains); every rule of that is decided here
//! ([`check_delegation`], [`LoopSettings::child`], [`LoopState::initial`]) so the store and the
//! service only ask and write.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    ChainEntryState, ChainId, ChatAccess, LoopId, PlanId, RepositoryId, StatusParseError,
    UnixMillis,
};

/// The deepest a loop may sit: a user's loop is depth 0, its child 1, a grandchild 2. A loop at
/// this depth cannot delegate.
pub const MAX_LOOP_DEPTH: i64 = 2;

/// The most children one loop may delegate. A delegated chain counts as one, whatever its length.
pub const MAX_CHILDREN_PER_LOOP: i64 = 5;

/// The default for the global `max_concurrent_loops` setting: how many loops run at once.
pub const DEFAULT_MAX_CONCURRENT_LOOPS: i64 = 3;

/// The most loop slots `max_concurrent_loops` may set: the daemon starts this many loop workers
/// and lets the setting decide how many of them claim.
pub const MAX_LOOP_SLOTS: i64 = 16;

/// Where a loop is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LoopState {
    /// Held, not waiting for a slot: a child proposed by a parent whose auto-start children is
    /// off, or a waiting loop the user held back. `start` makes it wait for a slot.
    Paused,
    /// Waiting for a slot.
    Waiting,
    /// An attempt is under way.
    Running,
    /// Its attempt completed (a pull request, normally). Final.
    Done,
    /// Its latest attempt failed or was interrupted by a restart; a retry is a new attempt.
    Failed,
    /// Stopped by the user (or with its parent) before it finished; it can be started again.
    Stopped,
}

impl LoopState {
    /// Every state, in declaration order.
    pub const ALL: [Self; 6] = [
        Self::Paused,
        Self::Waiting,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Stopped,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paused => "PAUSED",
            Self::Waiting => "WAITING",
            Self::Running => "RUNNING",
            Self::Done => "DONE",
            Self::Failed => "FAILED",
            Self::Stopped => "STOPPED",
        }
    }

    /// Whether the loop is active: running, or waiting for a slot. An active loop blocks its plan
    /// from any new loop or chain entry, and keeps the Mac awake.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }

    /// Whether the loop is over for now: `Done`, `Failed` or `Stopped`.
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }

    /// The state a new loop starts in: a user's loop waits for a slot at once; an agent's child
    /// does too when its parent auto-starts children, else it lands `Paused` as a proposal.
    #[must_use]
    pub const fn initial(origin: LoopOrigin, auto_start: bool) -> Self {
        match origin {
            LoopOrigin::User => Self::Waiting,
            LoopOrigin::Agent if auto_start => Self::Waiting,
            LoopOrigin::Agent => Self::Paused,
        }
    }

    /// Whether a loop may move from `self` to `to`:
    ///
    /// - paused to waiting (`start`) or stopped;
    /// - waiting to running (it got a slot), paused (held back) or stopped;
    /// - running to done, failed or stopped (its attempt settled);
    /// - failed or stopped to waiting (a retry: a new attempt).
    ///
    /// Done is final.
    #[must_use]
    pub const fn can_become(self, to: Self) -> bool {
        matches!(
            (self, to),
            (Self::Paused, Self::Waiting | Self::Stopped)
                | (Self::Waiting, Self::Running | Self::Paused | Self::Stopped)
                | (Self::Running, Self::Done | Self::Failed | Self::Stopped)
                | (Self::Failed | Self::Stopped, Self::Waiting)
        )
    }

    /// `Ok` when [`Self::can_become`] allows the move, else the refusal naming it.
    pub const fn check(self, loop_id: LoopId, to: Self) -> Result<(), LoopRefusal> {
        if self.can_become(to) {
            Ok(())
        } else {
            Err(LoopRefusal::IllegalTransition {
                loop_id,
                from: self,
                to,
            })
        }
    }
}

impl FromStr for LoopState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for LoopState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Who started a loop or made a chain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LoopOrigin {
    /// The user, from a UI or the CLI.
    #[default]
    User,
    /// An agent, delegating from a running loop.
    Agent,
}

impl LoopOrigin {
    pub const ALL: [Self; 2] = [Self::User, Self::Agent];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "USER",
            Self::Agent => "AGENT",
        }
    }

    /// Its place in the slot order, lowest first: user-started loops take a free slot before
    /// agent-delegated ones (then the oldest first, which is the caller's to break).
    #[must_use]
    pub const fn slot_rank(self) -> i64 {
        match self {
            Self::User => 0,
            Self::Agent => 1,
        }
    }
}

impl FromStr for LoopOrigin {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|value| value.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for LoopOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How a loop's attempts run, and what its children inherit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopSettings {
    /// The agent driver its attempts use; `None` takes the plan's run config, then the default.
    pub driver: Option<String>,
    /// The model its attempts are pinned to, unless the plan's run config pins one (which always
    /// wins, as for any run); `None` takes the plan's run config, else routing.
    pub model: Option<String>,
    /// The effort its attempts' turns use, in the driver's vocabulary, unless the plan's run
    /// config pins one; `None` takes the plan's, else the routed one, else the driver's default.
    pub effort: Option<String>,
    /// Whether the loops and chains its agents delegate start at once (on by default); off, they
    /// land paused as proposals.
    pub auto_start_children: bool,
}

impl Default for LoopSettings {
    fn default() -> Self {
        Self {
            driver: None,
            model: None,
            effort: None,
            auto_start_children: true,
        }
    }
}

/// What a delegate call sets for its child, over what the parent loop would pass down. `None`
/// inherits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoopOverrides {
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub auto_start_children: Option<bool>,
}

impl LoopSettings {
    /// A child's settings: the parent's driver, model, effort and auto-start children, each
    /// unless the delegate call overrides it.
    #[must_use]
    pub fn child(&self, overrides: LoopOverrides) -> Self {
        Self {
            driver: overrides.driver.or_else(|| self.driver.clone()),
            model: overrides.model.or_else(|| self.model.clone()),
            effort: overrides.effort.or_else(|| self.effort.clone()),
            auto_start_children: overrides
                .auto_start_children
                .unwrap_or(self.auto_start_children),
        }
    }
}

/// One plan worked to a pull request. Its attempts are the `plan_runs` rows linked to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Loop {
    pub id: LoopId,
    pub plan_id: PlanId,
    pub state: LoopState,
    pub settings: LoopSettings,
    pub origin: LoopOrigin,
    /// The loop that delegated it, directly or through a chain, while that loop exists. Deleting
    /// the parent unlinks it.
    pub parent_loop_id: Option<LoopId>,
    /// How far it is from a user's loop: 0 for a user's, its parent's plus one for a child, at
    /// most [`MAX_LOOP_DEPTH`].
    pub depth: i64,
    /// The most its attempts' agents may do: a child's is its parent's access (the parent's plan
    /// run config `permissionMode`, under the parent's own cap), which the child never exceeds,
    /// whatever its own plan's run config asks. `None` for a user's loop.
    #[serde(default)]
    pub access_cap: Option<ChatAccess>,
    /// Why its latest attempt failed or why it stopped.
    pub failure_reason: Option<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
    /// When its latest attempt started.
    pub started_at: Option<UnixMillis>,
    /// When it last finished.
    pub finished_at: Option<UnixMillis>,
}

impl Loop {
    /// Whether its agents may delegate: only above [`MAX_LOOP_DEPTH`].
    #[must_use]
    pub const fn can_delegate(&self) -> bool {
        self.depth < MAX_LOOP_DEPTH
    }
}

/// Whether `parent`, which has delegated `children` so far (a chain counts as one), may delegate
/// one more; `Ok` carries the depth of the new child's loops.
pub const fn check_delegation(parent: &Loop, children: i64) -> Result<i64, LoopRefusal> {
    if !parent.can_delegate() {
        return Err(LoopRefusal::TooDeep {
            parent_loop_id: parent.id,
            depth: parent.depth,
            max: MAX_LOOP_DEPTH,
        });
    }
    if children >= MAX_CHILDREN_PER_LOOP {
        return Err(LoopRefusal::TooManyChildren {
            parent_loop_id: parent.id,
            max: MAX_CHILDREN_PER_LOOP,
        });
    }
    Ok(parent.depth + 1)
}

/// What keeps a plan from a new loop or chain entry: one active loop, or one chain entry that
/// holds it ([`ChainEntryState::holds_plan`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum PlanHolder {
    Loop {
        loop_id: LoopId,
        state: LoopState,
    },
    Chain {
        chain_id: ChainId,
        name: String,
        state: ChainEntryState,
    },
}

impl fmt::Display for PlanHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loop { loop_id, state } => write!(f, "loop {loop_id} ({state})"),
            Self::Chain {
                chain_id,
                name,
                state,
            } => write!(f, "chain \"{name}\" ({chain_id}, entry {state})"),
        }
    }
}

/// Why a loop refused a request that was otherwise well formed. The store raises it, the API
/// carries it as a conflict, and a client switches on `kind`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LoopRefusal {
    #[error("loop {loop_id} cannot go from {from} to {to}")]
    IllegalTransition {
        loop_id: LoopId,
        from: LoopState,
        to: LoopState,
    },
    /// The plan already has an active loop, or a chain entry that holds it.
    #[error("plan {plan_id} is held by {holder}")]
    PlanBusy { plan_id: PlanId, holder: PlanHolder },
    #[error(
        "loop {parent_loop_id} is at depth {depth}, the deepest allowed ({max}): it cannot delegate"
    )]
    TooDeep {
        parent_loop_id: LoopId,
        depth: i64,
        max: i64,
    },
    #[error("loop {parent_loop_id} already has {max} children, the most allowed")]
    TooManyChildren { parent_loop_id: LoopId, max: i64 },
    /// The worktree the plan's run would reuse has uncommitted changes and its branch is off the
    /// run's base, so the run would be refused when it claimed a slot; `reason` is that refusal's
    /// own message.
    #[error("{reason}")]
    WorktreeRefused { plan_id: PlanId, reason: String },
    /// The repository's `.openthrottle/browser.json` names sites the user has not approved (or
    /// cannot be used), so the run would be refused when it claimed a slot; `reason` is that
    /// refusal's own message.
    #[error("{reason}")]
    BrowserSitesRefused {
        plan_id: PlanId,
        /// Whose page approves the list.
        repository_id: RepositoryId,
        reason: String,
    },
    /// The run's agent is switched off where the plan runs (`agents.enabled`); `reason` names the
    /// agent and the scope that switched it off.
    #[error("{reason}")]
    AgentOff { plan_id: PlanId, reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_loop(depth: i64) -> Loop {
        Loop {
            id: LoopId::new_v7(),
            plan_id: PlanId::new_v7(),
            state: LoopState::Running,
            settings: LoopSettings::default(),
            origin: LoopOrigin::User,
            parent_loop_id: None,
            depth,
            access_cap: None,
            failure_reason: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn values_round_trip_and_match_serde() -> Result<(), Box<dyn std::error::Error>> {
        for state in LoopState::ALL {
            assert_eq!(state.as_str().parse::<LoopState>()?, state);
            assert_eq!(serde_json::to_string(&state)?, format!("\"{state}\""));
        }
        for origin in LoopOrigin::ALL {
            assert_eq!(origin.as_str().parse::<LoopOrigin>()?, origin);
            assert_eq!(serde_json::to_string(&origin)?, format!("\"{origin}\""));
        }
        Ok(())
    }

    #[test]
    fn the_loop_state_machine() {
        use LoopState::{Done, Failed, Paused, Running, Stopped, Waiting};
        let legal = [
            (Paused, Waiting),
            (Paused, Stopped),
            (Waiting, Running),
            (Waiting, Paused),
            (Waiting, Stopped),
            (Running, Done),
            (Running, Failed),
            (Running, Stopped),
            (Failed, Waiting),
            (Stopped, Waiting),
        ];
        for from in LoopState::ALL {
            for to in LoopState::ALL {
                assert_eq!(
                    from.can_become(to),
                    legal.contains(&(from, to)),
                    "{from} -> {to}"
                );
            }
        }
        let loop_id = LoopId::new_v7();
        assert_eq!(
            Done.check(loop_id, Waiting),
            Err(LoopRefusal::IllegalTransition {
                loop_id,
                from: Done,
                to: Waiting
            })
        );
    }

    #[test]
    fn only_waiting_and_running_are_active() {
        let active: Vec<_> = LoopState::ALL
            .into_iter()
            .filter(|s| s.is_active())
            .collect();
        assert_eq!(active, [LoopState::Waiting, LoopState::Running]);
    }

    #[test]
    fn children_start_unless_auto_start_is_off() {
        assert_eq!(
            LoopState::initial(LoopOrigin::User, false),
            LoopState::Waiting
        );
        assert_eq!(
            LoopState::initial(LoopOrigin::Agent, true),
            LoopState::Waiting
        );
        assert_eq!(
            LoopState::initial(LoopOrigin::Agent, false),
            LoopState::Paused
        );
    }

    #[test]
    fn users_take_slots_before_agents() {
        assert!(LoopOrigin::User.slot_rank() < LoopOrigin::Agent.slot_rank());
    }

    #[test]
    fn a_child_inherits_unless_overridden() {
        let parent = LoopSettings {
            driver: Some("claude".into()),
            model: Some("opus".into()),
            effort: Some("high".into()),
            auto_start_children: false,
        };
        assert_eq!(parent.child(LoopOverrides::default()), parent);
        let child = parent.child(LoopOverrides {
            model: Some("sonnet".into()),
            auto_start_children: Some(true),
            ..LoopOverrides::default()
        });
        assert_eq!(child.driver.as_deref(), Some("claude"));
        assert_eq!(child.model.as_deref(), Some("sonnet"));
        assert_eq!(child.effort.as_deref(), Some("high"));
        assert!(child.auto_start_children);
    }

    #[test]
    fn delegation_stops_at_depth_two_and_five_children() {
        assert_eq!(check_delegation(&a_loop(0), 0), Ok(1));
        assert_eq!(check_delegation(&a_loop(1), 4), Ok(2));
        let grandchild = a_loop(MAX_LOOP_DEPTH);
        assert_eq!(
            check_delegation(&grandchild, 0),
            Err(LoopRefusal::TooDeep {
                parent_loop_id: grandchild.id,
                depth: MAX_LOOP_DEPTH,
                max: MAX_LOOP_DEPTH
            })
        );
        let busy = a_loop(0);
        assert_eq!(
            check_delegation(&busy, MAX_CHILDREN_PER_LOOP),
            Err(LoopRefusal::TooManyChildren {
                parent_loop_id: busy.id,
                max: MAX_CHILDREN_PER_LOOP
            })
        );
    }

    #[test]
    fn a_plan_busy_refusal_names_its_holder() -> Result<(), serde_json::Error> {
        let plan_id = PlanId::new_v7();
        let chain_id = ChainId::new_v7();
        let refusal = LoopRefusal::PlanBusy {
            plan_id,
            holder: PlanHolder::Chain {
                chain_id,
                name: "Queue".into(),
                state: ChainEntryState::Failed,
            },
        };
        assert!(refusal.to_string().contains("chain \"Queue\""));
        let json = serde_json::to_value(&refusal)?;
        assert_eq!(json["kind"], "planBusy");
        assert_eq!(json["holder"]["kind"], "chain");
        assert_eq!(json["holder"]["chainId"], chain_id.to_string());
        assert_eq!(serde_json::from_value::<LoopRefusal>(json)?, refusal);
        Ok(())
    }
}
