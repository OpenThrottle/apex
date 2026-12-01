//! On-device dictation for the Dioxus app on macOS: app-core's [`DictationEngine`] over the Swift
//! static library `build.rs` links in (the SwiftUI app's SpeechAnalyzer engine behind a C face,
//! `swift/DictationBridge.swift`). Elsewhere, and below macOS 26, there is no engine and the
//! composer hides its mic.

use std::sync::Arc;

use ot_ui::DictationEngine;

/// The platform's dictation engine, if it has one.
#[cfg(ot_dictation)]
pub(crate) fn engine() -> Option<Arc<dyn DictationEngine>> {
    swift::engine()
}

/// The platform's dictation engine, if it has one.
#[cfg(not(ot_dictation))]
pub(crate) fn engine() -> Option<Arc<dyn DictationEngine>> {
    None
}

#[cfg(ot_dictation)]
#[allow(unsafe_code)] // The C boundary to the Swift library: four plain calls and one callback.
mod swift {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    use ot_ui::{DictationEngine, DictationSink};

    /// `kind` of a report: the transcript so far, the final transcript, or a failure message.
    const PARTIAL: u8 = 0;
    const FINISHED: u8 = 1;

    type Report = extern "C" fn(session: u64, kind: u8, text: *const c_char);

    unsafe extern "C" {
        safe fn ot_dictation_init(report: Report) -> bool;
        safe fn ot_dictation_start(session: u64);
        safe fn ot_dictation_stop(session: u64);
        safe fn ot_dictation_cancel(session: u64);
    }

    /// The sinks of the sessions the Swift side may still report on.
    fn sinks() -> std::sync::MutexGuard<'static, HashMap<u64, DictationSink>> {
        static SINKS: OnceLock<Mutex<HashMap<u64, DictationSink>>> = OnceLock::new();
        SINKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Called by Swift on its own threads; `text` is a NUL-terminated UTF-8 string it owns for the
    /// duration of the call.
    extern "C" fn report(session: u64, kind: u8, text: *const c_char) {
        if text.is_null() {
            return;
        }
        // SAFETY: Swift passes `withCString`'s pointer, valid and NUL-terminated for this call.
        let text = unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned();
        let mut sinks = sinks();
        match kind {
            PARTIAL => {
                if let Some(sink) = sinks.get(&session) {
                    sink.partial(text);
                }
            }
            FINISHED => {
                if let Some(sink) = sinks.remove(&session) {
                    sink.finished(text);
                }
            }
            _ => {
                if let Some(sink) = sinks.remove(&session) {
                    sink.failed(text);
                }
            }
        }
    }

    #[derive(Debug)]
    struct SwiftEngine;

    impl DictationEngine for SwiftEngine {
        fn start(&self, session: u64, sink: DictationSink) {
            sinks().insert(session, sink);
            ot_dictation_start(session);
        }

        fn stop(&self, session: u64) {
            ot_dictation_stop(session);
        }

        fn cancel(&self, session: u64) {
            sinks().remove(&session);
            ot_dictation_cancel(session);
        }
    }

    pub(super) fn engine() -> Option<Arc<dyn DictationEngine>> {
        ot_dictation_init(report).then(|| Arc::new(SwiftEngine) as Arc<dyn DictationEngine>)
    }
}
