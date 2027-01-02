//! Loop slots (OT plan 01a25266, decision 3): `plan_run` jobs get a pool of
//! [`MAX_LOOP_SLOTS`] workers of their own, and the global `loops.maxConcurrent` setting decides
//! how many of them claim. A loop beyond it waits as a queued job; the claim takes a user's run
//! before an agent's, then the oldest (the job's priority, [`ot_api::domain::LoopOrigin`]).

use ot_api::domain::{MAX_LOOP_SLOTS, SettingKey, loop_slots};

use crate::Service;

/// How many loop workers the daemon starts: every slot the setting may open.
pub(crate) fn pool_size() -> usize {
    usize::try_from(MAX_LOOP_SLOTS).unwrap_or(1)
}

impl Service {
    /// Read `loops.maxConcurrent` and open that many loop slots. A lower value lets the runs
    /// under way finish and claims nothing more until one is free; a higher one starts waiting
    /// runs at once. On a read failure the slots stay as they were.
    pub(crate) async fn refresh_loop_slots(&self) {
        match self
            .store
            .resolve_setting(SettingKey::LoopsMaxConcurrent, None)
            .await
        {
            Ok(resolved) => {
                let open = loop_slots(&resolved.value);
                self.loop_slots.send_if_modified(|slots| {
                    let changed = *slots != open;
                    *slots = open;
                    changed
                });
            }
            Err(err) => tracing::warn!(%err, "could not read how many loops may run at once"),
        }
    }

    /// Hand `agents.niceness` to what starts agents and gate commands.
    pub(crate) async fn refresh_agent_niceness(&self) {
        match self
            .store
            .resolve_setting(SettingKey::AgentsNiceness, None)
            .await
        {
            Ok(resolved) => {
                if let Some(niceness) = resolved.value.as_u64().and_then(|n| u8::try_from(n).ok()) {
                    ot_agents::priority::set_niceness(niceness);
                }
            }
            Err(err) => tracing::warn!(%err, "could not read how agents yield to otd"),
        }
    }

    /// After a settings write: apply it where `otd` holds it in memory.
    pub(crate) async fn on_setting_changed(&self, key: SettingKey) {
        if key == SettingKey::LoopsMaxConcurrent {
            self.refresh_loop_slots().await;
        }
        if key == SettingKey::AutomationsMaxConcurrent {
            self.automation_limit_changed().await;
        }
        if key == SettingKey::AgentsNiceness {
            self.refresh_agent_niceness().await;
        }
        if key == SettingKey::SourceControlAutoPull {
            self.auto_pull_changed().await;
        }
        if key == SettingKey::DiagnosticsOtlpTracesUrl {
            self.refresh_trace_export().await;
        }
        if key == SettingKey::PowerProfile {
            self.refresh_background().await;
        }
        // Nothing for any other key.
        self.apply_retention(key).await;
    }
}
