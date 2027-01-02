//! Wire types of the `automation.state.*` methods: what an automation's scripts keep from one run to the
//! next with `ot state` (plan 01a2cfe3, B4 to B6).

use std::fmt;

use ot_domain::{AutomationId, AutomationRunId, UnixMillis};
use serde::{Deserialize, Serialize};

/// Whose state is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AutomationStateOf {
    /// That of the automation a command run belongs to, while the run is running: a script's own.
    #[serde(rename_all = "camelCase")]
    Run {
        run_id: AutomationRunId,
    },
    Automation {
        id: AutomationId,
    },
}

/// A saved value. Its `Debug` has only its size, so that none is ever logged.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SavedValue(pub String);

impl fmt::Debug for SavedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SavedValue({} bytes)", self.0.len())
    }
}

/// A key of an automation's state, without its value (`automation.state.get` has it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationStateEntry {
    pub key: String,
    /// The size of its value.
    pub bytes: u64,
    /// When it was last set.
    pub updated_at: UnixMillis,
}
