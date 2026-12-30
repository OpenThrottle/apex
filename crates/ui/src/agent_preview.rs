//! The agent's browser tabs (plan 01a27bad), as app-core's `AgentTabsView` says: a small live
//! preview floating over the chat ([`FloatingPreview`]), or docked at the top of the thread's
//! Browser pane or on a run page ([`DockedPreview`]). [`AgentTabsWatch`] tells app-core when the
//! screen that draws them is up.
//!
//! **Placement.** The floating preview is placed inside the conversation's area, the part above
//! the composer (`.thread-area`), so it never covers the composer and moves up as the composer
//! grows. Its header is a drag handle: the page script ([`DRAG`]) moves it with the pointer and,
//! where it is let go, says the point, which app-core turns into the nearest corner. That box
//! ([`FloatingBox`]) also holds a device over the chat ([`crate::devices_pane`]).
//!
//! **Take control.** Both previews offer Take control on the watched tab, and Hand back once the
//! user has it. While held, the page area takes the mouse, the wheel and the keys through the
//! Browser pane's own page script ([`crate::browser_pane::PAGE_INPUT`]), and app-core turns them
//! from the area's points into the page's.

use dioxus::prelude::*;
use ot_app_core::Intent;
use ot_app_core::agent_preview::{AgentPreviewView, AgentTabsInput, AgentTabsSlot, PreviewCorner};
use ot_app_core::driver::Controller;

use crate::common::Icon;

const ICON_CLOSE: &str = "M7 7l10 10M17 7L7 17";
const ICON_COLLAPSE: &str = "M6 15l6-6 6 6";
const ICON_EXPAND: &str = "M6 9l6 6 6-6";
pub(crate) const ICON_PANE: &str = "M4 5h16v14H4zM13 5v14";
const ICON_FLOAT: &str = "M4 5h16v14H4zM12 12h6v5h-6z";
pub(crate) const ICON_TAKE: &str = "M9 11V5a1.5 1.5 0 0 1 3 0v5M12 10V4a1.5 1.5 0 0 1 3 0v6M15 10V6a1.5 1.5 0 0 1 3 0v7a6 6 0 0 1-6 6h-1a6 6 0 0 1-5-2.7L4 13.5a1.5 1.5 0 0 1 2.4-1.8L9 14";
pub(crate) const ICON_HAND_BACK: &str = "M9 14l-4-4 4-4M5 10h9a5 5 0 0 1 0 10h-2";

/// Drags the preview `__ID__` by its header within `.thread-area`, and says where it was let go:
/// `{ x, y, width, height }`, its centre in the area's points and the area's size.
const DRAG: &str = r"
let box;
while (!(box = document.getElementById('__ID__'))) {
  await new Promise((done) => requestAnimationFrame(done));
}
let start = null;
box.addEventListener('mousedown', (e) => {
  const head = e.target.closest && e.target.closest('.ap-head');
  if (!head || e.button !== 0 || e.target.closest('button, select')) return;
  e.preventDefault();
  start = { x: e.clientX, y: e.clientY };
  box.classList.add('dragging');
});
addEventListener('mousemove', (e) => {
  if (!start || !box.isConnected) return;
  box.style.transform = `translate(${e.clientX - start.x}px, ${e.clientY - start.y}px)`;
});
addEventListener('mouseup', () => {
  if (!start || !box.isConnected) { start = null; return; }
  start = null;
  const area = box.closest('.thread-area') || box.parentElement;
  const a = area.getBoundingClientRect();
  const r = box.getBoundingClientRect();
  box.classList.remove('dragging');
  box.style.transform = '';
  dioxus.send({ x: r.left + r.width / 2 - a.left, y: r.top + r.height / 2 - a.top, width: a.width, height: a.height });
});
";

fn send(slot: AgentTabsSlot, owner_id: &str, input: AgentTabsInput) {
    let controller: Controller = consume_context();
    controller.intent(Intent::AgentTabs {
        slot,
        owner_id: owner_id.to_owned(),
        input,
    });
}

/// Draws nothing: says when the screen that shows `owner_id`'s agent tabs is up and gone, and,
/// for a thread, whether its Browser pane shows.
#[component]
pub fn AgentTabsWatch(slot: AgentTabsSlot, owner_id: String, pane_shown: bool) -> Element {
    {
        let owner_id = owner_id.clone();
        use_future(move || {
            let owner_id = owner_id.clone();
            async move {
                let mut ask =
                    document::eval("dioxus.send(Math.min(window.devicePixelRatio || 1, 2))");
                let scale = ask.recv::<f64>().await.unwrap_or(1.0);
                send(slot, &owner_id, AgentTabsInput::Show { scale });
            }
        });
    }
    {
        let owner_id = owner_id.clone();
        use_effect(use_reactive!(|pane_shown| {
            send(
                slot,
                &owner_id,
                AgentTabsInput::PaneShown { shown: pane_shown },
            );
        }));
    }
    use_drop(move || send(slot, &owner_id, AgentTabsInput::Hide));
    rsx! {}
}

/// The picker over several agent tabs.
#[component]
fn TabPicker(view: AgentPreviewView, slot: AgentTabsSlot, owner_id: String) -> Element {
    if view.tabs.len() < 2 {
        return rsx! {};
    }
    rsx! {
        select {
            class: "ap-picker",
            aria_label: "Agent tab",
            onchange: move |event| {
                send(slot, &owner_id, AgentTabsInput::SelectTab { target_id: event.value() });
            },
            for tab in view.tabs.clone() {
                option { key: "{tab.target_id}", value: "{tab.target_id}", selected: tab.selected, "{tab.label}" }
            }
        }
    }
}

/// Take control of the watched tab, or Hand back once the user has it.
#[component]
fn ControlButton(view: AgentPreviewView, slot: AgentTabsSlot, owner_id: String) -> Element {
    let (label, tip, icon, input, class) = if view.held {
        (
            "Hand back",
            "Give the tab back to the agent",
            ICON_HAND_BACK,
            AgentTabsInput::HandBack,
            "btn primary ap-control",
        )
    } else {
        (
            "Take control",
            "Use this tab yourself; the agent waits until you hand it back",
            ICON_TAKE,
            AgentTabsInput::TakeControl,
            "btn ap-control",
        )
    };
    rsx! {
        button {
            class,
            "data-slot": "button",
            "data-tip": tip,
            onclick: move |_| send(slot, &owner_id, input.clone()),
            Icon { d: icon }
            "{label}"
        }
    }
}

/// What to say above the page: that the user has control, or why taking it failed.
#[component]
fn Notice(view: AgentPreviewView) -> Element {
    let Some(text) = view.notice.clone() else {
        return rsx! {};
    };
    let class = if view.held {
        "ap-notice held"
    } else {
        "ap-notice"
    };
    rsx! {
        div { class, role: "status", "{text}" }
    }
}

/// The page area: the newest frame, or what to say until one comes. While the user holds the
/// tab, it takes their input.
#[component]
fn PageArea(view: AgentPreviewView, slot: AgentTabsSlot, owner_id: String) -> Element {
    if view.held {
        return rsx! {
            HeldPageArea { view, slot, owner_id }
        };
    }
    rsx! {
        FrameArea { view, class: "ap-view" }
    }
}

/// The page area of a held tab: the frame, with the Browser pane's page script turning the
/// user's input on it into `AgentTabsInput::Page`, at the area's size as last measured.
#[component]
fn HeldPageArea(view: AgentPreviewView, slot: AgentTabsSlot, owner_id: String) -> Element {
    let ids = use_hook(|| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        (
            format!("ap-held-{n}"),
            format!("ap-keys-{n}"),
            format!("ap-keyboard-{n}"),
        )
    });
    {
        let (view_id, keys_id, keyboard_id) = ids.clone();
        use_future(move || {
            let owner_id = owner_id.clone();
            let script = crate::browser_pane::PAGE_INPUT
                .replace("__VIEW__", &view_id)
                .replace("__KEYS__", &keys_id)
                .replace("__KEYBOARD__", &keyboard_id);
            async move {
                let mut listener = document::eval(&script);
                let mut area = (0.0, 0.0);
                while let Ok(message) = listener.recv::<serde_json::Value>().await {
                    if let Some(size) = message.get("viewport") {
                        let side = |key: &str| size.get(key).and_then(serde_json::Value::as_f64);
                        if let (Some(width), Some(height)) = (side("width"), side("height")) {
                            area = (width, height);
                        }
                        continue;
                    }
                    let Some(Ok(input)) = message
                        .get("input")
                        .map(|input| serde_json::from_value(input.clone()))
                    else {
                        continue;
                    };
                    send(
                        slot,
                        &owner_id,
                        AgentTabsInput::Page {
                            input,
                            width: area.0,
                            height: area.1,
                        },
                    );
                }
            }
        });
    }
    let (view_id, keys_id, keyboard_id) = ids;
    rsx! {
        div { class: "ap-held",
            FrameArea { view, class: "ap-view held", id: view_id }
            textarea {
                id: "{keys_id}",
                class: "bp-keys",
                aria_label: "The agent\u{2019}s page",
                autocomplete: "off",
                spellcheck: "false",
            }
            button {
                id: "{keyboard_id}",
                class: "bp-keyboard",
                tabindex: "-1",
                aria_hidden: "true",
            }
        }
    }
}

/// The page area itself.
#[component]
fn FrameArea(view: AgentPreviewView, class: String, id: Option<String>) -> Element {
    let ratio = format!("{} / {}", view.width, view.height);
    rsx! {
        div { id, class, style: "aspect-ratio: {ratio};",
            if let Some(frame) = &view.frame {
                img {
                    class: "ap-frame",
                    alt: "{view.title}",
                    src: "data:image/jpeg;base64,{frame.data}",
                }
            } else if let Some(text) = &view.placeholder {
                div { class: "ap-placeholder", "{text}" }
            }
        }
    }
}

/// A box floating over a thread's conversation, in a corner, dragged by its `.ap-head` to another:
/// the agent's browser tab, or a device ([`crate::devices_pane`]). Draw it inside `.thread-area`.
#[component]
pub(crate) fn FloatingBox(
    label: String,
    /// More classes, beside the corner's.
    #[props(default)]
    class: String,
    corner: PreviewCorner,
    collapsed: bool,
    on_move: Callback<PreviewCorner>,
    children: Element,
) -> Element {
    let id = use_hook(|| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        format!(
            "agent-preview-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    });
    {
        let id = id.clone();
        use_future(move || {
            let script = DRAG.replace("__ID__", &id);
            async move {
                let mut drops = document::eval(&script);
                while let Ok(at) = drops.recv::<serde_json::Value>().await {
                    let number = |key: &str| at.get(key).and_then(serde_json::Value::as_f64);
                    if let (Some(x), Some(y), Some(width), Some(height)) =
                        (number("x"), number("y"), number("width"), number("height"))
                    {
                        on_move.call(PreviewCorner::nearest(x, y, width, height));
                    }
                }
            }
        });
    }
    let corner = corner.as_str();
    let state = if collapsed { "collapsed" } else { "" };
    rsx! {
        section {
            id: "{id}",
            class: "agent-preview {corner} {state} {class}",
            role: "region",
            aria_label: "{label}",
            {children}
        }
    }
}

/// The header's Collapse and Close.
#[component]
pub(crate) fn FloatingButtons(
    collapsed: bool,
    close_tip: String,
    on_toggle: Callback<()>,
    on_close: Callback<()>,
) -> Element {
    let (label, icon) = if collapsed {
        ("Expand", ICON_EXPAND)
    } else {
        ("Collapse", ICON_COLLAPSE)
    };
    rsx! {
        button {
            class: "icon-btn ap-collapse",
            aria_label: label,
            "data-tip": label,
            onclick: move |_| on_toggle.call(()),
            Icon { d: icon }
        }
        button {
            class: "icon-btn ap-close",
            aria_label: "Close",
            "data-tip": "{close_tip}",
            onclick: move |_| on_close.call(()),
            Icon { d: ICON_CLOSE }
        }
    }
}

/// The agent's browser tab floating over a thread's conversation.
#[component]
pub fn FloatingPreview(view: AgentPreviewView, chat_id: String) -> Element {
    let slot = AgentTabsSlot::Thread;
    let collapsed = view.collapsed;
    let on = use_callback({
        let chat_id = chat_id.clone();
        move |input: AgentTabsInput| send(slot, &chat_id, input)
    });
    rsx! {
        FloatingBox {
            label: "The agent\u{2019}s browser tab",
            corner: view.corner,
            collapsed,
            on_move: move |corner| on.call(AgentTabsInput::MoveTo { corner }),
            div { class: "ap-head", title: "{view.url}",
                span { class: "ap-live", aria_hidden: "true" }
                div { class: "ap-titles",
                    span { class: "ap-title", "{view.title}" }
                    span { class: "ap-host", "{view.host}" }
                }
                if collapsed && view.tabs.len() > 1 {
                    span { class: "ap-count", "{view.count_label}" }
                }
                FloatingButtons {
                    collapsed,
                    close_tip: "Close until the agent opens another tab",
                    on_toggle: move |()| on.call(AgentTabsInput::ToggleCollapsed),
                    on_close: move |()| on.call(AgentTabsInput::Close),
                }
            }
            if !collapsed {
                Notice { view: view.clone() }
                TabPicker { view: view.clone(), slot, owner_id: chat_id.clone() }
                PageArea { view: view.clone(), slot, owner_id: chat_id.clone() }
                div { class: "ap-actions",
                    ControlButton { view: view.clone(), slot, owner_id: chat_id.clone() }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| on.call(AgentTabsInput::OpenInPane),
                        Icon { d: ICON_PANE }
                        "Open in Browser pane"
                    }
                }
            }
        }
    }
}

/// The preview docked at the top of the thread's Browser pane, or on a run page (`Run`).
#[component]
pub fn DockedPreview(view: AgentPreviewView, slot: AgentTabsSlot, owner_id: String) -> Element {
    let owner = owner_id.clone();
    let on = move |input: AgentTabsInput| send(slot, &owner, input);
    rsx! {
        section { class: "agent-docked", role: "region", aria_label: "The agent\u{2019}s browser tab",
            div { class: "ap-head", title: "{view.url}",
                span { class: "ap-live", aria_hidden: "true" }
                span { class: "ap-label", "{view.count_label}" }
                div { class: "ap-titles",
                    span { class: "ap-title", "{view.title}" }
                    span { class: "ap-host", "{view.host}" }
                }
                TabPicker { view: view.clone(), slot, owner_id: owner_id.clone() }
                ControlButton { view: view.clone(), slot, owner_id: owner_id.clone() }
                if slot == AgentTabsSlot::Thread {
                    button {
                        class: "icon-btn",
                        aria_label: "Float over the chat",
                        "data-tip": "Float over the chat",
                        onclick: move |_| on(AgentTabsInput::Float),
                        Icon { d: ICON_FLOAT }
                    }
                }
            }
            Notice { view: view.clone() }
            PageArea { view: view.clone(), slot, owner_id: owner_id.clone() }
        }
    }
}
