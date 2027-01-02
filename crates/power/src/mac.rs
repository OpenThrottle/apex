//! IOKit's power management calls. The only `unsafe` in the workspace outside tests, kept to the
//! calls below. IOKit's C headers have no Rust crate in the dependency graph worth pulling in
//! for them, so the declarations are written out here.

#![allow(unsafe_code)]

use std::ffi::c_void;

use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::date::CFDate;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use objc2_foundation::NSProcessInfo;

use crate::caffeinate::{CAFFEINATE, Caffeinate};
use crate::{Awake, DisplayAwake, HostState, Power, PowerError, SCHEDULER_ID};

type IoReturn = i32;
type AssertionId = u32;
type CfArrayRef = *const c_void;
type CfDateRef = *const c_void;

const SUCCESS: IoReturn = 0;
/// `kIOReturnNotPrivileged` (0xe00002c1), as the signed integer IOKit returns.
const NOT_PRIVILEGED: IoReturn = 0xe000_02c1_u32 as i32;
/// `kIOPMAssertionLevelOn`.
const LEVEL_ON: u32 = 255;
/// `kIOPMAssertPreventUserIdleSystemSleep`.
const PREVENT_IDLE_SLEEP: &str = "PreventUserIdleSystemSleep";
/// `kIOPMAutoWake`: wake the Mac if asleep.
const AUTO_WAKE: &str = "wake";
/// Seconds from the Unix epoch to CoreFoundation's reference date (2001-01-01).
const CF_EPOCH_OFFSET_SECS: f64 = 978_307_200.0;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: CFStringRef,
        level: u32,
        name: CFStringRef,
        id: *mut AssertionId,
    ) -> IoReturn;
    fn IOPMAssertionRelease(id: AssertionId) -> IoReturn;
    fn IOPMSchedulePowerEvent(time: CfDateRef, by: CFStringRef, kind: CFStringRef) -> IoReturn;
    fn IOPMCancelScheduledPowerEvent(
        time: CfDateRef,
        by: CFStringRef,
        kind: CFStringRef,
    ) -> IoReturn;
    fn IOPMCopyScheduledPowerEvents() -> CfArrayRef;
    fn IOPSCopyPowerSourcesInfo() -> *const c_void;
    fn IOPSGetProvidingPowerSourceType(snapshot: *const c_void) -> CFStringRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

/// Whether the Mac runs on a battery or a UPS.
fn on_battery() -> Option<bool> {
    // SAFETY: a "Copy" function: the caller owns the returned object (or gets null).
    let raw = unsafe { IOPSCopyPowerSourcesInfo() };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a non-null, owned CF object, released when `snapshot` drops.
    let snapshot = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
    // SAFETY: `snapshot` is a live snapshot; the answer is not owned by the caller.
    let kind = unsafe { IOPSGetProvidingPowerSourceType(snapshot.as_CFTypeRef().cast()) };
    if kind.is_null() {
        return None;
    }
    // SAFETY: a non-null CFString, retained here while it is read.
    let kind = unsafe { CFString::wrap_under_get_rule(kind) }.to_string();
    Some(kind != "AC Power")
}

/// Whether the login session's screen is locked; `None` outside a session with a screen.
fn screen_locked() -> Option<bool> {
    // SAFETY: a "Copy" function: the caller owns the returned dictionary (or gets null).
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a non-null, owned `CFDictionaryRef`.
    let session: CFDictionary<CFType, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(raw) };
    // The key is there only while the screen is locked.
    let key = CFString::from_static_string("CGSSessionScreenIsLocked");
    Some(session.find(key.as_CFType()).is_some())
}

/// IOKit on macOS, `caffeinate` for the display, and what else reads the host's state.
#[derive(Clone, Copy, Debug, Default)]
pub struct MacPower;

/// A live `PreventUserIdleSystemSleep` assertion; released on drop.
struct Assertion(AssertionId);

impl Drop for Assertion {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from a successful `IOPMAssertionCreateWithName`, released once.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

fn failed(call: &str, code: IoReturn) -> PowerError {
    if code == NOT_PRIVILEGED {
        PowerError::NeedsAdmin
    } else {
        PowerError::Failed(format!("{call} failed with IOReturn {code:#x}"))
    }
}

/// A Unix-millisecond instant as a `CFDate`.
fn date(unix_ms: i64) -> CFDate {
    #[allow(clippy::cast_precision_loss)]
    let secs = unix_ms as f64 / 1000.0;
    CFDate::new(secs - CF_EPOCH_OFFSET_SECS)
}

/// A `CFDate`'s instant as Unix milliseconds.
fn unix_ms(date: &CFDate) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let ms = ((date.abs_time() + CF_EPOCH_OFFSET_SECS) * 1000.0).round() as i64;
    ms
}

/// The wakes this crate scheduled, as `CFDate`s ready to cancel.
fn own_wakes() -> Vec<CFDate> {
    // SAFETY: a "Copy" function: the caller owns the returned array (or gets null).
    let raw = unsafe { IOPMCopyScheduledPowerEvents() };
    if raw.is_null() {
        return Vec::new();
    }
    // SAFETY: `raw` is a non-null, owned `CFArrayRef`.
    let events: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(raw.cast()) };
    let by_key = CFString::from_static_string("scheduledby");
    let time_key = CFString::from_static_string("time");
    let mut own = Vec::new();
    for event in events.iter() {
        // SAFETY: every element is a dictionary (IOKit documents the array as such).
        let dict: CFDictionary<CFType, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(event.as_CFTypeRef() as CFDictionaryRef) };
        let ours = dict
            .find(by_key.as_CFType())
            .and_then(|by| by.downcast::<CFString>())
            .is_some_and(|by| by == SCHEDULER_ID);
        if !ours {
            continue;
        }
        if let Some(at) = dict
            .find(time_key.as_CFType())
            .and_then(|at| at.downcast::<CFDate>())
        {
            own.push(at);
        }
    }
    own
}

impl Power for MacPower {
    fn supported(&self) -> bool {
        true
    }

    fn host_state(&self) -> HostState {
        HostState {
            on_battery: on_battery(),
            low_power: Some(NSProcessInfo::processInfo().isLowPowerModeEnabled()),
            locked: screen_locked(),
        }
    }

    fn set_wake(&self, at: Option<i64>) -> Result<(), PowerError> {
        let by = CFString::from_static_string(SCHEDULER_ID);
        let kind = CFString::from_static_string(AUTO_WAKE);
        let existing = own_wakes();
        // Already the one pending wake (to the second, which is what IOKit keeps): nothing to do.
        if let Some(at) = at
            && let [only] = existing.as_slice()
            && unix_ms(only) / 1000 == at / 1000
        {
            return Ok(());
        }
        for old in &existing {
            // SAFETY: valid CFDate and CFStrings that outlive the call.
            let code = unsafe {
                IOPMCancelScheduledPowerEvent(
                    old.as_concrete_TypeRef().cast(),
                    by.as_concrete_TypeRef(),
                    kind.as_concrete_TypeRef(),
                )
            };
            if code != SUCCESS {
                return Err(failed("IOPMCancelScheduledPowerEvent", code));
            }
        }
        let Some(at) = at else {
            return Ok(());
        };
        let when = date(at);
        // SAFETY: valid CFDate and CFStrings that outlive the call.
        let code = unsafe {
            IOPMSchedulePowerEvent(
                when.as_concrete_TypeRef().cast(),
                by.as_concrete_TypeRef(),
                kind.as_concrete_TypeRef(),
            )
        };
        if code == SUCCESS {
            Ok(())
        } else {
            Err(failed("IOPMSchedulePowerEvent", code))
        }
    }

    fn pending_wake(&self) -> Option<i64> {
        own_wakes().iter().map(unix_ms).min()
    }

    fn keep_awake(&self, reason: &str) -> Result<Awake, PowerError> {
        let kind = CFString::from_static_string(PREVENT_IDLE_SLEEP);
        let name = CFString::new(reason);
        let mut id: AssertionId = 0;
        // SAFETY: valid CFStrings that outlive the call; `id` is a valid out pointer.
        let code = unsafe {
            IOPMAssertionCreateWithName(
                kind.as_concrete_TypeRef(),
                LEVEL_ON,
                name.as_concrete_TypeRef(),
                &mut id,
            )
        };
        if code == SUCCESS {
            Ok(Awake::new(Assertion(id)))
        } else {
            Err(failed("IOPMAssertionCreateWithName", code))
        }
    }

    fn keep_display_awake(&self) -> Result<DisplayAwake, PowerError> {
        Caffeinate::start(CAFFEINATE).map(DisplayAwake::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_assertion_is_taken_and_released_without_root() {
        let hold = MacPower
            .keep_awake("ot-power test")
            .expect("assertions need no privileges");
        drop(hold);
    }

    #[test]
    fn the_host_state_is_read_without_root() {
        let state = MacPower.host_state();
        assert!(state.low_power.is_some(), "{state:?}");
        assert!(state.on_battery.is_some(), "{state:?}");
    }

    #[test]
    fn dates_round_trip() {
        let now = 1_800_000_123_000;
        assert_eq!(unix_ms(&date(now)), now);
    }

    #[test]
    fn scheduling_a_wake_needs_root_and_is_cancelled_when_it_works() {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
            + 3_600_000;
        match MacPower.set_wake(Some(at)) {
            Err(err) => assert_eq!(err, PowerError::NeedsAdmin),
            Ok(()) => {
                assert_eq!(MacPower.pending_wake().map(|t| t / 1000), Some(at / 1000));
                MacPower
                    .set_wake(None)
                    .expect("cancel what the test scheduled");
                assert_eq!(MacPower.pending_wake(), None);
            }
        }
    }

    #[test]
    fn listing_our_wakes_needs_no_root() {
        // Nothing else schedules under our id, so a clean machine has none; the call must not fail.
        let _ = MacPower.pending_wake();
    }
}
