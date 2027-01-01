//! Keeping the PC awake with a power request, which Windows lists with its reason under
//! `powercfg /requests`. It needs no administrator, and ends with the process that made it.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Power::{
    POWER_REQUEST_TYPE, PowerCreateRequest, PowerRequestDisplayRequired,
    PowerRequestExecutionRequired, PowerRequestSystemRequired, PowerSetRequest,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

use super::wide;

/// `POWER_REQUEST_CONTEXT_VERSION`.
const VERSION: u32 = 0;

/// The PC does not sleep on its own while this lives. Dropping it lets go.
#[derive(Debug)]
pub struct Request {
    _handle: OwnedHandle,
}

impl Request {
    /// Ask for it, for `reason`. With `display` the screen stays on too, so the PC does not lock for
    /// want of use.
    ///
    /// # Errors
    ///
    /// Returns the system's error.
    pub fn new(reason: &str, display: bool) -> io::Result<Self> {
        let mut reason = wide(reason);
        let context = REASON_CONTEXT {
            Version: VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: the context and the text it points to live for the call, which copies them. A handle
        // that is neither null nor invalid is open and ours to close.
        let handle = unsafe {
            let handle = PowerCreateRequest(&raw const context);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(handle)
        };
        let set = |kind: POWER_REQUEST_TYPE| {
            // SAFETY: the handle is an open power request.
            if unsafe { PowerSetRequest(handle.as_raw_handle(), kind) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        };
        set(PowerRequestSystemRequired)?;
        // On a PC with Modern Standby this keeps the process itself running. Others may not know it.
        let _ = set(PowerRequestExecutionRequired);
        if display {
            set(PowerRequestDisplayRequired)?;
        }
        Ok(Self { _handle: handle })
    }
}
