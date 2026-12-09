//! Scanning the pairing QR code with the camera on iOS: ot-ui's [`QrScanner`] over the Swift static
//! library `build.rs` links in (the SwiftUI app's `ScannerSheet` behind a C face,
//! `swift/QRScanBridge.swift`). Elsewhere, and on a device with no camera (the simulator), there
//! is no scanner and the pairing screen offers only paste.

use ot_ui::QrScanner;

/// The platform's QR scanner, if it has one.
#[cfg(ot_qr_scan)]
pub(crate) fn scanner() -> Option<QrScanner> {
    swift::scanner()
}

/// The platform's QR scanner, if it has one.
#[cfg(not(ot_qr_scan))]
pub(crate) fn scanner() -> Option<QrScanner> {
    None
}

#[cfg(ot_qr_scan)]
#[allow(unsafe_code)] // The C boundary to the Swift library: two plain calls and a callback.
mod swift {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    use ot_ui::QrScanner;
    use tokio::sync::oneshot;

    type Report = extern "C" fn(request: u64, text: *const c_char);

    unsafe extern "C" {
        safe fn ot_qr_scan_available() -> bool;
        safe fn ot_qr_scan(request: u64, report: Report);
    }

    /// The scans the Swift side has yet to report on.
    fn pending() -> std::sync::MutexGuard<'static, HashMap<u64, oneshot::Sender<Option<String>>>> {
        static PENDING: OnceLock<Mutex<HashMap<u64, oneshot::Sender<Option<String>>>>> =
            OnceLock::new();
        PENDING
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Called by Swift on the main thread, once per scan; `text` is null on cancel, else a
    /// NUL-terminated UTF-8 string it owns for the duration of the call.
    extern "C" fn report(request: u64, text: *const c_char) {
        let code = (!text.is_null()).then(|| {
            // SAFETY: Swift passes `withCString`'s pointer, valid and NUL-terminated for this call.
            unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned()
        });
        if let Some(sender) = pending().remove(&request) {
            // The pairing screen may be gone; then nobody wants the code.
            let _ = sender.send(code);
        }
    }

    pub(super) fn scanner() -> Option<QrScanner> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        ot_qr_scan_available().then(|| {
            QrScanner(Arc::new(|| {
                let request = NEXT.fetch_add(1, Ordering::Relaxed);
                let (sender, receiver) = oneshot::channel();
                pending().insert(request, sender);
                ot_qr_scan(request, report);
                Box::pin(async move { receiver.await.ok().flatten() })
            }))
        })
    }
}
