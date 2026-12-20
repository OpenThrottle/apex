//! The macOS privacy permissions `otd` needs for what its agents do (plan 01a272da): today only
//! Screen Recording, which a `screenshot` task needs to capture the running app.
//!
//! [`Permissions`] is the whole surface. The status is read in `otd`'s own process
//! (`CGPreflightScreenCaptureAccess`), because TCC treats `otd` as the responsible process for
//! what its agents run, and looks the grant up under the app's bundle id ([`BUNDLE_ID`]).
//!
//! # Why asking resets first
//!
//! `CGRequestScreenCaptureAccess` returns false at once, with no prompt, whenever an entry for the
//! bundle id already exists, even a stale one: its code requirement names the signing certificate
//! the entry was made with, and a rebuild signed with another certificate (local ↔ Apple
//! Development, ad hoc, a rotated free-account certificate) never matches it. Toggling it off and
//! on in System Settings does not rewrite the requirement. So [`Permissions::reset_and_ask`] runs
//! `tccutil reset ScreenCapture <bundle id>` first. That loses nothing: an entry that does not
//! match grants nothing.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::MacPermissions;

/// The bundle identifier of the app `otd` ships in: the subject TCC keeps its grants under.
pub const BUNDLE_ID: &str = "ai.openthrottle.apex.dioxus";

/// The `tccutil` service name for Screen Recording.
pub const SCREEN_CAPTURE_SERVICE: &str = "ScreenCapture";

/// Where the user switches Screen Recording on.
pub const SCREEN_RECORDING_PANE: &str =
    "System Settings > Privacy & Security > Screen & System Audio Recording";

/// The launchd label of `otd`'s login item, for `launchctl kickstart`.
pub const OTD_LAUNCH_LABEL: &str = "ai.openthrottle.otd";

/// The command that restarts `otd`.
#[must_use]
pub fn restart_otd_command() -> String {
    format!("launchctl kickstart -k gui/$(id -u)/{OTD_LAUNCH_LABEL}")
}

/// How to give `otd` Screen Recording, as ordered steps: grant it, then restart `otd` if it still
/// reports the permission missing. Shared by the loop's refusal and `ot doctor`, so both name the
/// same entry and commands.
#[must_use]
pub fn screen_recording_fix() -> String {
    format!(
        "(1) grant it: use Reset and ask in OpenThrottle > Settings > Permissions and approve the \
         macOS prompt, or switch on OpenThrottle in {SCREEN_RECORDING_PANE}. If OpenThrottle is \
         already switched on there, its entry is from an earlier signing certificate, so use Reset \
         and ask. `tccutil reset {SCREEN_CAPTURE_SERVICE} {BUNDLE_ID}` only clears the old entry: \
         the permission must still be granted afterwards. (2) If otd still reports it as missing, \
         restart otd, because quitting the app does not stop it: `{}`. This interrupts running \
         loops and chats.",
        restart_otd_command()
    )
}

/// How one permission stands for `otd`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// `otd` may use it.
    Granted,
    /// It may not, whether never asked, refused, or switched on with a stale entry.
    NotGranted,
    /// This platform has no such permission (everything but macOS).
    NotApplicable,
}

/// Why a reset or a request failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PermissionError(pub String);

/// `otd`'s privacy permissions.
pub trait Permissions: Send + Sync + fmt::Debug {
    /// Screen Recording as `otd` has it now. Never prompts.
    fn screen_recording(&self) -> Status;

    /// Reset the app's Screen Recording entry, ask macOS for it (the prompt appears) and read the
    /// status again. The prompt is answered later, so the status it returns is usually still
    /// [`Status::NotGranted`]; reading again once the user has answered gives the new one.
    ///
    /// # Errors
    ///
    /// [`PermissionError`] when `tccutil` cannot run or refuses.
    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError>;
}

/// The platform's implementation: CoreGraphics on macOS, [`NoPermissions`] elsewhere.
#[must_use]
pub fn system() -> Arc<dyn Permissions> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacPermissions)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(NoPermissions)
    }
}

/// Every other platform: nothing to grant.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoPermissions;

impl Permissions for NoPermissions {
    fn screen_recording(&self) -> Status {
        Status::NotApplicable
    }

    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
        Ok(Status::NotApplicable)
    }
}

/// A [`Permissions`] for tests: a status the test sets, and a count of the asks.
#[derive(Clone, Debug)]
pub struct FakePermissions {
    state: Arc<Mutex<FakeState>>,
}

#[derive(Debug)]
struct FakeState {
    status: Status,
    /// What the status becomes once asked.
    after_ask: Status,
    asks: usize,
}

impl FakePermissions {
    /// Reports `status` until asked, then `after_ask`.
    #[must_use]
    pub fn new(status: Status, after_ask: Status) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                status,
                after_ask,
                asks: 0,
            })),
        }
    }

    /// How many times it was asked.
    #[must_use]
    pub fn asks(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .asks
    }
}

impl Permissions for FakePermissions {
    fn screen_recording(&self) -> Status {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .status
    }

    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.asks += 1;
        state.status = state.after_ask;
        Ok(state.status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fake_changes_its_status_when_asked() {
        let fake = FakePermissions::new(Status::NotGranted, Status::Granted);
        assert_eq!(fake.screen_recording(), Status::NotGranted);
        assert_eq!(fake.reset_and_ask_screen_recording(), Ok(Status::Granted));
        assert_eq!(fake.screen_recording(), Status::Granted);
        assert_eq!(fake.asks(), 1);
    }

    #[test]
    fn the_fix_grants_first_then_restarts_otd() {
        let fix = screen_recording_fix();
        let grant = fix.find("Reset and ask").unwrap_or(usize::MAX);
        let restart = fix.find(&restart_otd_command()).unwrap_or(0);
        assert!(grant < restart, "{fix}");
        assert!(fix.contains("interrupts running loops and chats"), "{fix}");
        assert!(fix.contains("only clears the old entry"), "{fix}");
        assert!(fix.contains("launchctl kickstart -k gui/$(id -u)/ai.openthrottle.otd"));
    }

    #[test]
    fn other_platforms_have_nothing_to_grant() {
        assert_eq!(NoPermissions.screen_recording(), Status::NotApplicable);
    }
}
