//! "Keep this Mac awake" (plan 01a2cdeb): the setting, and the one hold taken for it.
//!
//! While it is on, `otd` holds [`ot_power::Power::keep_display_awake`] the whole time it runs.
//! [`Service::sync_keep_awake`] runs first in every scheduler tick (the first is at startup, then
//! at most a minute apart) and at once when the setting changes. It takes the hold, and takes it
//! again after it ended on its own or could not start.
//!
//! On macOS the hold is a `caffeinate` watching this process, so it goes when `otd` does, however
//! that ends. An update replaces the process, and the new `otd` takes its own hold.
//!
//! **During chat turns** (`duringTurns`, on by default, plan 01a2d21b) is a second hold, of idle
//! sleep only ([`ot_power::Power::keep_awake`]): one for all running turns, on any driver.
//! [`Service::turn_awake_loop`] follows the chat events and reads the running turns again after
//! each change. A turn that has waited [`crate::Config::turn_wait_hold`] on a card stops counting
//! until it is answered, and under Battery saver the hold is let go on battery.
//!
//! The holds for automation runs (`power.rs`) and loops are apart from these and do not depend
//! on either setting.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use ot_api::domain::{PowerProfile, UnixMillis};
use ot_api::{ApiError, KeepAwakeSetting, KeepAwakeSettingUpdate};
use ot_power::{Awake, DisplayAwake, Power};
use ot_store::ChatStreamItem;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::Service;
use crate::background::Conditions;
use crate::settings_file::{load_json, save_json};

/// The file's name, in the data folder.
pub(crate) const FILE: &str = "keep-awake.json";

/// How long the turn loop goes without reading the running turns again, whatever it heard.
const RESYNC_EVERY: Duration = Duration::from_secs(60);

/// What is saved. A missing field takes its default.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    enabled: bool,
    during_turns: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            enabled: false,
            during_turns: true,
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    saved: Saved,
    hold: Option<DisplayAwake>,
    /// Why the last start failed.
    error: Option<String>,
    /// Whether a running turn counts towards staying awake, as last read.
    turn_counts: bool,
    turn_hold: Option<Awake>,
    /// Why the last turn hold was refused, so it is said once.
    turn_error: Option<String>,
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
            tracing::info!("what kept the Mac awake ended on its own; starting it again");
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
                    tracing::warn!(error = %message, "could not keep the Mac awake");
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
            during_turns: self.saved.during_turns,
        }
    }

    /// Bring the turns' hold in line with the setting, the turns and the host.
    fn sync_turns(&mut self, power: &dyn Power, conditions: Conditions) {
        let saving_battery = conditions.profile == PowerProfile::BatterySaver
            && conditions.host.on_battery == Some(true);
        if !self.saved.during_turns || !self.turn_counts || saving_battery || !power.supported() {
            self.turn_hold = None;
            return;
        }
        if self.turn_hold.is_some() {
            return;
        }
        match power.keep_awake("OpenThrottle chat turn") {
            Ok(hold) => {
                self.turn_hold = Some(hold);
                self.turn_error = None;
            }
            Err(err) => {
                let message = err.to_string();
                if self.turn_error.as_ref() != Some(&message) {
                    tracing::warn!(error = %message, "could not keep the Mac awake for a turn");
                }
                self.turn_error = Some(message);
            }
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
        if update.enabled.is_some() || update.during_turns.is_some() {
            if (update.enabled == Some(true) || update.during_turns == Some(true))
                && !power.supported()
            {
                return Err(ApiError::Invalid(
                    "keeping this computer awake is only supported on macOS".to_owned(),
                ));
            }
            let saved = Saved {
                enabled: update.enabled.unwrap_or(inner.saved.enabled),
                during_turns: update.during_turns.unwrap_or(inner.saved.during_turns),
            };
            save_json(&self.keep_awake.file, &saved)
                .map_err(|err| ApiError::Internal(format!("cannot save the setting: {err}")))?;
            inner.saved = saved;
        }
        inner.sync(power);
        inner.sync_turns(power, *self.background.borrow());
        Ok(inner.setting(power))
    }

    /// Take, retake or drop the hold, as the setting says. A failure is kept for
    /// [`KeepAwakeSetting::error`].
    pub(crate) fn sync_keep_awake(&self) {
        self.keep_awake.inner().sync(&*self.config.power);
    }

    /// Read the running turns and take or drop their hold. Returns how long until one that waits on
    /// the user stops counting. Turns that cannot be read leave things as they were.
    async fn sync_turn_awake(&self) -> Option<Duration> {
        let waiting = match self.store.running_turns_waiting_since().await {
            Ok(waiting) => waiting,
            Err(err) => {
                tracing::warn!(%err, "could not read the running turns");
                return None;
            }
        };
        let limit = self.config.turn_wait_hold;
        let now = UnixMillis::now().0;
        let mut counts = false;
        let mut next: Option<Duration> = None;
        for since in waiting {
            let Some(since) = since else {
                counts = true;
                continue;
            };
            let waited =
                Duration::from_millis(u64::try_from(now.saturating_sub(since.0)).unwrap_or(0));
            if let Some(left) = limit.checked_sub(waited).filter(|left| !left.is_zero()) {
                counts = true;
                next = Some(next.map_or(left, |next| next.min(left)));
            }
        }
        let mut inner = self.keep_awake.inner();
        inner.turn_counts = counts;
        inner.sync_turns(&*self.config.power, *self.background.borrow());
        next
    }

    /// Keep the Mac awake while chat turns run, until `shutdown` is `true`.
    pub(crate) async fn turn_awake_loop(&self, mut shutdown: watch::Receiver<bool>) {
        // Taken before the first read, so no change falls between them.
        let mut chats = self.store.subscribe_chat_list();
        let mut conditions = self.background.subscribe();
        while !*shutdown.borrow() {
            conditions.mark_unchanged();
            let next = self.sync_turn_awake().await;
            let wait = next.map_or(RESYNC_EVERY, |next| next.min(RESYNC_EVERY));
            tokio::select! {
                () = a_chat_changed(&mut chats) => {}
                Ok(()) = conditions.changed() => {}
                () = tokio::time::sleep(wait) => {}
                _ = shutdown.changed() => {}
            }
        }
        self.keep_awake.inner().turn_hold = None;
    }
}

/// Return once a chat's row changed, which every start, end, card and answer of a turn does. What
/// else is queued is taken with it, so a burst is read once.
async fn a_chat_changed(chats: &mut broadcast::Receiver<ChatStreamItem>) {
    loop {
        match chats.recv().await {
            Ok(ChatStreamItem::ListChanged(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {
                break;
            }
            Ok(_) => {}
            // Never: the store this service holds is the sender.
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
    while !matches!(
        chats.try_recv(),
        Err(broadcast::error::TryRecvError::Empty | broadcast::error::TryRecvError::Closed)
    ) {}
}

#[cfg(test)]
#[path = "keep_awake/tests.rs"]
mod tests;
