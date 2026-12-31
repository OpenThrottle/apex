//! The macOS privacy permissions OpenThrottle needs. `otd` needs Screen Recording for what its
//! agents do (plan 01a272da): a `screenshot` task captures the running app. The app needs it to
//! capture a window for SnapShots, and Accessibility to read that window's text (plan 01a2bf4e).
//!
//! [`Permissions`] is the whole surface. TCC treats `otd` as the responsible process for what its
//! agents run, and looks the grant up under the app's bundle id ([`BUNDLE_ID`]).
//!
//! # Why each read is a new process
//!
//! `otd` runs for weeks, and a process may go on getting the answer it got first from
//! `CGPreflightScreenCaptureAccess`, so a grant made meanwhile would need an `otd` restart, which
//! interrupts running loops and chats. So `otd` runs its own executable with [`PROBE_ARG`] for
//! every read ([`from_otd`]): the child ([`answer_probe`]) is judged by `otd`'s grant like any
//! other process it starts, prints the status and exits. If it cannot, `otd` asks in its own
//! process and logs a warning (plan 01a2b345). The app does the same with its own executable
//! ([`from_app`]), for both permissions.
//!
//! The new process says what macOS allows now, which need not be what the running app can use:
//! when it says granted and the app's own answer is still no, the app must be reopened.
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
//!
//! That holds only for an entry that grants nothing, so the app asks plainly first
//! ([`Permissions::ask_screen_recording`]), and resets when the user presses the button for it.
//! The app and `otd` have one bundle id and so one entry: a reset clears it for both.
//! `cargo xtask dev-app` has an id and an entry of its own, and [`from_app`] resets that one.
//!
//! # One entry for the app and `otd`, as seen
//!
//! On macOS 27.3, 2026-12-31, with a `package-dioxus` build signed with the Apple Development
//! certificate of the installed app, on a Mac where `otd` had Screen Recording: `ot-app`, opened by
//! `open` and so answering for itself, read it as granted too, though that build had never asked.
//! Accessibility, which nothing had been given, read as not granted for both. The dev app, with
//! its own id, read Screen Recording as not granted when opened the same way, and as granted when
//! run from a process of `otd`'s, which then answers for it. So a grant for one covers the other,
//! and `open` is the way to read the app's own answer. A new grant and a removal were not tried.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod probe;

#[cfg(target_os = "macos")]
pub use mac::MacPermissions;

/// The bundle identifier of the app `otd` ships in: the subject TCC keeps its grants under.
pub const BUNDLE_ID: &str = "ai.openthrottle.apex.dioxus";

/// The `tccutil` service name for Screen Recording.
pub const SCREEN_CAPTURE_SERVICE: &str = "ScreenCapture";

/// Where the user switches Screen Recording on.
pub const SCREEN_RECORDING_PANE: &str =
    "System Settings > Privacy & Security > Screen & System Audio Recording";

/// The one argument that makes `otd` print its Screen Recording status and exit. Internal: not in
/// `otd --help`.
pub const PROBE_ARG: &str = "--screen-recording-status";

/// The same for Accessibility, which only the app asks for.
pub const ACCESSIBILITY_PROBE_ARG: &str = "--accessibility-status";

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

/// How one permission stands for the program that asks: `otd` or the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// It may use it.
    Granted,
    /// It may not, whether never asked, refused, or switched on with a stale entry.
    NotGranted,
    /// This platform has no such permission (everything but macOS).
    NotApplicable,
}

impl Status {
    /// The word a probe prints for it.
    fn word(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::NotGranted => "not-granted",
            Self::NotApplicable => "not-applicable",
        }
    }

    #[cfg(any(target_os = "macos", all(test, unix)))]
    fn from_word(word: &str) -> Option<Self> {
        [Self::Granted, Self::NotGranted, Self::NotApplicable]
            .into_iter()
            .find(|status| status.word() == word)
    }
}

/// Why a reset or a request failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PermissionError(pub String);

/// A program's privacy permissions: `otd`'s or the app's.
pub trait Permissions: Send + Sync + fmt::Debug {
    /// Screen Recording as it stands now. Never prompts. Blocks while a child process answers,
    /// so call it off the async workers.
    fn screen_recording(&self) -> Status;

    /// Reset the app's Screen Recording entry, ask macOS for it (the prompt appears) and read the
    /// status again. The prompt is answered later, so the status it returns is usually still
    /// [`Status::NotGranted`]; reading again once the user has answered gives the new one.
    ///
    /// # Errors
    ///
    /// [`PermissionError`] when `tccutil` cannot run or refuses.
    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError>;

    /// Ask macOS for Screen Recording, clearing nothing, and return at once. No prompt appears when
    /// there is an entry already, such as one the user switched off.
    fn ask_screen_recording(&self);

    /// Accessibility for every app, as it stands now. Never prompts. Blocks as
    /// [`Self::screen_recording`] does.
    fn accessibility(&self) -> Status;

    /// Ask macOS for Accessibility and return at once.
    fn ask_accessibility(&self);
}

/// The platform's implementation: CoreGraphics on macOS, [`NoPermissions`] elsewhere. It asks in
/// this process; `otd` uses [`from_otd`].
#[must_use]
pub fn system() -> Arc<dyn Permissions> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacPermissions::default())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(NoPermissions)
    }
}

/// [`system`], reading the status in a new process of `otd` (its executable) each time.
#[must_use]
pub fn from_otd(otd: PathBuf) -> Arc<dyn Permissions> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacPermissions::from_otd(otd))
    }
    #[cfg(not(target_os = "macos"))]
    {
        drop(otd);
        system()
    }
}

/// [`system`] for the app, whose executable is `app`: the statuses are read in a new process of it
/// each time, and a reset clears the entry of the bundle it runs from.
#[must_use]
pub fn from_app(app: PathBuf) -> Arc<dyn Permissions> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacPermissions::from_app(app))
    }
    #[cfg(not(target_os = "macos"))]
    {
        drop(app);
        system()
    }
}

/// The child's half of [`from_otd`] and [`from_app`]: when `args` (without the program) is just
/// [`PROBE_ARG`] or [`ACCESSIBILITY_PROBE_ARG`], the word to print before exiting. Call it before
/// anything else the program does.
#[must_use]
pub fn answer_probe(args: impl IntoIterator<Item = OsString>) -> Option<&'static str> {
    let mut args = args.into_iter();
    let read: fn(&dyn Permissions) -> Status = match args.next()?.to_str()? {
        PROBE_ARG => |permissions| permissions.screen_recording(),
        ACCESSIBILITY_PROBE_ARG => |permissions| permissions.accessibility(),
        _ => return None,
    };
    args.next().is_none().then(|| read(&*system()).word())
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

    fn ask_screen_recording(&self) {}

    fn accessibility(&self) -> Status {
        Status::NotApplicable
    }

    fn ask_accessibility(&self) {}
}

/// A [`Permissions`] for tests: a status the test sets, and a count of the asks. Both permissions
/// have the one status; [`Self::calls`] tells what was asked of which.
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
    calls: Vec<&'static str>,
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
                calls: Vec::new(),
            })),
        }
    }

    /// Reports `status` from now on, as after a change in System Settings.
    pub fn set(&self, status: Status) {
        self.lock().status = status;
    }

    /// Each prompt and reset, oldest first: "ask screen recording", "reset screen recording",
    /// "ask accessibility".
    #[must_use]
    pub fn calls(&self) -> Vec<&'static str> {
        self.lock().calls.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn ask(&self, call: &'static str) -> Status {
        let mut state = self.lock();
        state.asks += 1;
        state.calls.push(call);
        state.status = state.after_ask;
        state.status
    }

    /// How many times it was asked.
    #[must_use]
    pub fn asks(&self) -> usize {
        self.lock().asks
    }
}

impl Permissions for FakePermissions {
    fn screen_recording(&self) -> Status {
        self.lock().status
    }

    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
        Ok(self.ask("reset screen recording"))
    }

    fn ask_screen_recording(&self) {
        self.ask("ask screen recording");
    }

    fn accessibility(&self) -> Status {
        self.lock().status
    }

    fn ask_accessibility(&self) {
        self.ask("ask accessibility");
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
    fn only_the_probe_argument_alone_is_answered() {
        let ask = |args: &[&str]| answer_probe(args.iter().map(OsString::from));
        assert_eq!(ask(&[]), None);
        assert_eq!(ask(&["--resolve-path"]), None);
        for probe in [PROBE_ARG, ACCESSIBILITY_PROBE_ARG] {
            assert_eq!(ask(&[probe, "--resolve-path"]), None);
            assert!(ask(&[probe]).is_some());
        }
    }

    #[test]
    fn other_platforms_have_nothing_to_grant() {
        assert_eq!(NoPermissions.screen_recording(), Status::NotApplicable);
        assert_eq!(NoPermissions.accessibility(), Status::NotApplicable);
    }
}
