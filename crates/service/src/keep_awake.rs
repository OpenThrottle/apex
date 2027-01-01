//! "Keep this Mac awake" (plan 01a2cdeb): the setting, and the one hold taken for it.
//!
//! While it is on, `otd` holds [`ot_power::Power::keep_display_awake`] the whole time it runs.
//! [`Service::sync_keep_awake`] runs first in every scheduler tick (the first is at startup, then
//! at most a minute apart) and at once when the setting changes. It takes the hold, and takes it
//! again after it ended on its own or could not start.
//!
//! On macOS the hold is a `caffeinate` watching this process, on Windows a power request of it, so it
//! goes when `otd` does, however that ends. An update replaces the process, and the new `otd` takes its own hold.
//!
//! The holds for automation runs (`power.rs`) and loops are apart from this one and do not depend
//! on the setting.

use std::path::PathBuf;
use std::sync::Mutex;

use ot_api::{ApiError, KeepAwakeSetting, KeepAwakeSettingUpdate};
use ot_power::{DisplayAwake, Power};
use serde::{Deserialize, Serialize};

use crate::Service;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "keep-awake.json";

/// What is saved. A missing field takes its default.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    enabled: bool,
}

#[derive(Debug, Default)]
struct Inner {
    saved: Saved,
    hold: Option<DisplayAwake>,
    /// Why the last start failed.
    error: Option<String>,
}

impl Inner {
    /// Bring the hold in line with the setting.
    fn sync(&mut self, power: &dyn Power) {
        if !self.saved.enabled || !power.supported() {
            self.hold = None;
            self.error = None;
            return;
        }
        if self.hold.as_mut().is_some_and(DisplayAwake::is_alive) {
            return;
        }
        if self.hold.take().is_some() {
            tracing::info!("what kept this computer awake ended on its own; starting it again");
        }
        match power.keep_display_awake() {
            Ok(hold) => {
                self.hold = Some(hold);
                self.error = None;
            }
            Err(err) => {
                let message = err.to_string();
                // Tried again every tick: say it once.
                if self.error.as_ref() != Some(&message) {
                    tracing::warn!(error = %message, "could not keep this computer awake");
                }
                self.error = Some(message);
            }
        }
    }

    fn setting(&mut self, power: &dyn Power) -> KeepAwakeSetting {
        KeepAwakeSetting {
            enabled: self.saved.enabled,
            supported: power.supported(),
            active: self.hold.as_mut().is_some_and(DisplayAwake::is_alive),
            error: self.error.clone(),
        }
    }
}

/// The setting and the hold in force.
#[derive(Debug)]
pub(crate) struct KeepAwakeState {
    file: PathBuf,
    inner: Mutex<Inner>,
}

impl KeepAwakeState {
    pub(crate) fn load(file: PathBuf) -> Self {
        let saved = load_json(&file, "keep-awake setting file");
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
    /// The setting and whether the Mac is being kept awake for it.
    pub(crate) fn keep_awake_setting(&self) -> KeepAwakeSetting {
        self.keep_awake.inner().setting(&*self.config.power)
    }

    /// `keepAwake.set`: save the setting, apply it now, and report what happened.
    pub(crate) fn keep_awake_update(
        &self,
        update: &KeepAwakeSettingUpdate,
    ) -> Result<KeepAwakeSetting, ApiError> {
        let power = &*self.config.power;
        // Held throughout, so the file and the hold agree when two changes cross.
        let mut inner = self.keep_awake.inner();
        if let Some(enabled) = update.enabled {
            if enabled && !power.supported() {
                return Err(ApiError::Invalid(
                    "keeping this computer awake is only supported on macOS and Windows".to_owned(),
                ));
            }
            let saved = Saved { enabled };
            save_json(&self.keep_awake.file, &saved)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            inner.saved = saved;
        }
        inner.sync(power);
        Ok(inner.setting(power))
    }

    /// Take, retake or drop the hold, as the setting says. A failure is kept for
    /// [`KeepAwakeSetting::error`].
    pub(crate) fn sync_keep_awake(&self) {
        self.keep_awake.inner().sync(&*self.config.power);
    }
}
