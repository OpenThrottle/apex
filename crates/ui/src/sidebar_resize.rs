//! Resizing the nav sidebar, and the edge handle that brings it back (a wide window only; the
//! narrow layout keeps its bottom tab bar and draws none of this).
//!
//! The drag runs in the page with pointer capture: each move writes the width straight to the
//! sidebar's style, and only the final width goes to app-core (`Intent::SetSidebarWidth`), so a
//! drag does not redraw the app on every move. Dragging well below the least width hides the
//! sidebar as ⌘B does and leaves the saved width alone. All decisions about limits live in
//! `ot_app_core` (`SIDEBAR_MIN`, `SIDEBAR_MAX`, `SIDEBAR_HIDE_BELOW`); the script only gets them.

use dioxus::prelude::*;
use ot_app_core::{Intent, SIDEBAR_HIDE_BELOW, SIDEBAR_MAX, SIDEBAR_MIN};

use crate::common::send;

/// The page half. `__MIN__`, `__MAX__` and `__HIDE__` are unscaled points; the text scale is read
/// from the page so the stored width stays unscaled.
const SCRIPT: &str = r#"
window.__otSidebar?.abort();
const ctl = new AbortController();
window.__otSidebar = ctl;
const opts = { signal: ctl.signal };
const MIN = __MIN__, MAX = __MAX__, HIDE = __HIDE__;
const scale = () => {
  const app = document.querySelector('.app') || document.documentElement;
  return parseFloat(getComputedStyle(app).getPropertyValue('--ot-text-scale')) || 1;
};
let drag = null;
let restore = null;
document.addEventListener('pointerdown', (e) => {
  const grip = e.target.closest?.('.sidebar-grip');
  if (grip && e.button === 0) {
    const nav = grip.closest('.tabs');
    grip.setPointerCapture(e.pointerId);
    drag = { grip, nav, id: e.pointerId, x: e.clientX, w: nav.getBoundingClientRect().width, raw: null };
    nav.classList.add('resizing');
    document.body.classList.add('sidebar-dragging');
    e.preventDefault();
    return;
  }
  const back = e.target.closest?.('.sidebar-restore');
  if (back && e.button === 0) {
    restore = { x: e.clientX, sent: false };
    back.setPointerCapture(e.pointerId);
  }
}, opts);
document.addEventListener('pointermove', (e) => {
  if (drag && e.pointerId === drag.id) {
    const s = scale();
    const raw = drag.w + (e.clientX - drag.x);
    drag.raw = raw;
    const w = Math.min(Math.max(raw, MIN * s), MAX * s);
    drag.nav.style.width = w + 'px';
    drag.nav.style.maxWidth = 'none';
    drag.nav.classList.toggle('will-hide', raw < HIDE * s);
    drag.grip.setAttribute('aria-valuenow', String(Math.round(w / s)));
  } else if (restore && !restore.sent && Math.abs(e.clientX - restore.x) > 4) {
    restore.sent = true;
    dioxus.send({ show: true });
  }
}, opts);
const finish = (e, cancelled) => {
  if (restore) { restore = null; }
  if (!drag || e.pointerId !== drag.id) return;
  const { nav, grip, raw } = drag;
  drag = null;
  nav.classList.remove('resizing', 'will-hide');
  document.body.classList.remove('sidebar-dragging');
  const s = scale();
  const clear = () => { nav.style.width = ''; nav.style.maxWidth = ''; };
  if (cancelled || raw === null) { clear(); return; }
  if (raw < HIDE * s) {
    dioxus.send({ hide: true });
  } else {
    dioxus.send({ width: Math.round(Math.min(Math.max(raw / s, MIN), MAX)) });
  }
  // The view carries the width back; drop the drag's own style once it has.
  setTimeout(clear, 250);
};
document.addEventListener('pointerup', (e) => finish(e, false), opts);
document.addEventListener('pointercancel', (e) => finish(e, true), opts);
document.addEventListener('dblclick', (e) => {
  if (e.target.closest?.('.sidebar-grip')) dioxus.send({ reset: true });
}, opts);
document.addEventListener('keydown', (e) => {
  const grip = e.target.closest?.('.sidebar-grip');
  if (!grip) return;
  const nav = grip.closest('.tabs');
  const now = Math.round(nav.getBoundingClientRect().width / scale());
  const step = e.shiftKey ? 48 : 16;
  let next = null;
  if (e.key === 'ArrowLeft') next = Math.max(now - step, MIN);
  else if (e.key === 'ArrowRight') next = Math.min(now + step, MAX);
  else if (e.key === 'Home') next = MIN;
  else if (e.key === 'End') next = MAX;
  else if (e.key === 'Enter') { e.preventDefault(); dioxus.send({ reset: true }); return; }
  if (next === null) return;
  e.preventDefault();
  dioxus.send({ width: next });
}, opts);
"#;

/// Listens for the page script's messages and turns them into intents. Mounted once, by the shell.
#[component]
pub(crate) fn SidebarResizeHost() -> Element {
    use_future(|| async {
        let script = SCRIPT
            .replace("__MIN__", &SIDEBAR_MIN.to_string())
            .replace("__MAX__", &SIDEBAR_MAX.to_string())
            .replace("__HIDE__", &SIDEBAR_HIDE_BELOW.to_string());
        let mut listener = document::eval(&script);
        while let Ok(message) = listener.recv::<serde_json::Value>().await {
            if let Some(width) = message.get("width").and_then(serde_json::Value::as_u64) {
                send(Intent::SetSidebarWidth {
                    width: u32::try_from(width).ok(),
                });
            } else if message.get("reset").is_some() {
                send(Intent::SetSidebarWidth { width: None });
            } else if message.get("hide").is_some() {
                send(Intent::SetSidebarHidden { hidden: true });
            } else if message.get("show").is_some() {
                send(Intent::SetSidebarHidden { hidden: false });
            }
        }
    });
    rsx! {}
}

/// The drag handle on a sidebar's right edge: a separator the arrow keys resize too.
#[component]
pub(crate) fn SidebarGrip(width: Option<u32>) -> Element {
    let now = width.unwrap_or(SIDEBAR_MIN);
    rsx! {
        div {
            class: "sidebar-grip",
            role: "separator",
            aria_orientation: "vertical",
            aria_label: "Resize sidebar",
            aria_valuenow: "{now}",
            aria_valuemin: "{SIDEBAR_MIN}",
            aria_valuemax: "{SIDEBAR_MAX}",
            tabindex: "0",
            "data-tip": "Drag to resize, double-click to reset",
        }
    }
}

/// While the sidebar is hidden: a thin handle on the window's left edge that shows on hover and
/// on keyboard focus. A click or a drag brings the sidebar back at its last width.
#[component]
pub(crate) fn SidebarRestore() -> Element {
    rsx! {
        button {
            class: "sidebar-restore",
            aria_label: "Show sidebar",
            onclick: move |_| send(Intent::SetSidebarHidden { hidden: false }),
        }
    }
}
