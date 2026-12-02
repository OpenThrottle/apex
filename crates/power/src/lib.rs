//! Power management for scheduled runs (plan 9be2c046): wake the Mac shortly before a schedule
//! fires, and keep it awake while a run is going. macOS only; every other platform gets
//! [`NoPower`], which does nothing and says it is unsupported.
//!
//! [`Power`] is the whole surface. `ot-service` decides *when* (the earliest enabled, approved
//! fire, minus a minute) and calls it; this crate only talks to IOKit.
//!
//! # What needs administrator rights
//!
//! Measured on macOS 26, as a normal user:
//!
//! | Call | Without root |
//! | --- | --- |
//! | `IOPMAssertionCreateWithName` (prevent idle system sleep) | works |
//! | `IOPMCopyScheduledPowerEvents` (list pending wakes) | works |
//! | `IOPMSchedulePowerEvent` (wake or power on) | `kIOReturnNotPrivileged` |
//! | `IOPMCancelScheduledPowerEvent` | `kIOReturnNotPrivileged` |
//! | `pmset schedule wake …` | "must be run as root" |
//!
//! So holding the Mac awake mid-run always works, while a scheduled wake works only when `otd`
//! runs as root. A login item runs as the user, so it gets [`PowerError::NeedsAdmin`] and Settings
//! shows it. There is no privileged helper (nothing here asks for a password or installs a
//! daemon); run `otd` as a root launchd daemon if you want the wake, or leave the Mac awake.
//! Only wakes this crate created are ever touched: they carry [`SCHEDULER_ID`].
//!
//! # Lid closed and battery
//!
//! A scheduled wake with the lid closed is a "dark wake": the Mac runs without the display and,
//! unless something holds it awake, goes back to sleep after a short while. So `ot-service` also
//! holds an assertion from the wake until the fire has happened and the run is over. The assertion
//! is `PreventUserIdleSystemSleep`: it stops idle sleep, **not** sleep from closing the lid (macOS
//! sleeps a laptop on lid close on battery, and on power unless an external display is attached
//! and awake). A wake does not turn the display on with the lid closed and does not mean the run
//! finishes: close the lid again mid-run and the run waits for the next wake. On battery a wake
//! costs one dark wake per fire plus the run itself; that is why the setting is off by default.

use std::fmt;

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::MacPower;

mod fake;
pub use fake::FakePower;

/// The id every wake this crate schedules carries (IOKit's "scheduled by"): how it recognises and
/// replaces its own wake and leaves everyone else's alone.
pub const SCHEDULER_ID: &str = "com.openthrottle.otd.scheduled-run";

/// Why a power call failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PowerError {
    /// Scheduling a wake needs administrator rights `otd` does not have.
    #[error(
        "scheduling a wake needs administrator rights: otd runs as a normal user, and macOS lets only root schedule a wake"
    )]
    NeedsAdmin,
    /// This platform cannot do it.
    #[error("not supported on this platform")]
    Unsupported,
    /// IOKit refused, with its return code.
    #[error("{0}")]
    Failed(String),
}

/// Keeps the Mac from sleeping on idle while it is alive; dropping it lets go.
pub struct Awake(#[allow(dead_code)] Box<dyn Send + Sync>);

impl Awake {
    /// Wrap a guard whose `Drop` releases the hold.
    #[must_use]
    pub fn new(guard: impl Send + Sync + 'static) -> Self {
        Self(Box::new(guard))
    }
}

impl fmt::Debug for Awake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Awake")
    }
}

/// Power management.
pub trait Power: Send + Sync + fmt::Debug {
    /// Whether this platform can wake and hold the Mac at all (false off macOS).
    fn supported(&self) -> bool;

    /// Make `at` (milliseconds since the Unix epoch) the one pending wake this crate owns,
    /// replacing any it made before; `None` cancels it. Never touches another app's wake.
    ///
    /// # Errors
    ///
    /// [`PowerError::NeedsAdmin`] without root; [`PowerError::Unsupported`] off macOS.
    fn set_wake(&self, at: Option<i64>) -> Result<(), PowerError>;

    /// The wake this crate has pending, as milliseconds since the epoch.
    fn pending_wake(&self) -> Option<i64>;

    /// Hold the Mac awake (no idle sleep) until the returned [`Awake`] is dropped. Needs no
    /// administrator rights.
    ///
    /// # Errors
    ///
    /// [`PowerError::Failed`] when IOKit refuses; [`PowerError::Unsupported`] off macOS.
    fn keep_awake(&self, reason: &str) -> Result<Awake, PowerError>;
}

/// The platform's implementation: IOKit on macOS, [`NoPower`] elsewhere.
#[must_use]
pub fn system() -> std::sync::Arc<dyn Power> {
    #[cfg(target_os = "macos")]
    {
        std::sync::Arc::new(MacPower)
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::sync::Arc::new(NoPower)
    }
}

/// Does nothing: every other platform.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPower;

impl Power for NoPower {
    fn supported(&self) -> bool {
        false
    }

    fn set_wake(&self, _at: Option<i64>) -> Result<(), PowerError> {
        Err(PowerError::Unsupported)
    }

    fn pending_wake(&self) -> Option<i64> {
        None
    }

    fn keep_awake(&self, _reason: &str) -> Result<Awake, PowerError> {
        Err(PowerError::Unsupported)
    }
}
