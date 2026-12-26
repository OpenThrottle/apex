//! CoreGraphics' Screen Recording calls and `tccutil`. The only `unsafe` here is the two
//! argument-less CoreGraphics calls.

#![allow(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

use crate::probe::Probe;
use crate::{BUNDLE_ID, PermissionError, Permissions, SCREEN_CAPTURE_SERVICE, Status};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

/// CoreGraphics and `tccutil` on macOS.
#[derive(Clone, Debug, Default)]
pub struct MacPermissions {
    /// Reads the status in a new process; `None` asks in this one.
    probe: Option<Probe>,
}

impl MacPermissions {
    /// Reads the status by running `otd`'s executable, afresh each time.
    #[must_use]
    pub fn from_otd(otd: PathBuf) -> Self {
        Self {
            probe: Some(Probe::new(otd)),
        }
    }
}

fn preflight() -> Status {
    // SAFETY: takes no arguments and only reads the process's TCC grant.
    if unsafe { CGPreflightScreenCaptureAccess() } {
        Status::Granted
    } else {
        Status::NotGranted
    }
}

impl Permissions for MacPermissions {
    fn screen_recording(&self) -> Status {
        match &self.probe {
            Some(probe) => probe.read_or(preflight),
            None => preflight(),
        }
    }

    fn reset_and_ask_screen_recording(&self) -> Result<Status, PermissionError> {
        let output = Command::new("/usr/bin/tccutil")
            .args(["reset", SCREEN_CAPTURE_SERVICE, BUNDLE_ID])
            .output()
            .map_err(|e| PermissionError(format!("could not run tccutil: {e}")))?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(PermissionError(format!(
                "tccutil reset {SCREEN_CAPTURE_SERVICE} {BUNDLE_ID} failed: {}",
                why.trim()
            )));
        }
        // SAFETY: takes no arguments; shows the system prompt and returns at once.
        let _ = unsafe { CGRequestScreenCaptureAccess() };
        Ok(self.screen_recording())
    }
}
