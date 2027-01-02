//! "Wake this Mac for automation runs" (plan 9be2c046): the setting, and the policy that keeps
//! [`ot_power::Power`] in step with the automations.
//!
//! [`Service::sync_power`] runs after every scheduler tick (at most a minute apart, and at once
//! when an automation changes or the setting does). It holds the whole policy:
//!
//! - **Wake** (setting on): one wake, a minute before the earliest enabled, approved automation's
//!   next fire or queued resume run, replaced when that changes and cancelled when there is none.
//!   Only the wake `ot-power` owns is touched. Without administrator rights the wake fails with a
//!   "needs admin" error, kept in [`WakeSetting::error`] for Settings.
//! - **Hold** (always for a run, setting on for the lead-in): the Mac is held awake while an
//!   automation run is `RUNNING`, and from the wake until the fire has happened, so a dark wake
//!   with the lid closed does not fall asleep before the run starts.
//!
//! Lid-closed and battery behaviour is documented on `ot-power`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ot_api::domain::{AutomationRunStatus, AutomationRunTrigger, UnixMillis};
use ot_api::{ApiError, WakeSetting, WakeSettingUpdate};
use ot_power::{Awake, PowerError};
use ot_store::StoreError;
use serde::{Deserialize, Serialize};

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "wake-for-automations.json";
/// Its name before plan 73054dd5, read while there is none of the new name. It is left in place.
const FORMER_FILE: &str = "wake-for-schedules.json";
/// The wake is registered this long before the fire, to give the Mac time to come up.
const WAKE_LEAD_MS: i64 = 60_000;
/// The Mac is held awake once the fire is within this long.
const HOLD_WINDOW_MS: i64 = 2 * WAKE_LEAD_MS;

/// What is saved. A missing field takes its default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    enabled: bool,
}

impl Saved {
    fn load(path: &Path) -> Self {
        let former = path.with_file_name(FORMER_FILE);
        let path = if path.exists() { path } else { &former };
        load_json(path, "wake setting file")
    }

    fn save(self, path: &Path) -> std::io::Result<()> {
        save_json(path, &self)
    }
}

#[derive(Debug, Default)]
struct Inner {
    saved: Saved,
    /// The wake last asked for (ms), whether or not it was accepted: a refusal is not retried
    /// every minute, only when the target changes or the setting is toggled.
    /// The outer `None` is "never asked": the first sync after start (or a toggle) always asks,
    /// which also cancels a wake an earlier `otd` left behind.
    requested: Option<Option<i64>>,
    /// The wake the platform accepted.
    next_wake: Option<i64>,
    error: Option<String>,
    hold: Option<Awake>,
}

/// The setting and what the scheduler last did about it.
#[derive(Debug)]
pub(crate) struct PowerState {
    file: PathBuf,
    inner: Mutex<Inner>,
}

impl PowerState {
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = Saved::load(&file);
        Self {
            file,
            inner: Mutex::new(Inner {
                saved,
                ..Inner::default()
            }),
        }
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Service {
    /// The setting and the wake registered for it.
    pub(crate) fn wake_setting(&self) -> WakeSetting {
        let inner = self.power_state.inner();
        WakeSetting {
            enabled: inner.saved.enabled,
            supported: self.config.power.can_wake(),
            next_wake_at: inner.next_wake.map(UnixMillis),
            error: inner.error.clone(),
        }
    }

    /// `wake.set`: save the setting, apply it now, and report what happened.
    pub(crate) async fn wake_update(
        &self,
        update: WakeSettingUpdate,
    ) -> Result<WakeSetting, ApiError> {
        if let Some(enabled) = update.enabled {
            if enabled && !self.config.power.can_wake() {
                return Err(ApiError::Invalid(
                    "waking the Mac for automation runs is only supported on macOS".to_owned(),
                ));
            }
            let saved = Saved { enabled };
            saved
                .save(&self.power_state.file)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            let mut inner = self.power_state.inner();
            inner.saved = saved;
            // A new decision: try again even if the last target was refused.
            inner.requested = None;
            inner.error = None;
        }
        if let Err(err) = self.sync_power(self.now()).await {
            return Err(ApiError::Internal(err.to_string()));
        }
        Ok(self.wake_setting())
    }

    /// Bring the wake and the hold in line with the automations at `now`.
    pub(crate) async fn sync_power(&self, now: UnixMillis) -> Result<(), StoreError> {
        let enabled = self.power_state.inner().saved.enabled;
        let target = if enabled {
            self.store.earliest_wake_target(now).await?.map(|at| at.0)
        } else {
            None
        };
        let waiting: HashSet<_> = self
            .store
            .waiting_automation_runs()
            .await?
            .into_iter()
            .map(|run| run.id)
            .collect();
        let running = self
            .store
            .open_automation_runs()
            .await?
            .iter()
            .any(|run| match run.status {
                AutomationRunStatus::Running => true,
                // A resume run waits queued, possibly for hours, for the limit to lift.
                // One that waits its turn holds nothing: the run it waits for does, or is itself
                // waiting for a person.
                AutomationRunStatus::Queued => {
                    run.trigger != AutomationRunTrigger::Resume && !waiting.contains(&run.id)
                }
                // `WAITING` waits for a person, possibly for days: let the Mac sleep.
                _ => false,
            });
        let lead_in = target.is_some_and(|at| at - now.0 <= HOLD_WINDOW_MS);
        // A wake less than a lead from now cannot be registered in time; the Mac is awake anyway.
        let wake = target.map(|at| at - WAKE_LEAD_MS).filter(|at| *at > now.0);

        let mut inner = self.power_state.inner();
        // Where no wake can be scheduled there is none to cancel either.
        if self.config.power.can_wake() && inner.requested != Some(wake) {
            inner.requested = Some(wake);
            match self.config.power.set_wake(wake) {
                Ok(()) => {
                    inner.next_wake = wake;
                    inner.error = None;
                }
                Err(err) => {
                    let message = match err {
                        PowerError::NeedsAdmin => format!(
                            "{err}. Automation runs still fire while the Mac is awake; run otd as an administrator (root) to wake it"
                        ),
                        other => other.to_string(),
                    };
                    tracing::warn!(error = %message, "could not register a wake for automation runs");
                    inner.next_wake = None;
                    // Cancelling while off is housekeeping; only a refused wake is the user's to see.
                    inner.error = enabled.then_some(message);
                }
            }
        }
        if running || lead_in {
            if inner.hold.is_none() {
                match self.config.power.keep_awake("OpenThrottle automation run") {
                    Ok(hold) => inner.hold = Some(hold),
                    Err(err) => {
                        tracing::warn!(%err, "could not keep this computer awake for a run")
                    }
                }
            }
        } else {
            inner.hold = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_saved_under_the_former_name_still_applies() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join(FILE);
        assert!(!Saved::load(&file).enabled);
        std::fs::write(dir.path().join(FORMER_FILE), r#"{"enabled": true}"#)?;
        assert!(Saved::load(&file).enabled);
        // What is saved since wins.
        Saved { enabled: false }.save(&file)?;
        assert!(!Saved::load(&file).enabled);
        Ok(())
    }
}
