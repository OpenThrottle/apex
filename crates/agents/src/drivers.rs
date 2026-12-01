//! The registry of agent drivers, by id.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use ot_api::domain::DriverCapabilities;

use crate::AgentDriver;
use crate::claude::ClaudeDriver;

/// The agent drivers a plan run or a chat can name, by id. Shared by `ot-loop` and `ot-chat`.
#[derive(Clone, Default)]
pub struct Drivers {
    drivers: BTreeMap<String, Arc<dyn AgentDriver>>,
}

impl fmt::Debug for Drivers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.drivers.keys()).finish()
    }
}

impl Drivers {
    /// The real drivers: `claude` (the `claude` on PATH, or `OT_CLAUDE_BIN`).
    #[must_use]
    pub fn standard() -> Self {
        Self::default().with("claude", Arc::new(ClaudeDriver::default()))
    }

    /// Add (or replace) the driver named `id`.
    #[must_use]
    pub fn with(mut self, id: &str, driver: Arc<dyn AgentDriver>) -> Self {
        self.drivers.insert(id.to_owned(), driver);
        self
    }

    /// What each driver declares (ADR-24), by driver id: `chat.capabilities`.
    #[must_use]
    pub fn capabilities(&self) -> Vec<DriverCapabilities> {
        self.drivers
            .values()
            .map(|driver| driver.capabilities())
            .collect()
    }

    /// The driver named `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<Arc<dyn AgentDriver>> {
        self.drivers.get(id).cloned()
    }
}
