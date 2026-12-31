//! The window's tab strip (plan 01a2785b, boards 01 and 03): a row of tabs at the top of the main
//! column, over the page header and beside the sidebar. Each tab shows the kind of thing it is on,
//! its title, a state dot and a close button; `+` after the last one opens a tab on a new
//! thread. Middle-click closes a tab and dragging one along the strip moves it.
//!
//! Tabs share the strip's width up to a maximum each and shrink to a minimum
//! (`--ot-layout-window-tab-*`). Past that the rest go behind the overflow button at the right end,
//! which lists every tab with a filter, the ones that need the user first. The page measures how
//! many tabs fit ([`FIT_LISTENER`]); the active tab is always among those drawn.
//!
//! With several windows (plan 01a2785b) a tab dragged out of the window and dropped where no
//! window's strip takes it opens in a new window at the drop point ([`DRAG_OUT_LISTENER`]); one
//! dropped on another window's strip moves there, at the drop position. Either way it keeps its
//! back and forward, and a window whose last tab leaves closes. A tab's right-click menu has Move
//! Tab to New Window, as the Window menu does.
//!
//! The keys (⌘T, ⌘W, ⌘1…⌘9, ⌃Tab, ⇧⌘T) live in [`crate::shortcuts`]. A narrow window draws no
//! strip (`app.css`): the page header shows [`NarrowTabsButton`] instead (board 06).

use std::sync::Mutex;

use dioxus::prelude::*;
use ot_app_core::Event;
use ot_app_core::window_group::{TabDestination, WindowEvent};
use ot_app_core::{
    Intent, OpenTabKind, OpenTabState, OpenTabView, OpenTabsView, Tab, WindowTabInput,
};

use crate::app_windows::{AppWindow, send_to_window, use_this_window};
use crate::common::send;
use crate::open_in_tab::ContextMenu;
use crate::shell::tab_icon;

/// The tab being dragged, in whichever window: the windows share the process, so a strip in
/// another window can take it.
static TAB_DRAG: Mutex<Option<TabDrag>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
struct TabDrag {
    window: AppWindow,
    id: String,
}

fn tab_drag() -> Option<TabDrag> {
    TAB_DRAG.lock().ok()?.clone()
}

fn set_tab_drag(drag: Option<TabDrag>) {
    if let Ok(mut slot) = TAB_DRAG.lock() {
        *slot = drag;
    }
}

/// Take the drag (a strip took the tab), when it is still on.
fn take_tab_drag() -> Option<TabDrag> {
    TAB_DRAG.lock().ok()?.take()
}

/// Tells Rust where a tab dragged from this window ended up: `[id, x, y]`, the point on the
/// desktop in points, when it was dropped outside the window where nothing took it. It also
/// marks the drag as a move with data of its own, so the other windows' webviews take it in.
const DRAG_OUT_LISTENER: &str = r"
const tabOf = (el) => (el && el.closest) ? el.closest('.wtab[id^=wtab-]') : null;
document.addEventListener('dragstart', (event) => {
  const tab = tabOf(event.target);
  if (!tab || !event.dataTransfer) return;
  event.dataTransfer.effectAllowed = 'move';
  event.dataTransfer.setData('application/x-openthrottle-tab', tab.id.slice(5));
}, true);
document.addEventListener('dragend', (event) => {
  const tab = tabOf(event.target);
  if (!tab) return;
  const taken = event.dataTransfer && event.dataTransfer.dropEffect !== 'none';
  const outside = event.clientX < 0 || event.clientY < 0
    || event.clientX > window.innerWidth || event.clientY > window.innerHeight;
  if (taken || !outside) return;
  dioxus.send([tab.id.slice(5), Math.round(event.screenX), Math.round(event.screenY)]);
}, true);
await new Promise(() => {});
";

/// How far left of and above the drop point a window made from a dragged tab goes, in points, so
/// its strip's first tab sits under the pointer.
const DROP_OFFSET: (i32, i32) = (120, 18);

/// Move `window`'s tab `id` to a new window: at `at` (a drop point), else cascaded.
fn move_to_new_window(window: AppWindow, id: String, at: Option<(i32, i32)>) {
    let to = TabDestination::NewWindow { at };
    let id = Some(id);
    send_to_window(window, Event::Window(WindowEvent::MoveTabOut { id, to }));
}

/// A tab dragged from `drag`'s window was dropped on this one's strip at `to`: reorder it, or
/// move it here from another window.
fn drop_tab(this: AppWindow, drag: TabDrag, to: usize) {
    let to = u32::try_from(to).unwrap_or(u32::MAX);
    if drag.window == this {
        window_tab(WindowTabInput::Move { id: drag.id, to });
    } else {
        let to = TabDestination::Window { window: this.0, to };
        let id = Some(drag.id);
        send_to_window(
            drag.window,
            Event::Window(WindowEvent::MoveTabOut { id, to }),
        );
    }
}

/// A plan (or one of its tasks or runs): a page with a folded corner.
const ICON_PLAN: &str = "M7 3h7l5 5v13H7zM14 3v5h5M10 13h6M10 17h4";
const ICON_PLUS: &str = "M12 5v14M5 12h14";
const ICON_PIN: &str = "M9 4h6l-1 6l3 3v2H7v-2l3-3zM12 15v6";
const ICON_CLOSE: &str = "M7 7l10 10M17 7L7 17";
const ICON_CHEVRON: &str = "M6 9l6 6l6-6";

/// Tells Rust how many tabs fit in the strip: `[all, tight]`, without and with room kept for the
/// overflow button. It measures the strip's width against the tokens' least tab width (through
/// hidden probes, since a custom property holds a `calc`), and again whenever the strip resizes.
const FIT_LISTENER: &str = r"
const measure = (strip) => {
  const width = (selector) => {
    const el = strip.querySelector(selector);
    return el ? el.getBoundingClientRect().width : 0;
  };
  const style = getComputedStyle(strip);
  const inner = strip.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  const gap = parseFloat(getComputedStyle(strip.querySelector('.wtab-list')).columnGap) || 0;
  const slot = width('.wtab-probe-min') + gap;
  const room = inner - width('.wtab-probe-new') - gap;
  if (slot <= 0) return;
  const all = Math.max(1, Math.floor((room + gap) / slot));
  const tight = Math.max(1, Math.floor((room - width('.wtab-probe-more')) / slot));
  dioxus.send([all, tight]);
};
let strip = null;
while (!(strip = document.querySelector('.wtabs'))) {
  await new Promise((resolve) => requestAnimationFrame(resolve));
}
new ResizeObserver(() => measure(strip)).observe(strip);
measure(strip);
await new Promise(() => {});
";

/// Moves the keyboard to the active tab once the strip has redrawn (arrow keys select as they go).
const FOCUS_ACTIVE: &str = r"
requestAnimationFrame(() => requestAnimationFrame(() => {
  document.querySelector('.wtab.active')?.focus();
}));
";

/// The icon for what a tab is on.
fn kind_icon(kind: OpenTabKind) -> &'static str {
    match kind {
        OpenTabKind::Thread => tab_icon(Tab::Chats),
        OpenTabKind::Plan => ICON_PLAN,
        OpenTabKind::Loop => tab_icon(Tab::Loops),
        OpenTabKind::Automation => tab_icon(Tab::Automations),
        OpenTabKind::Browser => crate::browser_pane::ICON_GLOBE,
        OpenTabKind::Section { section } => tab_icon(section),
    }
}

/// The dot's classes and what a screen reader hears for it; `None` for no dot.
const fn state_dot(state: OpenTabState) -> Option<(&'static str, &'static str)> {
    match state {
        OpenTabState::None => None,
        OpenTabState::Running => Some(("dot wtab-dot t-active running", "running")),
        OpenTabState::NeedsYou => Some(("dot wtab-dot t-warning", "needs you")),
        OpenTabState::Finished => Some(("dot wtab-dot t-success", "finished")),
        OpenTabState::Failed => Some(("dot wtab-dot t-danger", "failed")),
    }
}

/// A tab's accessible name: its title and, when it has one, its state.
fn accessible_name(tab: &OpenTabView) -> String {
    match state_dot(tab.state) {
        Some((_, said)) => format!("{}, {said}", tab.title),
        None => tab.title.clone(),
    }
}

fn window_tab(input: WindowTabInput) {
    send(Intent::WindowTab { input });
}

fn close(id: &str) {
    window_tab(WindowTabInput::Close {
        id: Some(id.to_owned()),
    });
}

fn select(id: &str) {
    window_tab(WindowTabInput::Select { id: id.to_owned() });
}

/// Which tabs the strip draws, by index, when `fit` of them have room: the first ones, with the
/// active tab taking the last place when it would be hidden.
fn shown(tabs: &[OpenTabView], fit: (usize, usize)) -> Vec<usize> {
    let (all, tight) = fit;
    let room = if tabs.len() <= all { all } else { tight.max(1) };
    let mut shown: Vec<usize> = (0..tabs.len().min(room)).collect();
    if let Some(active) = tabs.iter().position(|tab| tab.active)
        && !shown.contains(&active)
    {
        shown.pop();
        shown.push(active);
    }
    shown
}

/// The strip. Draws nothing for a window with no tabs (a view before the first event).
#[component]
pub(crate) fn WindowTabStrip(view: OpenTabsView) -> Element {
    // Until the page has measured, every tab is drawn.
    let mut fit = use_signal(|| (usize::MAX, usize::MAX));
    use_future(move || async move {
        let mut listener = document::eval(FIT_LISTENER);
        while let Ok([all, tight]) = listener.recv::<[usize; 2]>().await {
            if *fit.peek() != (all, tight) {
                fit.set((all, tight));
            }
        }
    });
    let mut drag = use_signal(|| None::<String>);
    let mut over = use_signal(|| None::<usize>);
    let mut menu = use_signal(|| None::<(String, f64, f64)>);
    let this = use_this_window();
    let windows = try_use_context::<AppWindow>().is_some();
    use_future(move || async move {
        if !windows {
            return;
        }
        let mut listener = document::eval(DRAG_OUT_LISTENER);
        while let Ok((id, x, y)) = listener.recv::<(String, i32, i32)>().await {
            // Dropped where no strip took it: a strip in another window would have.
            if take_tab_drag().is_some_and(|d| d.window == this && d.id == id) {
                let at = (x - DROP_OFFSET.0, y - DROP_OFFSET.1);
                move_to_new_window(this, id, Some(at));
            }
        }
    });
    let split = view.split.clone();
    let tabs = view.tabs;
    let count = tabs.len();
    let drawn = shown(&tabs, fit());
    let hidden: Vec<&OpenTabView> = tabs
        .iter()
        .enumerate()
        .filter(|(at, _)| !drawn.contains(at))
        .map(|(_, tab)| tab)
        .collect();
    let hidden_needs_you = hidden.iter().any(|tab| tab.state == OpenTabState::NeedsYou);
    let overflowing = !hidden.is_empty();
    let lone = tabs.len() <= 1;
    let ids: Vec<String> = drawn.iter().map(|at| tabs[*at].id.clone()).collect();
    let selected_count = tabs.iter().filter(|tab| tab.selected).count();
    let any_selected = selected_count > 1;
    let menu_open = menu();
    rsx! {
        div {
            class: "wtabs",
            // Past the last tab: the end of the strip.
            ondragover: move |event| {
                if drag.read().is_some() || tab_drag().is_some() {
                    event.prevent_default();
                }
            },
            ondrop: move |event| {
                event.prevent_default();
                drag.set(None);
                over.set(None);
                if let Some(dragged) = take_tab_drag() {
                    drop_tab(this, dragged, count);
                }
            },
            div {
                class: "wtab-list",
                role: "tablist",
                aria_label: "Open tabs",
                aria_orientation: "horizontal",
                for (place , at) in drawn.iter().copied().enumerate() {
                    {
                        let tab = tabs[at].clone();
                        let name = accessible_name(&tab);
                        let id = tab.id.clone();
                        let ids = ids.clone();
                        let mut class = String::from("wtab");
                        if tab.active {
                            class.push_str(" active");
                        }
                        if lone {
                            class.push_str(" lone");
                        }
                        if tab.pinned {
                            class.push_str(" pinned");
                        }
                        if tab.selected {
                            class.push_str(" selected");
                        }
                        // The split's other tab is drawn as active too; the focused one is `active`.
                        let beside = !tab.active
                            && split.as_ref().is_some_and(|s| s.first == tab.id || s.second == tab.id);
                        if beside {
                            class.push_str(" beside");
                        }
                        let divider = !tab.pinned && at > 0 && tabs[at - 1].pinned;
                        if over() == Some(at) && drag.read().as_deref() != Some(id.as_str()) {
                            class.push_str(" drop-over");
                        }
                        rsx! {
                            if divider {
                                div { class: "wtab-divider", role: "separator", aria_hidden: "true" }
                            }
                            div {
                                class: "{class}",
                                role: "tab",
                                id: "wtab-{tab.id}",
                                aria_selected: "{tab.active || beside}",
                                aria_label: "{name}",
                                tabindex: if tab.active { "0" } else { "-1" },
                                "data-tip": "{tab.title}",
                                draggable: "true",
                                onclick: {
                                    let id = id.clone();
                                    move |event: MouseEvent| {
                                        let modifiers = event.modifiers();
                                        if command_held(modifiers) {
                                            window_tab(WindowTabInput::SelectMore { id: id.clone() });
                                        } else if modifiers.shift() {
                                            window_tab(WindowTabInput::SelectRange { id: id.clone() });
                                        } else if !tab.active || any_selected {
                                            select(&id);
                                        }
                                    }
                                },
                                // The middle button: no autoscroll on press, and the click closes the tab.
                                onmousedown: move |event| {
                                    if event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Auxiliary) {
                                        event.prevent_default();
                                    }
                                },
                                onauxclick: {
                                    let id = id.clone();
                                    move |event: PointerEvent| {
                                        if event.trigger_button() == Some(dioxus::html::input_data::MouseButton::Auxiliary) {
                                            event.prevent_default();
                                            close(&id);
                                        }
                                    }
                                },
                                onkeydown: {
                                    let id = id.clone();
                                    move |event: KeyboardEvent| {
                                        let to = match event.key() {
                                            Key::ArrowRight => Some((place + 1) % ids.len()),
                                            Key::ArrowLeft => Some((place + ids.len() - 1) % ids.len()),
                                            Key::Home => Some(0),
                                            Key::End => Some(ids.len() - 1),
                                            Key::Enter => Some(place),
                                            Key::Character(ref c) if c == " " => Some(place),
                                            Key::Delete => {
                                                event.prevent_default();
                                                close(&id);
                                                document::eval(FOCUS_ACTIVE);
                                                None
                                            }
                                            // The menu key or ⇧F10: the tab's menu, at the tab.
                                            Key::ContextMenu | Key::F10 if event.key() == Key::ContextMenu || event.modifiers().shift() => {
                                                event.prevent_default();
                                                let id = id.clone();
                                                spawn(async move {
                                                    let mut at = document::eval(
                                                        "const r = document.getElementById('wtab-' + await dioxus.recv())?.getBoundingClientRect(); dioxus.send(r ? [r.left, r.bottom] : [0, 0]);",
                                                    );
                                                    let _ = at.send(id.clone());
                                                    if let Ok([x, y]) = at.recv::<[f64; 2]>().await {
                                                        menu.set(Some((id, x, y)));
                                                    }
                                                });
                                                None
                                            }
                                            _ => None,
                                        };
                                        if let Some(to) = to {
                                            event.prevent_default();
                                            if let Some(next) = ids.get(to) {
                                                select(next);
                                                document::eval(FOCUS_ACTIVE);
                                            }
                                        }
                                    }
                                },
                                oncontextmenu: {
                                    let id = id.clone();
                                    move |event: MouseEvent| {
                                        event.prevent_default();
                                        let at = event.client_coordinates();
                                        menu.set(Some((id.clone(), at.x, at.y)));
                                    }
                                },
                                ondragstart: {
                                    let id = id.clone();
                                    move |_| {
                                        drag.set(Some(id.clone()));
                                        set_tab_drag(Some(TabDrag { window: this, id: id.clone() }));
                                    }
                                },
                                ondragend: move |_| {
                                    drag.set(None);
                                    over.set(None);
                                    // The drag-out listener takes it first when it left the window.
                                    spawn(async move {
                                        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                                        if tab_drag().is_some_and(|d| d.window == this) {
                                            set_tab_drag(None);
                                        }
                                    });
                                },
                                ondragover: move |event| {
                                    if drag.read().is_some() || tab_drag().is_some() {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        if *over.peek() != Some(at) {
                                            over.set(Some(at));
                                        }
                                    }
                                },
                                ondragleave: move |_| {
                                    if *over.peek() == Some(at) {
                                        over.set(None);
                                    }
                                },
                                ondrop: move |event| {
                                    event.prevent_default();
                                    event.stop_propagation();
                                    drag.set(None);
                                    if let Some(dragged) = take_tab_drag() {
                                        drop_tab(this, dragged, at);
                                    }
                                    over.set(None);
                                },
                                TabIcon { d: kind_icon(tab.kind) }
                                if !tab.pinned {
                                    span { class: "wtab-title", "{tab.title}" }
                                }
                                if let Some((dot, _)) = state_dot(tab.state) {
                                    span { class: "{dot}", aria_hidden: "true" }
                                }
                                if !lone && !tab.pinned {
                                    button {
                                        class: "wtab-close",
                                        tabindex: "-1",
                                        aria_label: "Close {tab.title}",
                                        "data-tip": "Close tab",
                                        draggable: "false",
                                        onclick: {
                                            let id = id.clone();
                                            move |event: MouseEvent| {
                                                event.stop_propagation();
                                                close(&id);
                                            }
                                        },
                                        TabIcon { d: ICON_CLOSE }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            button {
                class: "wtab-new",
                aria_label: "New tab",
                "data-tip": "New tab ({crate::shortcuts::tab_key_hint(\"T\")})",
                onclick: move |_| window_tab(WindowTabInput::New),
                TabIcon { d: ICON_PLUS }
            }
            div { class: "wtab-fill" }
            if overflowing {
                OverflowButton {
                    tabs: tabs.clone(),
                    count: tabs.len(),
                    needs_you: hidden_needs_you,
                }
            }
            if let Some((id, x, y)) = menu_open {
                ContextMenu {
                    key: "{x},{y}",
                    x,
                    y,
                    on_close: move |()| menu.set(None),
                    TabMenuItems {
                        pinned: tabs.iter().any(|tab| tab.id == id && tab.pinned),
                        active: tabs.iter().any(|tab| tab.id == id && tab.active),
                        split: split.is_some(),
                        maximized: split.as_ref().is_some_and(|s| s.maximized),
                        selected: selected_count,
                        id,
                        windows,
                        closable: !lone,
                        on_done: move |()| menu.set(None),
                    }
                }
            }
            crate::broadcast_mode::BroadcastBadge {}
            // What the page measures to know how many tabs fit (`FIT_LISTENER`).
            div { class: "wtab-probes", aria_hidden: "true",
                div { class: "wtab-probe-min" }
                div { class: "wtab-new wtab-probe-new" }
                div { class: "wtab-more wtab-probe-more", "99" }
            }
        }
    }
}

/// A tab's right-click menu: Pin Tab or Unpin Tab, the split's items, Move Tab to New Window (with
/// several windows), Close Tab, Close Selected Tabs (with two or more selected) and Close Other
/// Tabs.
#[component]
fn TabMenuItems(
    id: String,
    pinned: bool,
    active: bool,
    split: bool,
    /// The split's beside pane shows alone (⌥⌘E).
    maximized: bool,
    /// How many tabs are selected (⌘- and ⇧-click); under two is none.
    selected: usize,
    windows: bool,
    closable: bool,
    on_done: EventHandler<()>,
) -> Element {
    let close_id = id.clone();
    let others_id = id.clone();
    let beside_id = id.clone();
    let pin_id = id.clone();
    let this = use_this_window();
    rsx! {
        button {
            role: "menuitem",
            onclick: move |_| {
                on_done.call(());
                if pinned {
                    window_tab(WindowTabInput::Unpin { id: pin_id.clone() });
                } else {
                    window_tab(WindowTabInput::Pin { id: pin_id.clone() });
                }
            },
            span { class: "menu-label", if pinned { "Unpin Tab" } else { "Pin Tab" } }
        }
        if !active {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    window_tab(WindowTabInput::ShowBeside { id: beside_id.clone() });
                },
                span { class: "menu-label", "Show Beside Current Tab" }
            }
        }
        if split {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    window_tab(WindowTabInput::FocusOtherPane);
                },
                span { class: "menu-label", "Focus Other Pane" }
                span { class: "menu-shortcut", "{crate::shortcuts::tab_key_hint(\"\u{2325}O\")}" }
            }
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    window_tab(WindowTabInput::EndSplit);
                },
                span { class: "menu-label", "End Split View" }
            }
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    window_tab(WindowTabInput::ToggleMaximize);
                },
                span { class: "menu-label",
                    if maximized { "Show Both Panes" } else { "Maximize Beside Pane" }
                }
                span { class: "menu-shortcut", "{crate::shortcuts::tab_key_hint(\"\u{2325}E\")}" }
            }
        }
        if windows {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    move_to_new_window(this, id.clone(), None);
                },
                span { class: "menu-label", "Move Tab to New Window" }
            }
        }
        button {
            role: "menuitem",
            disabled: !closable,
            onclick: move |_| {
                on_done.call(());
                close(&close_id);
            },
            span { class: "menu-label", "Close Tab" }
            if selected < 2 {
                span { class: "menu-shortcut", "{crate::shortcuts::tab_key_hint(\"W\")}" }
            }
        }
        if selected > 1 {
            button {
                role: "menuitem",
                onclick: move |_| {
                    on_done.call(());
                    window_tab(WindowTabInput::CloseSelected);
                },
                span { class: "menu-label", "Close Selected Tabs" }
                span { class: "menu-shortcut", "{crate::shortcuts::tab_key_hint(\"W\")}" }
            }
        }
        button {
            role: "menuitem",
            disabled: !closable,
            onclick: move |_| {
                on_done.call(());
                window_tab(WindowTabInput::CloseOthers { id: others_id.clone() });
            },
            span { class: "menu-label", "Close Other Tabs" }
        }
    }
}

/// Whether a click adds to the tab selection: ⌘ on macOS, Ctrl elsewhere.
fn command_held(modifiers: Modifiers) -> bool {
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        modifiers.meta()
    } else {
        modifiers.ctrl()
    }
}

#[component]
fn TabIcon(d: &'static str) -> Element {
    rsx! {
        svg {
            class: "wtab-icon",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d: "{d}" }
        }
    }
}

/// The button at the strip's right end while some tabs have no room: a chevron, how many tabs are
/// open and, when a hidden one needs the user, an amber dot. It opens the list of every tab.
#[component]
fn OverflowButton(tabs: Vec<OpenTabView>, count: usize, needs_you: bool) -> Element {
    let mut open = use_signal(|| false);
    let mut filter = use_signal(String::new);
    let mut shut = move || {
        open.set(false);
        filter.set(String::new());
        document::eval("document.querySelector('button.wtab-more')?.focus();");
    };
    let needle = filter().to_lowercase();
    let mut rows: Vec<OpenTabView> = tabs
        .into_iter()
        .filter(|tab| needle.is_empty() || tab.title.to_lowercase().contains(&needle))
        .collect();
    // Pinned first, then the ones that need the user; otherwise the strip's order.
    rows.sort_by_key(|tab| (!tab.pinned, tab.state != OpenTabState::NeedsYou));
    let label = if needs_you {
        format!("All {count} tabs, one needs you")
    } else {
        format!("All {count} tabs")
    };
    rsx! {
        div {
            class: "wtab-more-wrap",
            onkeydown: move |event| {
                if open() && event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    shut();
                }
            },
            button {
                class: "wtab-more",
                aria_label: "{label}",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                "data-tip": "All tabs",
                onclick: move |_| {
                    if open() {
                        shut();
                    } else {
                        open.set(true);
                    }
                },
                TabIcon { d: ICON_CHEVRON }
                span { class: "wtab-more-count", "{count}" }
                if needs_you {
                    span { class: "dot wtab-more-dot t-warning", aria_hidden: "true" }
                }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| shut() }
                div { class: "menu wtab-all", role: "dialog", aria_label: "All tabs",
                    input {
                        class: "field wtab-all-filter",
                        r#type: "search",
                        placeholder: "Filter tabs",
                        aria_label: "Filter tabs",
                        value: "{filter}",
                        oninput: move |event| filter.set(event.value()),
                        onmounted: move |event| async move {
                            let _ = event.set_focus(true).await;
                        },
                    }
                    TabRows {
                        rows,
                        closable: count > 1,
                        onpick: move |_| shut(),
                    }
                }
            }
        }
    }
}

/// The rows of a list of tabs (the overflow button's and the narrow window's): each one's icon,
/// title and state dot, the active one highlighted, and a cross while more than one tab is open.
/// Picking a row selects its tab and calls `onpick`; the cross closes the tab and leaves the list.
#[component]
fn TabRows(rows: Vec<OpenTabView>, closable: bool, onpick: EventHandler<()>) -> Element {
    rsx! {
        ul { class: "wtab-all-list", role: "list",
            for tab in rows {
                {
                    let id = tab.id.clone();
                    let close_id = tab.id.clone();
                    let class = if tab.active { "wtab-all-row active" } else { "wtab-all-row" };
                    rsx! {
                        li { key: "{tab.id}", class: "{class}",
                            button {
                                class: "wtab-all-open",
                                aria_current: if tab.active { "page" } else { "false" },
                                aria_label: "{accessible_name(&tab)}",
                                onclick: move |_| {
                                    if !tab.active {
                                        select(&id);
                                    }
                                    onpick.call(());
                                },
                                TabIcon { d: kind_icon(tab.kind) }
                                span { class: "wtab-title", "{tab.title}" }
                                if tab.pinned {
                                    span { class: "wtab-pin-mark", "data-tip": "Pinned",
                                        TabIcon { d: ICON_PIN }
                                    }
                                }
                                if let Some((dot, _)) = state_dot(tab.state) {
                                    span { class: "{dot}", aria_hidden: "true" }
                                }
                            }
                            if closable && !tab.pinned {
                                button {
                                    class: "wtab-close",
                                    aria_label: "Close {tab.title}",
                                    onclick: move |_| close(&close_id),
                                    TabIcon { d: ICON_CLOSE }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The beside pane's Promote and Close (plan 01a29ab9), at the end of its header: Promote shows
/// its tab alone, with its own back and forward; Close closes it and leaves the other pane alone.
/// They sit over the shield of a pane that is not focused, so they act without focusing it first.
///
/// Maximized (⌥⌘E) it also has Show Split, which brings the other pane back.
#[component]
pub(crate) fn PaneActions(id: String, #[props(default)] maximized: bool) -> Element {
    let close_id = id.clone();
    rsx! {
        div { class: "pane-actions", role: "group", aria_label: "This pane",
            if maximized {
                button {
                    r#type: "button",
                    class: "btn pane-restore",
                    "data-slot": "button",
                    "data-tip": "Show both panes ({crate::shortcuts::tab_key_hint(\"\u{2325}E\")})",
                    onclick: move |_| window_tab(WindowTabInput::ToggleMaximize),
                    "Show Split"
                }
            }
            button {
                r#type: "button",
                class: "btn pane-promote",
                "data-slot": "button",
                "data-tip": "Show this tab alone",
                onclick: move |_| window_tab(WindowTabInput::Promote { id: id.clone() }),
                "Promote"
            }
            button {
                r#type: "button",
                class: "btn pane-close",
                "data-slot": "button",
                "data-tip": "Close this tab",
                onclick: move |_| window_tab(WindowTabInput::Close { id: Some(close_id.clone()) }),
                "Close"
            }
        }
    }
}

/// A narrow window's switch between the two tabs of a split (plan 01a2785b): the split is not
/// drawn there, one page is, and this picks which. The focused tab's segment is pressed.
#[component]
pub(crate) fn SplitSwitch(view: OpenTabsView) -> Element {
    let Some(split) = view.split.clone() else {
        return rsx! {};
    };
    rsx! {
        div { class: "split-switch", role: "group", aria_label: "Split view",
            for id in [split.first.clone(), split.second.clone()] {
                {
                    let title = view
                        .tabs
                        .iter()
                        .find(|tab| tab.id == id)
                        .map(|tab| tab.title.clone())
                        .unwrap_or_default();
                    let pressed = id == split.focused;
                    rsx! {
                        button {
                            key: "{id}",
                            class: if pressed { "split-switch-seg pressed" } else { "split-switch-seg" },
                            aria_pressed: "{pressed}",
                            onclick: move |_| {
                                if !pressed {
                                    window_tab(WindowTabInput::FocusPane { id: id.clone() });
                                }
                            },
                            "{title}"
                        }
                    }
                }
            }
        }
    }
}

/// A narrow window's stand-in for the strip (board 06), in the page header: how many tabs are
/// open, with an amber dot when one needs the user. It opens the list of the tabs in their order:
/// a row switches to its tab and shuts the list, its cross closes the tab and keeps the list open,
/// and New tab at the foot opens one on a new thread.
#[component]
pub(crate) fn NarrowTabsButton(view: OpenTabsView) -> Element {
    let mut open = use_signal(|| false);
    let mut shut = move || {
        open.set(false);
        document::eval("document.querySelector('button.wtab-count')?.focus();");
    };
    let count = view.count;
    let label = match (count, view.needs_you) {
        (1, _) => "1 tab".to_owned(),
        (n, false) => format!("{n} tabs"),
        (n, true) => format!("{n} tabs, one needs you"),
    };
    rsx! {
        div {
            class: "wtab-count-wrap",
            onkeydown: move |event| {
                if open() && event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    shut();
                }
            },
            button {
                class: if open() { "wtab-count pressed" } else { "wtab-count" },
                aria_label: "{label}",
                aria_haspopup: "dialog",
                aria_expanded: "{open()}",
                "data-tip": "Tabs",
                onclick: move |_| {
                    if open() {
                        shut();
                    } else {
                        open.set(true);
                    }
                },
                span { class: "wtab-count-num", "{count}" }
                if view.needs_you {
                    span { class: "dot wtab-more-dot t-warning", aria_hidden: "true" }
                }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| shut() }
                div { class: "menu wtab-all wtab-narrow-list", role: "dialog", aria_label: "Tabs",
                    TabRows {
                        rows: view.tabs.clone(),
                        closable: count > 1,
                        onpick: move |_| shut(),
                    }
                    hr {}
                    button {
                        class: "wtab-all-new",
                        onclick: move |_| {
                            window_tab(WindowTabInput::New);
                            shut();
                        },
                        TabIcon { d: ICON_PLUS }
                        span { class: "menu-label", "New tab" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(count: usize, active: usize) -> Vec<OpenTabView> {
        (0..count)
            .map(|at| OpenTabView {
                id: at.to_string(),
                kind: OpenTabKind::Plan,
                title: format!("Tab {at}"),
                state: OpenTabState::None,
                active: at == active,
                pinned: false,
                selected: false,
            })
            .collect()
    }

    #[test]
    fn every_tab_is_drawn_when_they_fit() {
        assert_eq!(shown(&tabs(3, 0), (3, 2)), vec![0, 1, 2]);
        assert_eq!(shown(&tabs(3, 0), (usize::MAX, usize::MAX)), vec![0, 1, 2]);
    }

    #[test]
    fn a_crowded_strip_keeps_room_for_the_overflow_button() {
        assert_eq!(shown(&tabs(6, 1), (4, 3)), vec![0, 1, 2]);
    }

    #[test]
    fn the_active_tab_is_always_drawn() {
        assert_eq!(shown(&tabs(6, 5), (4, 3)), vec![0, 1, 5]);
        assert_eq!(shown(&tabs(6, 5), (1, 1)), vec![5]);
    }
}
