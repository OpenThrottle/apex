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
#[allow(unsafe_code)] // The C boundary to the Swift library: plain calls and two callbacks.
mod swift {
    use std::collections::HashMap;
    use std::ffi::{CStr, c_char};
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    use ot_ui::{DictationEngine, DictationSink, ModelAvailability, ModelSink};

    /// `kind` of a report: the transcript so far, the final transcript, or a failure message.
    const PARTIAL: u8 = 0;
    const FINISHED: u8 = 1;

    type Report = extern "C" fn(session: u64, kind: u8, text: *const c_char);

    /// `kind` of a speech-model report: where it stands (`value` is the availability, `text` the
    /// language or null), a download's progress (`value` from 0 to 1, NaN when unknown), or a
    /// failure message.
    const MODEL_STATUS: u8 = 0;
    const MODEL_PROGRESS: u8 = 1;

    /// `value` of a status report.
    const NOT_INSTALLED: f64 = 0.0;
    const INSTALLED: f64 = 1.0;

    type ModelReport = extern "C" fn(request: u64, kind: u8, value: f64, text: *const c_char);

    unsafe extern "C" {
        safe fn ot_dictation_init(report: Report, model_report: ModelReport) -> bool;
        safe fn ot_dictation_start(session: u64);
        safe fn ot_dictation_stop(session: u64);
        safe fn ot_dictation_cancel(session: u64);
        safe fn ot_dictation_check_model(request: u64);
        safe fn ot_dictation_install_model(request: u64);
    }

    /// The sinks of the sessions the Swift side may still report on.
    fn sinks() -> std::sync::MutexGuard<'static, HashMap<u64, DictationSink>> {
        static SINKS: OnceLock<Mutex<HashMap<u64, DictationSink>>> = OnceLock::new();
        SINKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The sinks of the model requests the Swift side may still report on.
    fn model_sinks() -> std::sync::MutexGuard<'static, HashMap<u64, ModelSink>> {
        static SINKS: OnceLock<Mutex<HashMap<u64, ModelSink>>> = OnceLock::new();
        SINKS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `text` as an owned string, or `None` for a null pointer.
    fn owned(text: *const c_char) -> Option<String> {
        if text.is_null() {
            return None;
        }
        // SAFETY: Swift passes `withCString`'s pointer, valid and NUL-terminated for this call.
        Some(
            unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// Called by Swift on its own threads, like [`report`]. A status or a failure ends the request.
    extern "C" fn model_report(request: u64, kind: u8, value: f64, text: *const c_char) {
        let text = owned(text);
        let mut sinks = model_sinks();
        match kind {
            MODEL_STATUS => {
                if let Some(sink) = sinks.remove(&request) {
                    #[allow(clippy::float_cmp)] // Swift sends these exact constants.
                    let availability = if value == NOT_INSTALLED {
                        ModelAvailability::NotInstalled
                    } else if value == INSTALLED {
                        ModelAvailability::Installed
                    } else {
                        ModelAvailability::Unsupported
                    };
                    sink.status(availability, text);
                }
            }
            MODEL_PROGRESS => {
                if let Some(sink) = sinks.get(&request) {
                    sink.progress(value.is_finite().then_some(value));
                }
            }
            _ => {
                if let Some(sink) = sinks.remove(&request) {
                    sink.failed(text.unwrap_or_default());
                }
            }
        }
    }

    /// Called by Swift on its own threads; `text` is a NUL-terminated UTF-8 string it owns for the
    /// duration of the call.
    extern "C" fn report(session: u64, kind: u8, text: *const c_char) {
        let Some(text) = owned(text) else { return };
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

        fn check_model(&self, sink: ModelSink) {
            let request = sink.request();
            model_sinks().insert(request, sink);
            ot_dictation_check_model(request);
        }

        fn install_model(&self, sink: ModelSink) {
            let request = sink.request();
            model_sinks().insert(request, sink);
            ot_dictation_install_model(request);
        }
    }

    pub(super) fn engine() -> Option<Arc<dyn DictationEngine>> {
        ot_dictation_init(report, model_report)
            .then(|| Arc::new(SwiftEngine) as Arc<dyn DictationEngine>)
    }
}
