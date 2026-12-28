//! A thread's Devices pane (plan 01a2a1bd): the simulators, emulators and phones the user opened
//! beside a chat, a tab each, with the selected one's screen streamed live in a bezel. The strip's +
//! lists the devices to open another. app-core's `DevicesPaneView` decides every word and where the
//! screen goes; this file draws it and sends input.
//!
//! **Input.** One page script ([`PAGE_INPUT`]) listens on the area the screen is drawn in and reports
//! its size, the pointer, the wheel, keys and text, in the area's points; app-core maps them to the
//! device. A press is captured, so a drag goes on outside the pane. Keys go through a hidden text
//! field that takes the focus when the area is pressed, so an input method composes there and a paste
//! arrives as text. With a finger the area only touches the device: the on-screen keyboard comes up
//! with the button in the corner.
//!
//! The same screen floats over the chat ([`float`]).
//!
//! The Tools drawer ([`drawer`]) stands beside the screen, or under it in a narrow pane.

use dioxus::prelude::*;
use ot_app_core::devices_pane::{
    DeviceConfirmView, DeviceFloatInput, DeviceKeptView, DeviceNoticeView, DevicePickerView,
    DeviceTiltView, DeviceTool, DeviceToolView, DevicesArea, DevicesPaneInput, DevicesPaneView,
    HostDeviceModifiers, HostDeviceTouch,
};
use ot_app_core::devices_settings::{DevicesSettingsInput, DevicesSetupView};
use ot_app_core::driver::Controller;
use ot_app_core::{Intent, SettingsPage, Tone};
use serde::Deserialize;

use crate::common::{Icon, Pill, send, tone};

mod drawer;
mod float;

use drawer::Drawer;
pub(crate) use float::{DeviceButton, DevicesWatch, FloatingDevice};

pub(crate) const ICON_DEVICE: &str =
    "M8 3h8a1 1 0 0 1 1 1v16a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM11 18h2";
const ICON_PLUS: &str = "M12 5v14M5 12h14";
const ICON_CLOSE: &str = "M7 7l10 10M17 7L7 17";
const ICON_KEYBOARD: &str = "M3 7h18v10H3zM7 10h.01M11 10h.01M15 10h.01M7 14h10";

/// The body of a device in the 3D view: this many slices behind its screen, this many points apart.
const SLICES: u32 = 8;
const SLICE_GAP: u32 = 2;

const fn tool_icon(tool: DeviceTool) -> &'static str {
    match tool {
        DeviceTool::Home => "M4 11l8-7 8 7M6 9.5V20h12V9.5",
        DeviceTool::Back => "M15 5l-7 7 7 7",
        DeviceTool::Recents => "M8 8h12v12H8zM16 8V4H4v12h4",
        DeviceTool::RotateLeft => "M4 4v5h5M4.6 9a8 8 0 1 1-.6 4.5",
        DeviceTool::RotateRight => "M20 4v5h-5M19.4 9a8 8 0 1 0 .6 4.5",
        DeviceTool::Fold => "M12 3v18M3 12h6M6.5 9.5L9 12l-2.5 2.5M21 12h-6M17.5 9.5L15 12l2.5 2.5",
        DeviceTool::Unfold => {
            "M12 3v18M9 12H3M5.5 9.5L3 12l2.5 2.5M15 12h6M18.5 9.5L21 12l-2.5 2.5"
        }
        DeviceTool::ThreeD => "M12 3l8 4.5v9L12 21l-8-4.5v-9zM12 12l8-4.5M12 12v9M12 12L4 7.5",
        DeviceTool::Tools => "M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4",
        DeviceTool::Float => "M4 5h16v14H4zM12 12h6v5h-6z",
        DeviceTool::PowerOff => "M12 3v9M7 6.5a7.5 7.5 0 1 0 10 0",
    }
}

/// Reports the area's size and the input on it as [`PageMessage`]s (see the module docs).
/// `__VIEW__`, `__KEYS__` and `__KEYBOARD__` are the ids of the area, of its hidden text field and of
/// the keyboard button.
const PAGE_INPUT: &str = r"
let view, keys, keyboard;
while (!(view = document.getElementById('__VIEW__')) || !(keys = document.getElementById('__KEYS__'))
  || !(keyboard = document.getElementById('__KEYBOARD__'))) {
  await new Promise((done) => requestAnimationFrame(done));
}
const send = (kind, message) => dioxus.send({ kind, ...message });
const at = (e) => { const r = view.getBoundingClientRect(); return { x: e.clientX - r.left, y: e.clientY - r.top }; };
// The area's size in points, and the display's scale: at most 2, as a 3x frame looks no better.
let last = '';
const size = () => {
  const r = view.getBoundingClientRect();
  const area = { width: Math.round(r.width), height: Math.round(r.height), scale: Math.min(window.devicePixelRatio || 1, 2) };
  const text = JSON.stringify(area);
  if (area.width > 0 && area.height > 0 && text !== last) { last = text; send('area', area); }
};
new ResizeObserver(size).observe(view);
matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener('change', size);
size();
// A phone's keyboard lies over the page: while it is up, the area ends above it, so the whole device
// can be seen while typing on it.
const visible = window.visualViewport;
const fit = () => {
  if (!view.isConnected) { visible.removeEventListener('resize', fit); return; }
  view.style.marginBottom = '';
  if (document.activeElement !== keys) return;
  const under = view.getBoundingClientRect().bottom - (visible.offsetTop + visible.height);
  if (under > 0) view.style.marginBottom = `${Math.ceil(under)}px`;
};
if (visible) {
  visible.addEventListener('resize', fit);
  keys.addEventListener('blur', fit);
}
// The pointer: one at a time, moves at most once a frame, and none after the release.
let held = null, moved = null;
const flush = () => { if (moved) { const m = moved; moved = null; send('pointer', { phase: 'move', ...m }); } };
view.addEventListener('pointerdown', (e) => {
  if (e.button !== 0 || held !== null || keyboard.contains(e.target)) return;
  e.preventDefault();
  if (e.pointerType !== 'touch') keys.focus({ preventScroll: true });
  held = e.pointerId;
  // An event made by a script has no pointer to capture.
  try { view.setPointerCapture(held); } catch (_) {}
  send('pointer', { phase: 'down', ...at(e) });
});
view.addEventListener('mousedown', (e) => { if (!keyboard.contains(e.target)) e.preventDefault(); });
view.addEventListener('pointermove', (e) => {
  if (e.pointerId !== held) return;
  if (moved === null) requestAnimationFrame(flush);
  moved = at(e);
});
const release = (e) => {
  if (e.pointerId !== held) return;
  held = null;
  flush();
  send('pointer', { phase: 'up', ...at(e) });
};
view.addEventListener('pointerup', release);
view.addEventListener('pointercancel', release);
view.addEventListener('dblclick', (e) => { if (!keyboard.contains(e.target)) send('doubleClick', {}); });
view.addEventListener('contextmenu', (e) => e.preventDefault());
let turned = null;
view.addEventListener('wheel', (e) => {
  e.preventDefault();
  const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? view.clientHeight : 1;
  if (turned === null) requestAnimationFrame(() => { const t = turned; turned = null; send('wheel', t); });
  turned = { ...at(e), deltaX: (turned?.deltaX || 0) + e.deltaX * unit, deltaY: (turned?.deltaY || 0) + e.deltaY * unit };
}, { passive: false });
// The keyboard button, for a touch screen. The field has to be focused inside the tap, or iOS keeps
// the keyboard down; the press itself must not take the focus from the field.
keyboard.addEventListener('mousedown', (e) => e.preventDefault());
keyboard.addEventListener('click', () => {
  if (document.activeElement === keys) keys.blur();
  else keys.focus({ preventScroll: true });
});
// Keys. What the app claims for itself never gets here; the paste shortcut fills the field, which
// sends the text. Every other shortcut is left to the app.
const NAMED = ['Enter', 'Backspace', 'Delete', 'Tab', 'Escape', 'ArrowUp', 'ArrowDown', 'ArrowLeft',
  'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown'];
const paste = (e) => (e.metaKey || e.ctrlKey) && !e.altKey && e.key.toLowerCase() === 'v';
keys.addEventListener('keydown', (e) => {
  if (e.defaultPrevented || e.isComposing || e.keyCode === 229 || paste(e)) return;
  const command = e.metaKey || e.ctrlKey;
  const modifiers = { shift: e.shiftKey, control: e.ctrlKey, alt: e.altKey, meta: e.metaKey };
  if (NAMED.includes(e.key) || (command && /^[a-z0-9]$/i.test(e.key))) send('key', { key: e.key, modifiers });
  else if (!command && [...e.key].length === 1) send('text', { text: e.key });
  else return;
  e.preventDefault();
  e.stopPropagation();
});
const typed = () => { if (keys.value) send('text', { text: keys.value }); keys.value = ''; };
keys.addEventListener('compositionend', typed);
keys.addEventListener('input', (e) => { if (!e.isComposing) typed(); });
await new Promise(() => {});
";

/// What [`PAGE_INPUT`] sends.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum PageMessage {
    Area {
        width: f64,
        height: f64,
        scale: f64,
    },
    Pointer {
        phase: HostDeviceTouch,
        x: f64,
        y: f64,
    },
    /// After its two presses, which were sent as they came.
    DoubleClick {},
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        modifiers: HostDeviceModifiers,
    },
}

impl PageMessage {
    /// The first area shows the pane; the ones after it resize it. A floating device has the one input
    /// for both.
    fn input(self, shown: bool, floats: bool) -> DevicesPaneInput {
        match self {
            Self::Area {
                width,
                height,
                scale,
            } => {
                let area = DevicesArea {
                    width,
                    height,
                    scale,
                };
                if floats {
                    DevicesPaneInput::Float {
                        input: DeviceFloatInput::Show { area },
                    }
                } else if shown {
                    DevicesPaneInput::Resize { area }
                } else {
                    DevicesPaneInput::Show { area }
                }
            }
            Self::Pointer { phase, x, y } => DevicesPaneInput::Pointer { phase, x, y },
            Self::DoubleClick {} => DevicesPaneInput::ResetTilt,
            Self::Wheel {
                x,
                y,
                delta_x,
                delta_y,
            } => DevicesPaneInput::Wheel {
                x,
                y,
                delta_x,
                delta_y,
            },
            Self::Text { text } => DevicesPaneInput::Text { text },
            Self::Key { key, modifiers } => DevicesPaneInput::Key { key, modifiers },
        }
    }
}

fn open_settings() {
    send(Intent::OpenSettingsPage {
        page: SettingsPage::Devices,
    });
}

fn pane_input(chat_id: String) -> impl FnMut(DevicesPaneInput) + 'static {
    let controller: Controller = consume_context();
    move |input| {
        controller.intent(Intent::DevicesPane {
            chat_id: Some(chat_id.clone()),
            input,
        });
    }
}

/// The pane of thread `chat_id`. Keyed by the thread: a new thread's pane is a new component.
#[component]
pub(crate) fn DevicesPane(view: DevicesPaneView, chat_id: String) -> Element {
    let pane = use_callback(pane_input(chat_id.clone()));
    // A tab's right-click menu: the tab, and where the pointer was.
    let mut tab_menu = use_signal(|| None::<(String, f64, f64)>);
    rsx! {
        section { class: "devices-pane", aria_label: "Devices",
            div { class: "bp-tabs", role: "tablist", aria_label: "Open devices",
                for tab in view.tabs.clone() {
                    div {
                        key: "{tab.id}",
                        class: if tab.selected { "bp-tab active" } else { "bp-tab" },
                        role: "tab",
                        tabindex: if tab.selected { "0" } else { "-1" },
                        aria_selected: "{tab.selected}",
                        title: "{tab.title}",
                        onclick: {
                            let device_id = tab.id.clone();
                            move |_| pane.call(DevicesPaneInput::SelectTab { device_id: device_id.clone() })
                        },
                        oncontextmenu: {
                            let device_id = tab.id.clone();
                            move |event: MouseEvent| {
                                event.prevent_default();
                                let at = event.client_coordinates();
                                tab_menu.set(Some((device_id.clone(), at.x, at.y)));
                            }
                        },
                        span { class: if tab.connecting { "bp-tab-icon loading" } else { "bp-tab-icon" },
                            Icon { d: ICON_DEVICE }
                        }
                        span { class: "bp-tab-title", "{tab.title}" }
                        button {
                            class: "bp-tab-close",
                            tabindex: "-1",
                            aria_label: "Close {tab.title}",
                            "data-tip": "{tab.close_tip}",
                            onclick: {
                                let device_id = tab.id.clone();
                                move |event: MouseEvent| {
                                    event.stop_propagation();
                                    pane.call(DevicesPaneInput::CloseTab { device_id: device_id.clone() });
                                }
                            },
                            Icon { d: ICON_CLOSE }
                        }
                    }
                }
                if let Some((device_id, x, y)) = tab_menu()
                    && let Some(tab) = view.tabs.iter().find(|tab| tab.id == device_id)
                {
                    crate::open_in_tab::ContextMenu {
                        key: "{x},{y}",
                        x,
                        y,
                        on_close: move |()| tab_menu.set(None),
                        TabMenuItems {
                            device_id,
                            return_label: tab.return_label.clone(),
                            pane,
                            on_done: move |()| tab_menu.set(None),
                        }
                    }
                }
                button {
                    class: "bp-new",
                    aria_label: "{view.new_label}",
                    "data-tip": "{view.new_label}",
                    onclick: move |_| pane.call(DevicesPaneInput::OpenPicker),
                    Icon { d: ICON_PLUS }
                }
            }
            if !view.toolbar.is_empty() {
                Toolbar { tools: view.toolbar.clone(), pane }
            }
            if let Some(agent) = view.agent.clone() {
                div { class: "banner bp-banner dp-agent", role: "status",
                    span { class: "bp-banner-text", "{agent.message}" }
                    button {
                        class: if agent.held { "btn primary" } else { "btn" },
                        onclick: move |_| {
                            pane.call(if agent.held {
                                DevicesPaneInput::HandBack
                            } else {
                                DevicesPaneInput::TakeControl
                            });
                        },
                        "{agent.action_label}"
                    }
                }
            }
            if let Some(notice) = view.notice.clone() {
                Notice { view: notice, pane }
            }
            if let Some(kept) = view.kept.clone() {
                Kept { view: kept, pane }
            }
            if let Some(error) = view.error.clone() {
                div { class: "banner bp-banner {tone(Tone::Danger)}", role: "alert",
                    span { class: "bp-banner-text", "{error}" }
                    button {
                        class: "btn",
                        onclick: move |_| pane.call(DevicesPaneInput::DismissError),
                        "Dismiss"
                    }
                }
            }
            if let Some(setup) = view.setup.clone() {
                Setup { view: setup }
            }
            div { class: "dp-main",
                div { class: "dp-body",
                    if let Some(confirm) = view.confirm.clone() {
                        Confirm { view: confirm, pane }
                    }
                    DeviceArea { view: view.clone(), chat_id: chat_id.clone(), floats: false }
                    if let Some(picker) = view.picker.clone() {
                        Picker { view: picker, pane }
                    }
                }
                if let Some(drawer) = view.drawer.clone() {
                    Drawer { view: drawer, pane }
                }
            }
        }
    }
}

/// The area the device's screen is drawn in, in the pane or floating over the chat, and what shows in
/// place of a screen. It takes the input, and streams the device while it is mounted.
#[component]
fn DeviceArea(view: DevicesPaneView, chat_id: String, floats: bool) -> Element {
    let controller: Controller = use_context();
    let (view_id, keys_id, keyboard_id) = use_hook(|| {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        (
            format!("dp-view-{n}"),
            format!("dp-keys-{n}"),
            format!("dp-keyboard-{n}"),
        )
    });
    let pane = use_callback(pane_input(chat_id.clone()));
    {
        let script = PAGE_INPUT
            .replace("__VIEW__", &view_id)
            .replace("__KEYS__", &keys_id)
            .replace("__KEYBOARD__", &keyboard_id);
        use_future(move || {
            let script = script.clone();
            async move {
                let mut listener = document::eval(&script);
                let mut shown = false;
                while let Ok(message) = listener.recv::<serde_json::Value>().await {
                    let Ok(message) = serde_json::from_value::<PageMessage>(message) else {
                        continue;
                    };
                    let area = matches!(message, PageMessage::Area { .. });
                    pane.call(message.input(shown, floats));
                    shown |= area;
                }
            }
        });
    }
    // Gone from the screen: stop the stream.
    use_drop(move || {
        controller.intent(Intent::DevicesPane {
            chat_id: Some(chat_id),
            input: if floats {
                DevicesPaneInput::Float {
                    input: DeviceFloatInput::Hide,
                }
            } else {
                DevicesPaneInput::Hide
            },
        });
    });

    rsx! {
        div { id: "{view_id}", class: "dp-view",
            if let Some(screen) = &view.screen {
                div {
                    class: if screen.tilt.is_some() { "dp-device tilted" } else { "dp-device" },
                    style: "left:{screen.x}px;top:{screen.y}px;width:{screen.width}px;height:{screen.height}px;--dp-bezel:{screen.bezel}px;{tilt_style(screen.tilt)}",
                    if screen.tilt.is_some() {
                        for slice in 1..=SLICES {
                            div {
                                key: "{slice}",
                                class: "dp-slice",
                                style: "transform:translateZ(-{slice * SLICE_GAP}px)",
                            }
                        }
                    }
                    img {
                        class: "dp-screen",
                        alt: "The device's screen",
                        draggable: "false",
                        src: "data:image/jpeg;base64,{screen.data}",
                    }
                    if let Some(outline) = screen.outline {
                        div {
                            class: "dp-outline",
                            style: "left:{outline.x}px;top:{outline.y}px;width:{outline.width}px;height:{outline.height}px",
                        }
                    }
                }
            }
            textarea {
                id: "{keys_id}",
                class: "bp-keys",
                aria_label: "Type on the device",
                tabindex: if view.screen.is_some() { "0" } else { "-1" },
                autocomplete: "off",
                autocapitalize: "off",
                "autocorrect": "off",
                spellcheck: "false",
            }
            button {
                id: "{keyboard_id}",
                class: if view.screen.is_some() { "icon-btn dp-keyboard on" } else { "icon-btn dp-keyboard" },
                aria_label: "Keyboard",
                Icon { d: ICON_KEYBOARD }
            }
        }
        if let Some(stage) = view.stage.clone() {
            div { class: "dp-stage",
                div { role: "status", "{stage.message}" }
                if let Some(label) = stage.action_label {
                    button {
                        class: "btn primary",
                        onclick: move |_| pane.call(DevicesPaneInput::Connect),
                        "{label}"
                    }
                }
            }
        }
    }
}

/// The tilt of the 3D view, a little smaller so that a turned corner stays in the area.
fn tilt_style(tilt: Option<DeviceTiltView>) -> String {
    tilt.map_or_else(String::new, |DeviceTiltView { yaw, pitch }| {
        format!("transform:perspective(1200px) scale(0.85) rotateX({pitch}deg) rotateY({yaw}deg)")
    })
}

/// The selected device's buttons. A disabled one's tooltip says why.
#[component]
fn Toolbar(tools: Vec<DeviceToolView>, pane: Callback<DevicesPaneInput>) -> Element {
    rsx! {
        div { class: "dp-toolbar", role: "toolbar", aria_label: "Device",
            for view in tools {
                button {
                    key: "{view.tool.name()}",
                    class: if view.on { "icon-btn dp-tool pressed" } else { "icon-btn dp-tool" },
                    "data-tool": view.tool.name(),
                    "data-tip": "{view.tip}",
                    aria_label: "{view.label}",
                    aria_pressed: matches!(view.tool, DeviceTool::ThreeD | DeviceTool::Tools).then(|| view.on.to_string()),
                    disabled: !view.enabled,
                    onclick: move |_| pane.call(DevicesPaneInput::Tool { tool: view.tool }),
                    Icon { d: tool_icon(view.tool) }
                }
            }
        }
    }
}

/// That the device is on another machine, with the command that forwards a port to it.
#[component]
fn Notice(view: DeviceNoticeView, pane: Callback<DevicesPaneInput>) -> Element {
    let command = view.command.clone();
    rsx! {
        div { class: "banner bp-banner dp-notice", role: "note",
            span { class: "bp-banner-text",
                "{view.message} "
                code { "{view.command}" }
            }
            button {
                class: "btn",
                aria_label: "Copy the command",
                onclick: move |_| crate::common::copy_text(&command),
                "Copy"
            }
            button {
                class: "btn",
                onclick: move |_| pane.call(DevicesPaneInput::DismissNotice),
                "{view.dismiss_label}"
            }
        }
    }
}

/// A tab's right-click menu: Return device to the pool for a leased one, and Close Tab.
#[component]
fn TabMenuItems(
    device_id: String,
    return_label: Option<String>,
    pane: Callback<DevicesPaneInput>,
    on_done: EventHandler<()>,
) -> Element {
    let returned = device_id.clone();
    let returns = return_label.is_some();
    rsx! {
        if let Some(label) = return_label {
            button {
                role: "menuitem",
                "data-item": "return-device",
                onclick: move |_| {
                    on_done.call(());
                    pane.call(DevicesPaneInput::ReturnDevice { device_id: returned.clone() });
                },
                span { class: "menu-label", "{label}" }
            }
        }
        button {
            role: "menuitem",
            class: if returns { "menu-sep-above" } else { "" },
            onclick: move |_| {
                on_done.call(());
                pane.call(DevicesPaneInput::CloseTab { device_id: device_id.clone() });
            },
            span { class: "menu-label", "Close Tab" }
        }
    }
}

/// The device whose tab was closed stays leased from its pool.
#[component]
fn Kept(view: DeviceKeptView, pane: Callback<DevicesPaneInput>) -> Element {
    let device_id = view.device_id.clone();
    rsx! {
        div { class: "banner bp-banner dp-kept", role: "status",
            span { class: "bp-banner-text", "{view.message}" }
            if let Some(label) = &view.return_label {
                button {
                    class: "btn",
                    "data-answer": "return",
                    onclick: move |_| pane.call(DevicesPaneInput::ReturnDevice { device_id: device_id.clone() }),
                    "{label}"
                }
            }
            button {
                class: "btn",
                "data-answer": "dismiss",
                onclick: move |_| pane.call(DevicesPaneInput::DismissKept),
                "{view.dismiss_label}"
            }
        }
    }
}

/// Asks before the device is shut down, or returned to its pool.
#[component]
fn Confirm(view: DeviceConfirmView, pane: Callback<DevicesPaneInput>) -> Element {
    rsx! {
        div { class: "banner bp-banner dp-confirm", role: "alertdialog", aria_label: "{view.message}",
            span { class: "bp-banner-text", "{view.message}" }
            button {
                class: "btn danger",
                onclick: move |_| pane.call(DevicesPaneInput::ConfirmPowerOff),
                "{view.confirm_label}"
            }
            button {
                class: "btn",
                onclick: move |_| pane.call(DevicesPaneInput::CancelPowerOff),
                "{view.cancel_label}"
            }
        }
    }
}

/// Whether agents may use devices, asked once.
#[component]
fn Setup(view: DevicesSetupView) -> Element {
    let answer = move |on: bool| {
        send(Intent::DevicesSettings {
            input: DevicesSettingsInput::AgentsAllowedChanged { on },
        });
    };
    rsx! {
        div { class: "dp-setup", role: "group", aria_label: "{view.heading}",
            strong { "{view.heading}" }
            div { class: "caption", "{view.message}" }
            div { class: "dp-actions",
                button { class: "btn primary", onclick: move |_| answer(true), "{view.allow_label}" }
                button { class: "btn", onclick: move |_| answer(false), "{view.deny_label}" }
            }
        }
    }
}

/// The devices to pick from, by kind, and what to do about the kinds that cannot be used.
#[component]
fn Picker(view: DevicePickerView, pane: Callback<DevicesPaneInput>) -> Element {
    rsx! {
        div { class: "dp-picker",
            div { class: "dp-head",
                h2 { "{view.heading}" }
                button {
                    class: "btn",
                    disabled: !view.can_refresh,
                    onclick: move |_| pane.call(DevicesPaneInput::Refresh),
                    "{view.refresh_label}"
                }
                if view.can_close {
                    button {
                        class: "icon-btn",
                        aria_label: "Back to the open device",
                        "data-tip": "Back to the open device",
                        onclick: move |_| pane.call(DevicesPaneInput::ClosePicker),
                        Icon { d: ICON_CLOSE }
                    }
                }
            }
            if let Some(message) = &view.message {
                div { class: "empty", role: "status", "{message}" }
            }
            for group in view.groups.iter() {
                section { key: "{group.label}", class: "dp-group", aria_label: "{group.label}",
                    h3 { "{group.label}" }
                    for device in group.devices.clone() {
                        button {
                            key: "{device.id}",
                            class: "dp-row",
                            disabled: !device.enabled,
                            aria_label: "{device.action_label} {device.name}, {device.state_label}",
                            onclick: {
                                let device_id = device.id.clone();
                                move |_| pane.call(DevicesPaneInput::Pick { device_id: device_id.clone() })
                            },
                            Icon { d: ICON_DEVICE }
                            span { class: "dp-row-main",
                                span { "{device.name}" }
                                span { class: "caption", "{device.detail}" }
                                if let Some(note) = &device.note {
                                    span { class: "caption", "{note}" }
                                }
                            }
                            Pill { label: device.state_label.clone(), tone: device.state_tone }
                            if !device.action_label.is_empty() {
                                span { class: "dp-row-action", "{device.action_label}" }
                            }
                        }
                    }
                }
            }
            for fix in view.fixes.iter() {
                div { key: "{fix.id}", class: "dp-fix",
                    div { class: "dp-fix-head",
                        span { "{fix.label}" }
                        Pill { label: fix.status_label.clone(), tone: fix.status_tone }
                    }
                    div { class: "caption", "{fix.description}" }
                }
            }
            if !view.fixes.is_empty() {
                div { class: "dp-actions",
                    button { class: "btn", onclick: move |_| open_settings(), "{view.settings_label}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn input(message: serde_json::Value, shown: bool) -> DevicesPaneInput {
        serde_json::from_value::<PageMessage>(message)
            .unwrap()
            .input(shown, false)
    }

    #[test]
    fn the_first_area_shows_the_pane_and_the_next_resizes_it() {
        let message = json!({ "kind": "area", "width": 400, "height": 700, "scale": 2 });
        let area = DevicesArea {
            width: 400.0,
            height: 700.0,
            scale: 2.0,
        };
        assert_eq!(
            input(message.clone(), false),
            DevicesPaneInput::Show { area }
        );
        assert_eq!(input(message, true), DevicesPaneInput::Resize { area });
    }

    #[test]
    fn what_the_page_script_sends_becomes_input() {
        assert_eq!(
            input(
                json!({ "kind": "pointer", "phase": "down", "x": 3, "y": 4.5 }),
                true
            ),
            DevicesPaneInput::Pointer {
                phase: HostDeviceTouch::Down,
                x: 3.0,
                y: 4.5
            }
        );
        assert_eq!(
            input(
                json!({ "kind": "wheel", "x": 1, "y": 2, "deltaX": 0, "deltaY": 30 }),
                true
            ),
            DevicesPaneInput::Wheel {
                x: 1.0,
                y: 2.0,
                delta_x: 0.0,
                delta_y: 30.0
            }
        );
        assert_eq!(
            input(json!({ "kind": "doubleClick" }), true),
            DevicesPaneInput::ResetTilt
        );
        let modifiers = json!({ "shift": true, "control": false, "alt": false, "meta": false });
        assert_eq!(
            input(
                json!({ "kind": "key", "key": "Tab", "modifiers": modifiers }),
                true
            ),
            DevicesPaneInput::Key {
                key: "Tab".to_owned(),
                modifiers: HostDeviceModifiers {
                    shift: true,
                    ..HostDeviceModifiers::default()
                }
            }
        );
    }
}
