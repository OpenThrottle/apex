//! The toast region (plan f0d67eeb): transient notices stacked bottom-trailing over every screen.
//!
//! app-core owns the queue, the timers and the copy; this draws `AppView::toasts` and sends back
//! `ToastAction`, `DismissToast` and `SetToastHovered`. A toast never takes focus: its buttons are
//! reachable by Tab, and Esc on one dismisses it. The region sits above the plan chat dock (the
//! page measures the dock into `--ot-toast-inset`) and clear of the header's connection pill.

use dioxus::prelude::*;
use ot_app_core::{Intent, ToastTone, ToastView};

use crate::common::{Icon, send};

const ICON_CLOSE: &str = "M6 6l12 12M18 6L6 18";
const ICON_INFO: &str = "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M12 11v5M12 8v.01";
const ICON_SUCCESS: &str = "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M8 12l3 3 5-6";
const ICON_WARNING: &str = "M12 4l9 16H3zM12 10v4M12 17v.01";
const ICON_ERROR: &str = "M3 12a9 9 0 1 0 18 0a9 9 0 1 0-18 0M9 9l6 6M15 9l-6 6";

/// Keeps `--ot-toast-inset` equal to the height the chat dock's composer takes at the foot of the
/// window, when it reaches under the toast column, so the region never covers the field. A phone-width sheet dock
/// covers the screen and is ignored.
///
/// Nothing is watched while no toast is up. With toasts, a ResizeObserver and an attributes-only
/// MutationObserver (the `sheet` class) sit on the dock element itself, never on the page body, so
/// streaming tokens and terminal output cost nothing. Rust calls `sync` again when the toasts
/// appear or vanish and when the screen's dock changes (`dock_key`), which re-finds the element.
const INSET_SCRIPT: &str = r"
(() => {
const sync = (window.otToastInset ??= (() => {
  let resize = null, mutate = null, dock = null, frame = 0, active = false;
  const detach = () => {
    if (resize) resize.disconnect();
    if (mutate) mutate.disconnect();
    resize = mutate = dock = null;
  };
  const apply = () => {
    frame = 0;
    if (active && (!dock || !dock.isConnected)) bind();
    // Clear the whole dock when collapsed (its strip carries the Open chat link), only the composer when expanded (it can fill the column), and only when it
    // reaches under the toasts' trailing column (beside an inspector it does not).
    const target = dock && (dock.classList.contains('expanded') ? dock.querySelector('.composer') : null) || dock;
    const rect = target && target.getBoundingClientRect();
    const region = document.querySelector('.toasts');
    const columnLeft = region ? region.getBoundingClientRect().left : window.innerWidth;
    const inset = active && rect && !dock.classList.contains('sheet') && rect.right > columnLeft
      ? Math.max(0, window.innerHeight - rect.top)
      : 0;
    document.documentElement.style.setProperty('--ot-toast-inset', inset + 'px');
  };
  const schedule = () => { if (!frame) frame = requestAnimationFrame(apply); };
  const bind = () => {
    detach();
    dock = document.querySelector('.dock');
    if (!dock) return;
    resize = new ResizeObserver(schedule);
    resize.observe(dock);
    mutate = new MutationObserver(schedule);
    mutate.observe(dock, { attributes: true, attributeFilter: ['class'] });
  };
  window.addEventListener('resize', () => { if (active) schedule(); });
  return (on) => {
    active = on;
    detach();
    if (on) schedule();
    else apply();
  };
})());
sync(__ACTIVE__);
})();
";

#[component]
pub fn Toasts(toasts: Vec<ToastView>, overflow: u32, dock_key: String) -> Element {
    let active = !toasts.is_empty();
    // Re-runs only when the toasts appear or vanish, or the dock the page shows changes.
    use_effect(use_reactive!(|(active, dock_key)| {
        let _ = &dock_key;
        document::eval(&INSET_SCRIPT.replace("__ACTIVE__", if active { "true" } else { "false" }));
    }));
    if toasts.is_empty() {
        return rsx! {};
    }
    // Newest first in the view; the column is reversed so the newest sits on the bottom edge.
    rsx! {
        div { class: "toasts", role: "region", aria_label: "Notifications", aria_live: "polite",
            for toast in toasts {
                Toast { key: "{toast.id}", toast }
            }
            if overflow > 0 {
                div { class: "toast-more", "+{overflow} more" }
            }
        }
    }
}

#[component]
fn Toast(toast: ToastView) -> Element {
    let id = toast.id;
    let (class, icon, role) = match toast.tone {
        ToastTone::Info => ("info", ICON_INFO, "status"),
        ToastTone::Success => ("success", ICON_SUCCESS, "status"),
        ToastTone::Warning => ("warning", ICON_WARNING, "status"),
        ToastTone::Error => ("error", ICON_ERROR, "alert"),
    };
    let dismissible = toast.dismissible;
    let bar = toast
        .remaining_ms
        .zip(toast.total_ms)
        .filter(|(_, total)| *total > 0);
    rsx! {
        div {
            class: "toast-card {class}",
            role,
            onmouseenter: move |_| send(Intent::SetToastHovered { toast_id: id, hovered: true }),
            onmouseleave: move |_| send(Intent::SetToastHovered { toast_id: id, hovered: false }),
            onkeydown: move |event| {
                if dismissible && event.key() == Key::Escape {
                    event.stop_propagation();
                    send(Intent::DismissToast { toast_id: id });
                }
            },
            span { class: "toast-icon", aria_hidden: "true", Icon { d: icon } }
            div { class: "toast-main",
                div { class: "toast-title", {crate::os_words::words(&toast.title)} }
                if let Some(body) = toast.body.as_ref() {
                    div { class: "toast-body", {crate::os_words::words(&body)} }
                }
                if !toast.actions.is_empty() {
                    div { class: "toast-actions",
                        for action in toast.actions.iter() {
                            {
                                let action_id = action.id;
                                rsx! {
                                    button {
                                        key: "{action_id}",
                                        class: "toast-btn",
                                        onclick: move |_| send(Intent::ToastAction { toast_id: id, action_id }),
                                        "{action.label}"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if dismissible {
                button {
                    class: "icon-btn toast-close",
                    aria_label: "Dismiss",
                    "data-tip": "Dismiss (Esc)",
                    onclick: move |_| send(Intent::DismissToast { toast_id: id }),
                    Icon { d: ICON_CLOSE }
                }
            }
            if let Some((remaining, total)) = bar {
                // Keyed on the timer generation: the bar restarts only when the timer does (a
                // repeat, a hover change), never on an unrelated push.
                div {
                    key: "{toast.timer_generation}",
                    class: if toast.hovered { "toast-bar paused" } else { "toast-bar" },
                    aria_hidden: "true",
                    style: "--toast-from: {remaining as f64 / total as f64}; --toast-ms: {remaining}ms;",
                }
            }
        }
    }
}
