//! CoreGraphics' Screen Recording calls, the Accessibility check (`AXUIElement.h`) and `tccutil`.
//! The only `unsafe` in the crate is here.

#![allow(unsafe_code)]

use std::ffi::{CStr, c_void};
use std::path::PathBuf;
use std::process::Command;
use std::ptr::NonNull;

use objc2_core_foundation::{CFBoolean, CFBundle, CFDictionary, CFRetained, CFString, CFType};

use crate::probe::Probe;
use crate::{
    ACCESSIBILITY_PROBE_ARG, BUNDLE_ID, PROBE_ARG, PermissionError, Permissions,
    SCREEN_CAPTURE_SERVICE, Status,
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: &'static CFString;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> u8;
}

/// CoreGraphics, the accessibility API and `tccutil` on macOS.
#[derive(Clone, Debug)]
pub struct MacPermissions {
    /// The executable that reads a status in a new process; `None` asks in this one.
    probe: Option<PathBuf>,
    /// Whose entry a reset clears; `None` when this program is in no bundle.
    bundle_id: Option<String>,
}

impl Default for MacPermissions {
    fn default() -> Self {
        Self {
            probe: None,
            bundle_id: Some(BUNDLE_ID.to_owned()),
        }
    }
}

impl MacPermissions {
    /// Reads the status by running `otd`'s executable, afresh each time.
    #[must_use]
    pub fn from_otd(otd: PathBuf) -> Self {
        Self {
            probe: Some(otd),
            ..Self::default()
        }
    }

    /// Reads each status by running the app's executable, and resets the entry of its own bundle.
    #[must_use]
    pub fn from_app(app: PathBuf) -> Self {
        Self {
            probe: Some(app),
            bundle_id: CFBundle::main_bundle()
                .and_then(|bundle| bundle.identifier())
                .map(|id| id.to_string()),
        }
    }

    fn read(&self, arg: &str, in_process: fn() -> Status) -> Status {
        match &self.probe {
            Some(program) => Probe::new(program.clone(), arg).read_or(in_process),
            None => in_process(),
        }
    }
}

fn granted(granted: bool) -> Status {
    if granted {
        Status::Granted
    } else {
        Status::NotGranted
    }
}

fn preflight() -> Status {
    // SAFETY: takes no arguments and only reads the process's TCC grant.
    granted(unsafe { CGPreflightScreenCaptureAccess() })
}

/// Whether this process may read the windows of every app; with `prompt` macOS asks the user when
/// it may not.
fn trusted(prompt: bool) -> bool {
    // SAFETY: a constant string of the framework.
    let prompt_key = unsafe { kAXTrustedCheckOptionPrompt };
    let prompt: &CFType = CFBoolean::new(prompt);
    // From macOS 27.3. Without these a grant for a single app counts as one for all.
    let every_app = constant(c"kAXTrustedCheckOptionTargetBundleIdentifier")
        .zip(constant(c"kAXTrustedCheckTargetAllApplications"));
    let options: CFRetained<CFDictionary<CFString, CFType>> = match every_app {
        Some((target, all)) => CFDictionary::from_slices(&[prompt_key, target], &[prompt, all]),
        None => CFDictionary::from_slices(&[prompt_key], &[prompt]),
    };
    // SAFETY: a dictionary of the documented keys and values, alive for the call.
    unsafe { AXIsProcessTrustedWithOptions(CFRetained::as_ptr(&options).as_ptr().cast()) != 0 }
}

/// A string constant this macOS may not have.
fn constant(name: &CStr) -> Option<&'static CFString> {
    // SAFETY: a valid name, looked up in what is loaded already.
    let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    let symbol = NonNull::new(symbol)?.cast::<Option<&'static CFString>>();
    // SAFETY: the symbols asked for are constant strings, which are never freed.
    unsafe { *symbol.as_ref() }
}

impl Permissions for MacPermissions {
    fn screen_recording(&self) -> Status {
        self.read(PROBE_ARG, preflight)
    }

    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
        // Never without an id: `tccutil` would then clear the permission of every app.
        let Some(bundle_id) = &self.bundle_id else {
            return Err(PermissionError(
                "this build runs outside an app bundle, so it has no entry of its own to reset"
                    .to_owned(),
            ));
        };
        let output = Command::new("/usr/bin/tccutil")
            .args(["reset", SCREEN_CAPTURE_SERVICE, bundle_id])
            .output()
            .map_err(|e| PermissionError(format!("could not run tccutil: {e}")))?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(PermissionError(format!(
                "tccutil reset {SCREEN_CAPTURE_SERVICE} {bundle_id} failed: {}",
                why.trim()
            )));
        }
        self.ask_screen_recording();
        Ok(self.screen_recording())
    }

    fn ask_screen_recording(&self) {
        // SAFETY: takes no arguments; shows the system prompt and returns at once.
        let _ = unsafe { CGRequestScreenCaptureAccess() };
    }

    fn accessibility(&self) -> Status {
        self.read(ACCESSIBILITY_PROBE_ARG, || granted(trusted(false)))
    }

    fn ask_accessibility(&self) {
        let _ = trusted(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_outside_a_bundle_resets_nothing() {
        let bare = MacPermissions {
            probe: None,
            bundle_id: None,
        };
        // Refused before `tccutil`, which would clear every app's entry.
        assert!(bare.reset_and_ask_screen_recording().is_err());
    }
}
