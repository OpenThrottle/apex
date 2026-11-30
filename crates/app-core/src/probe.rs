//! The startup probe both UIs call, so their cold starts are measured the same way.

use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

/// Call once the first real content is on screen. When `OT_FIRST_FRAME_FILE` is set, writes the
/// time (Unix milliseconds) to it, once per process; a launcher compares it with when it launched.
pub fn mark_first_frame() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(path) = std::env::var_os("OT_FIRST_FRAME_FILE") {
            let millis = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let _ = std::fs::write(path, millis.to_string());
        }
    });
}
