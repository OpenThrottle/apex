//! What a screen model asks the outside world to do. The driver performs an effect and reports
//! back with events; a model never waits.

use std::time::Duration;

use ot_client::PhoneAccessUpdate;
use ot_client::domain::{DeviceId, PlanId, RunId};

/// Every effect any screen can ask for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// `plan.list` plus every plan's tasks, for the list's progress.
    LoadPlans,
    /// A plan, its tasks and its runs.
    LoadPlan {
        plan_id: PlanId,
    },
    /// What the live run screen shows: the plan, its tasks and its runs.
    LoadRun {
        plan_id: PlanId,
    },
    StartRun {
        plan_id: PlanId,
    },
    CancelRun {
        plan_id: PlanId,
        run_id: RunId,
    },
    /// After `delay`, read the plan's output above `after` and the run's current state. A timer
    /// effect: the model polls by asking for the next one.
    PollOutput {
        plan_id: PlanId,
        run_id: RunId,
        after: Option<i64>,
        delay: Duration,
        /// Echoed back, so a stale poll chain is ignored.
        generation: u64,
    },
    Search {
        query: String,
    },
    /// After `delay`, report `DebounceElapsed { token }`.
    Debounce {
        token: u64,
        delay: Duration,
    },
    /// A round trip, to show the daemon's latency in settings.
    Ping,
    /// Start the one status-event stream (every plan), replaying from `since`.
    Subscribe {
        since: Option<i64>,
    },
    /// After `delay`, read the paired devices. `generation` is echoed back so a pairing poll that
    /// was dismissed stops itself.
    LoadDevices {
        delay: Duration,
        generation: u64,
    },
    /// Ask the daemon for a one-time pairing code.
    BeginPairing,
    RevokeDevice {
        device_id: DeviceId,
    },
    /// Read whether the daemon serves phones.
    LoadPhoneAccess,
    /// Change whether (and where) the daemon serves phones.
    SetPhoneAccess {
        update: PhoneAccessUpdate,
    },
    /// Drop the connection and keep trying to make a new one.
    Reconnect,
    /// The state worth keeping offline changed: write the cache soon (coalesced).
    Persist,
}
