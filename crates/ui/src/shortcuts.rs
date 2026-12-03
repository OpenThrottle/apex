//! App-wide window shortcuts that the desktop menu also carries: Cmd+B (Ctrl+B off macOS) shows
//! or hides the sidebar, Cmd+I (Ctrl+I) the session details beside a thread, and Cmd+F (Ctrl+F)
//! focuses the chat list's filter field when it is showing (done in the page, no intent). [`ShortcutKeys`]
//! catches the key in the page, in the capture phase so a focused text field cannot swallow it;
//! the menu item calls the same function. Both can fire for one press (a menu accelerator may or
//! may not consume the key before the page sees it), so each shortcut ignores a second call in
//! quick succession, as the commander's toggle does.
//!
//! The text fields here are plain (`input`, `textarea`): Cmd+B and Cmd+I are not bold or italic
//! in any of them.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use ot_app_core::Intent;

use crate::commander::send_outside;

/// Cmd+B and Cmd+I on macOS, Ctrl elsewhere, with no other modifier.
const KEY_LISTENER: &str = r"
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
window.addEventListener('keydown', (event) => {
  const modifier = mac ? (event.metaKey && !event.ctrlKey) : (event.ctrlKey && !event.metaKey);
  // A held key repeats: one press is one toggle.
  if (!modifier || event.altKey || event.shiftKey || event.repeat) return;
  if (event.key.toLowerCase() === 'f') {
    // Focus the chat sidebar's filter when it is on screen; otherwise leave the key alone.
    const field = document.getElementById('chat-filter');
    if (field) {
      event.preventDefault();
      event.stopPropagation();
      field.focus();
      field.select();
    }
    return;
  }
  const key = { b: 'sidebar', i: 'details' }[event.key.toLowerCase()];
  if (key) {
    event.preventDefault();
    event.stopPropagation();
    dioxus.send(key);
  }
}, true);
await new Promise(() => {});
";

/// Two presses of one shortcut closer than this are one press seen twice.
const DEBOUNCE: Duration = Duration::from_millis(250);

static LAST: Mutex<Option<HashMap<&'static str, Instant>>> = Mutex::new(None);

/// Sends `intent` unless the same shortcut fired within [`DEBOUNCE`].
fn send_once(shortcut: &'static str, intent: Intent) {
    let now = Instant::now();
    if let Ok(mut last) = LAST.lock() {
        let last = last.get_or_insert_with(HashMap::new);
        if last
            .get(shortcut)
            .is_some_and(|at| now.duration_since(*at) < DEBOUNCE)
        {
            return;
        }
        last.insert(shortcut, now);
    }
    send_outside(intent);
}

/// Shows the sidebar, or hides it. Safe to call from the menu handler and the page's key handler
/// for the same press.
pub fn toggle_sidebar() {
    send_once("sidebar", Intent::ToggleSidebar);
}

/// Shows the session details beside the thread on screen, or hides them; app-core ignores it
/// anywhere else. Safe to call twice for one press, like [`toggle_sidebar`].
pub fn toggle_session_details() {
    send_once("details", Intent::ToggleChatDrawer);
}

/// Catches the shortcuts above anywhere in the page. Draws nothing.
#[component]
pub(crate) fn ShortcutKeys() -> Element {
    use_future(|| async move {
        let mut listener = document::eval(KEY_LISTENER);
        while let Ok(key) = listener.recv::<String>().await {
            match key.as_str() {
                "sidebar" => toggle_sidebar(),
                "details" => toggle_session_details(),
                _ => {}
            }
        }
    });
    rsx! {}
}
