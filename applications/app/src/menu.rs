//! The desktop menu bar: the menus Dioxus gives by default plus a View menu for the text size and
//! a Go menu for history and the commander.
//!
//! Back and Forward carry Cmd+[ and Cmd+] (Ctrl elsewhere), never Cmd+Left / Cmd+Right: a menu key
//! equivalent would take those from text fields, where they move the caret. The page handles
//! them (`ot_ui`'s history module).
//!
//! Dioxus replaces its default menu bar when one is given and does not export the default, so
//! [`menu_bar`] rebuilds the same Window and Edit menus (Edit carries the macOS copy and paste
//! shortcuts, which the terminal's copy and paste use too) and adds a Help menu: the Welcome page
//! and, in debug builds, Dioxus's items, which it handles by id. Window's Close Tab (Cmd+W) closes the focused terminal's tab
//! while a terminal has the keyboard (plan 74423800), else the window's active tab (plan
//! 01a2785b); Close Window moves to Shift+Cmd+W.
//!
//! The Window menu also carries the tab items: New Tab (Cmd+T), Reopen Closed Tab (Shift+Cmd+T),
//! Show Next / Previous Tab (Ctrl+Tab / Ctrl+Shift+Tab) and Move Tab to New Window (no key: the
//! menu is its keyboard route). Those four have accelerators on macOS
//! only, like Open Commander…: off macOS Ctrl+T and Ctrl+Tab belong to a focused terminal's
//! shell, and the page's key handler (`ot_ui`'s shortcuts module) catches them everywhere else.
//!
//! File › New Window (Shift+Cmd+N) opens another window (`windows`, plan 01a2785b). macOS lists
//! the open windows in the Window menu by their titles itself (`set_as_windows_menu_for_nsapp`);
//! elsewhere [`sync_windows`] lists them at the foot of the Window menu, and choosing one brings
//! it forward. Every window's menu handler sees each event and only the front window acts on it.
//! On Windows and Linux each window carries its own copy of the menu bar, so the items kept here
//! to grey out or relabel are kept for every copy.
//!
//! Open Commander… carries Cmd+K on macOS only. Elsewhere Ctrl+K is the shell's kill-line in a
//! focused terminal, and a menu accelerator would take it first: on Linux muda puts accelerators
//! in a GTK accel group on the window, which GTK activates before the focused web view sees the
//! key. The page's key handler opens the commander on Ctrl+K outside a terminal (`ot_ui`'s
//! commander module), so the item needs no accelerator there.

use std::cell::RefCell;

use dioxus::desktop::muda::accelerator::Accelerator;
use dioxus::desktop::muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use ot_ui::{HistoryState, TextScale, TextZoom};

const INCREASE: &str = "ot-text-increase";
const DECREASE: &str = "ot-text-decrease";
const RESET: &str = "ot-text-reset";
const COMMANDER: &str = "ot-open-commander";
const SIDEBAR: &str = "ot-toggle-sidebar";
const WELCOME: &str = "ot-welcome";
const DETAILS: &str = "ot-toggle-session-details";
const TERMINAL: &str = "ot-toggle-terminal";
const NEW_TERMINAL: &str = "ot-new-terminal";
const MAXIMIZE_PANE: &str = "ot-maximize-pane";
const CHANGE_THEME: &str = "ot-change-theme";
const CHANGE_APPEARANCE: &str = "ot-change-appearance";
const CLOSE: &str = "ot-close-window";
const CLOSE_TAB: &str = "ot-close-tab";
const NEW_TAB: &str = "ot-new-tab";
const REOPEN_TAB: &str = "ot-reopen-tab";
const NEXT_TAB: &str = "ot-next-tab";
const PREVIOUS_TAB: &str = "ot-previous-tab";
const NEW_WINDOW: &str = "ot-new-window";
const TAKE_SNAP_SHOT: &str = "ot-take-snapshot";
/// Edit → Paste as Text (Shift+Cmd+V).
#[cfg(target_os = "macos")]
const PASTE_AS_TEXT: &str = "ot-paste-as-text";
const MOVE_TAB: &str = "ot-move-tab-to-new-window";
/// A window's entry in the Window menu (off macOS): this prefix and the window's key.
const SHOW_WINDOW: &str = "ot-show-window-";

/// The tab items' accelerators: on macOS only (see the module docs).
const fn mac_only(accelerator: &'static str) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some(accelerator)
    } else {
        None
    }
}
const BACK: &str = "ot-history-back";

/// Open Commander…'s accelerator: Cmd+K on macOS, none elsewhere (see the module docs).
const COMMANDER_ACCELERATOR: Option<&str> = if cfg!(target_os = "macos") {
    Some("CmdOrCtrl+K")
} else {
    None
};
const FORWARD: &str = "ot-history-forward";

/// The View menu's items, kept so their enabled state can follow the text size. Menus live on
/// the main thread, as does every Dioxus desktop component, so a thread-local is enough.
struct ZoomItems {
    increase: MenuItem,
    decrease: MenuItem,
    reset: MenuItem,
}

/// The Go menu's history items, kept so they grey out when the history has nowhere to go.
struct HistoryItems {
    back: MenuItem,
    forward: MenuItem,
}

/// A Window menu and the window entries [`sync_windows`] put at its foot.
struct WindowList {
    menu: Submenu,
    entries: Vec<MenuItem>,
}

thread_local! {
    static ZOOM_ITEMS: RefCell<Vec<ZoomItems>> = const { RefCell::new(Vec::new()) };
    static HISTORY_ITEMS: RefCell<Vec<HistoryItems>> = const { RefCell::new(Vec::new()) };
    static WINDOW_LISTS: RefCell<Vec<WindowList>> = const { RefCell::new(Vec::new()) };
}

fn item(id: &str, label: &str, accelerator: &str) -> MenuItem {
    optional_item(id, label, Some(accelerator))
}

fn optional_item(id: &str, label: &str, accelerator: Option<&str>) -> MenuItem {
    let accelerator = accelerator.and_then(|key| key.parse::<Accelerator>().ok());
    MenuItem::with_id(id, label, true, accelerator)
}

/// Dioxus's default Window and Edit menus, and File: New Window, and Take SnapShot where the app
/// can capture windows (`snap_shots`).
fn default_menus(snap_shots: bool) -> Result<Menu, dioxus::desktop::muda::Error> {
    let menu = Menu::new();
    let window = Submenu::new("Window", true);
    window.append_items(&[
        &PredefinedMenuItem::fullscreen(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::hide(None),
        &PredefinedMenuItem::hide_others(None),
        &PredefinedMenuItem::show_all(None),
        &PredefinedMenuItem::maximize(None),
        &PredefinedMenuItem::minimize(None),
        &optional_item(NEW_TAB, "New Tab", mac_only("CmdOrCtrl+KeyT")),
        &optional_item(
            REOPEN_TAB,
            "Reopen Closed Tab",
            mac_only("CmdOrCtrl+Shift+KeyT"),
        ),
        &optional_item(NEXT_TAB, "Show Next Tab", mac_only("Ctrl+Tab")),
        &optional_item(
            PREVIOUS_TAB,
            "Show Previous Tab",
            mac_only("Ctrl+Shift+Tab"),
        ),
        &MenuItem::with_id(MOVE_TAB, "Move Tab to New Window", true, None),
        &PredefinedMenuItem::separator(),
        &item(CLOSE_TAB, "Close Tab", "CmdOrCtrl+KeyW"),
        &item(CLOSE, "Close Window", "CmdOrCtrl+Shift+KeyW"),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(None),
    ])?;
    let edit = Submenu::new("Edit", true);
    edit.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        // On macOS only: elsewhere the web view has Ctrl+Shift+V itself.
        #[cfg(target_os = "macos")]
        &item(PASTE_AS_TEXT, "Paste as Text", "CmdOrCtrl+Shift+KeyV"),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::select_all(None),
    ])?;
    let file = Submenu::new("File", true);
    file.append_items(&[&item(NEW_WINDOW, "New Window", "CmdOrCtrl+Shift+KeyN")])?;
    if snap_shots {
        // No key of its own here: the shortcut that works in every app is the setting's.
        file.append_items(&[
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(TAKE_SNAP_SHOT, "Take SnapShot", true, None),
        ])?;
    }
    menu.append_items(&[&window, &file, &edit])?;
    #[cfg(target_os = "macos")]
    window.set_as_windows_menu_for_nsapp();
    WINDOW_LISTS.with(|lists| {
        lists.borrow_mut().push(WindowList {
            menu: window,
            entries: Vec::new(),
        });
    });
    Ok(menu)
}

/// The Help menu: the Welcome page, and in debug builds Dioxus's own items, whose ids it handles
/// itself.
fn help_menu() -> Result<Submenu, dioxus::desktop::muda::Error> {
    let help = Submenu::new("Help", true);
    help.append_items(&[&MenuItem::with_id(
        WELCOME,
        "Welcome to OpenThrottle",
        true,
        None,
    )])?;
    if cfg!(debug_assertions) {
        help.append_items(&[
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(
                "dioxus-toggle-dev-tools",
                "Toggle Developer Tools",
                true,
                None,
            ),
            &MenuItem::with_id(
                "dioxus-float-top",
                "Float on Top (dev mode only)",
                true,
                None,
            ),
        ])?;
    }
    #[cfg(target_os = "macos")]
    help.set_as_help_menu_for_nsapp();
    Ok(help)
}

/// The menu bar: Window, File (New Window, Take SnapShot), Edit, View (Toggle Sidebar, Toggle Session Details, Toggle Terminal, New
/// Terminal, Maximize Beside Pane, Change Theme…, Change Appearance, Increase / Decrease / Actual Size), Go (Back / Forward / Open Commander…), and Help
/// (Welcome; Dioxus's items in debug builds).
pub(crate) fn menu_bar(snap_shots: bool) -> Menu {
    let menu = default_menus(snap_shots).unwrap_or_else(|err| {
        eprintln!("ot-app: cannot build the default menus: {err}");
        Menu::new()
    });
    let increase = item(INCREASE, "Increase Text Size", "CmdOrCtrl+Equal");
    let decrease = item(DECREASE, "Decrease Text Size", "CmdOrCtrl+Minus");
    let reset = item(RESET, "Actual Size", "CmdOrCtrl+Digit0");
    let sidebar = item(SIDEBAR, "Toggle Sidebar", "CmdOrCtrl+KeyB");
    let details = item(DETAILS, "Toggle Session Details", "CmdOrCtrl+KeyI");
    let terminal = item(TERMINAL, "Toggle Terminal", "CmdOrCtrl+KeyJ");
    let new_terminal = item(NEW_TERMINAL, "New Terminal", "Ctrl+Shift+Backquote");
    // On macOS only, like the tab items: off macOS the page's key handler takes Ctrl+Alt+E.
    let maximize = optional_item(
        MAXIMIZE_PANE,
        "Maximize Beside Pane",
        mac_only("CmdOrCtrl+Alt+KeyE"),
    );
    // On macOS only, for the same reason: AltGr there is Ctrl+Alt, and must still type.
    let theme = optional_item(
        CHANGE_THEME,
        "Change Theme…",
        mac_only("CmdOrCtrl+Alt+KeyA"),
    );
    let appearance = optional_item(
        CHANGE_APPEARANCE,
        "Change Appearance",
        mac_only("CmdOrCtrl+Alt+Shift+KeyA"),
    );
    let view = Submenu::new("View", true);
    if let Err(err) = view.append_items(&[
        &sidebar,
        &details,
        &terminal,
        &new_terminal,
        &PredefinedMenuItem::separator(),
        &maximize,
        &PredefinedMenuItem::separator(),
        &theme,
        &appearance,
        &PredefinedMenuItem::separator(),
        &increase,
        &decrease,
        &reset,
    ]) {
        eprintln!("ot-app: cannot build the View menu: {err}");
    } else if let Err(err) = menu.append(&view) {
        eprintln!("ot-app: cannot add the View menu: {err}");
    }
    let back = item(BACK, "Back", "CmdOrCtrl+BracketLeft");
    let forward = item(FORWARD, "Forward", "CmdOrCtrl+BracketRight");
    // Nothing to go back or forward to until the first navigation.
    back.set_enabled(false);
    forward.set_enabled(false);
    let commander = optional_item(COMMANDER, "Open Commander…", COMMANDER_ACCELERATOR);
    let go = Submenu::new("Go", true);
    if let Err(err) = go.append_items(&[
        &back,
        &forward,
        &PredefinedMenuItem::separator(),
        &commander,
    ]) {
        eprintln!("ot-app: cannot build the Go menu: {err}");
    } else if let Err(err) = menu.append(&go) {
        eprintln!("ot-app: cannot add the Go menu: {err}");
    }
    match help_menu() {
        Ok(help) => {
            if let Err(err) = menu.append(&help) {
                eprintln!("ot-app: cannot add the Help menu: {err}");
            }
        }
        Err(err) => eprintln!("ot-app: cannot build the Help menu: {err}"),
    }
    ZOOM_ITEMS.with(|items| {
        items.borrow_mut().push(ZoomItems {
            increase,
            decrease,
            reset,
        });
    });
    HISTORY_ITEMS.with(|items| items.borrow_mut().push(HistoryItems { back, forward }));
    menu
}

/// Windows: the menu keys the page's own handler (`ot_ui`'s shortcuts module) does not have, as the id
/// of their item. A menu's accelerators need a message loop that asks for them, and the page's webview
/// has the keyboard in a process of its own. Ctrl+[ and Ctrl+] stay a focused terminal's.
#[cfg(windows)]
const PAGE_KEYS: &str = r"
const KEYS = { Equal: 'ot-text-increase', NumpadAdd: 'ot-text-increase', Minus: 'ot-text-decrease',
  NumpadSubtract: 'ot-text-decrease', Digit0: 'ot-text-reset', Numpad0: 'ot-text-reset' };
const HISTORY = { BracketLeft: 'ot-history-back', BracketRight: 'ot-history-forward' };
const SHIFTED = { KeyN: 'ot-new-window', KeyW: 'ot-close-window', Equal: 'ot-text-increase' };
window.addEventListener('keydown', (event) => {
  if (!event.ctrlKey || event.altKey || event.metaKey || event.defaultPrevented) return;
  const active = document.activeElement;
  const terminal = !!(active && active.closest && active.closest('.term-host'));
  const item = event.shiftKey ? SHIFTED[event.code]
    : KEYS[event.code] || (terminal ? undefined : HISTORY[event.code]);
  if (!item) return;
  event.preventDefault();
  event.stopPropagation();
  const held = event.repeat && !item.startsWith('ot-text');
  if (!held) dioxus.send(item);
}, true);
await new Promise(() => {});
";

/// Hand `on_menu` each of [`PAGE_KEYS`] as the menu event its item would send.
#[cfg(windows)]
pub(crate) fn use_page_keys(mut on_menu: impl FnMut(&MenuEvent) + 'static) {
    use dioxus::prelude::{document, spawn, use_hook};
    use_hook(move || {
        spawn(async move {
            let mut keys = document::eval(PAGE_KEYS);
            while let Ok(id) = keys.recv::<String>().await {
                on_menu(&MenuEvent { id: id.into() });
            }
        });
    });
}

/// Whether a menu event is File → New Window.
pub(crate) fn is_new_window(event: &MenuEvent) -> bool {
    event.id().as_ref() == NEW_WINDOW
}

/// The window a Window menu entry names, if the event is one (off macOS).
pub(crate) fn window_for(event: &MenuEvent) -> Option<u64> {
    event.id().as_ref().strip_prefix(SHOW_WINDOW)?.parse().ok()
}

/// List the open windows, by key and title, at the foot of every Window menu (off macOS, where
/// the system does not). Nothing on macOS, which lists them itself.
pub(crate) fn sync_windows(windows: &[(u64, String)]) {
    if cfg!(target_os = "macos") {
        return;
    }
    WINDOW_LISTS.with(|lists| {
        for list in lists.borrow_mut().iter_mut() {
            for entry in list.entries.drain(..) {
                let _ = list.menu.remove(&entry);
            }
            if windows.len() < 2 {
                continue;
            }
            for (key, title) in windows {
                let entry = MenuItem::with_id(format!("{SHOW_WINDOW}{key}"), title, true, None);
                if list.menu.append(&entry).is_ok() {
                    list.entries.push(entry);
                }
            }
        }
    });
}

/// The text-size step a menu event asks for, if it is one of ours.
pub(crate) fn zoom_for(event: &MenuEvent) -> Option<TextZoom> {
    match event.id().as_ref() {
        INCREASE => Some(TextZoom::Increase),
        DECREASE => Some(TextZoom::Decrease),
        RESET => Some(TextZoom::Reset),
        _ => None,
    }
}

/// Whether a menu event is Help → Welcome to OpenThrottle.
pub(crate) fn is_welcome(event: &MenuEvent) -> bool {
    event.id().as_ref() == WELCOME
}

/// Whether a menu event is View → Toggle Sidebar.
pub(crate) fn is_sidebar(event: &MenuEvent) -> bool {
    event.id().as_ref() == SIDEBAR
}

/// Whether a menu event is View → Toggle Session Details.
pub(crate) fn is_session_details(event: &MenuEvent) -> bool {
    event.id().as_ref() == DETAILS
}

/// Whether a menu event is View → Toggle Terminal.
pub(crate) fn is_terminal(event: &MenuEvent) -> bool {
    event.id().as_ref() == TERMINAL
}

/// Whether a menu event is View → New Terminal.
pub(crate) fn is_new_terminal(event: &MenuEvent) -> bool {
    event.id().as_ref() == NEW_TERMINAL
}

/// Whether a menu event is Window → Close Window (Shift+Cmd+W).
pub(crate) fn is_close(event: &MenuEvent) -> bool {
    event.id().as_ref() == CLOSE
}

/// Whether a menu event is Window → Close Tab (Cmd+W).
pub(crate) fn is_close_tab(event: &MenuEvent) -> bool {
    event.id().as_ref() == CLOSE_TAB
}

/// The window-tab, SnapShot or theme action a Window, File or View menu event asks for, if it is one (Close Tab
/// aside).
pub(crate) fn tab_action(event: &MenuEvent) -> Option<fn()> {
    match event.id().as_ref() {
        NEW_TAB => Some(new_tab),
        REOPEN_TAB => Some(ot_ui::reopen_window_tab),
        NEXT_TAB => Some(ot_ui::next_window_tab),
        PREVIOUS_TAB => Some(ot_ui::previous_window_tab),
        MOVE_TAB => Some(move_tab_to_new_window),
        #[cfg(target_os = "macos")]
        PASTE_AS_TEXT => Some(paste_as_text),
        TAKE_SNAP_SHOT => Some(ot_ui::take_snap_shot),
        CHANGE_THEME => Some(ot_ui::change_theme),
        CHANGE_APPEARANCE => Some(ot_ui::change_appearance),
        MAXIMIZE_PANE => Some(ot_ui::toggle_maximized_pane),
        _ => None,
    }
}

/// Edit → Paste as Text: an ordinary paste, marked for the composer's page script, which then leaves
/// keys, links and long texts in it as text.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)] // AppKit's standard paste action.
fn paste_as_text() {
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::NSApplication;

    // Straight to the page, so that it is there before the paste is.
    let marked = dioxus::desktop::window()
        .webview
        .evaluate_script("window.otPlainPaste = Date.now();");
    if let Err(err) = marked {
        eprintln!("ot-app: cannot paste as text: {err}");
        return;
    }
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    // SAFETY: `paste:` is the standard action, sent to whatever has the keyboard with no sender.
    unsafe { NSApplication::sharedApplication(main).sendAction_to_from(sel!(paste:), None, None) };
}

/// File → New Tab (Cmd+T): a tab in the thread's Browser pane while the keyboard is in it, else a
/// window tab.
fn new_tab() {
    dioxus::prelude::spawn(async {
        if ot_ui::browser_pane_has_focus().await {
            ot_ui::new_browser_tab();
        } else {
            ot_ui::new_window_tab();
        }
    });
}

/// Window → Move Tab to New Window: the front window's active tab, with its back and forward.
fn move_tab_to_new_window() {
    ot_ui::move_tab_to_new_window();
}

/// Whether a menu event is Go → Open Commander….
pub(crate) fn is_commander(event: &MenuEvent) -> bool {
    event.id().as_ref() == COMMANDER
}

/// Which way a Go menu event moves through the history, if it is Back (`false` for Forward).
pub(crate) fn history_for(event: &MenuEvent) -> Option<bool> {
    match event.id().as_ref() {
        BACK => Some(true),
        FORWARD => Some(false),
        _ => None,
    }
}

/// Enable Back and Forward only when the history has somewhere to go.
pub(crate) fn sync_history(state: HistoryState) {
    HISTORY_ITEMS.with(|items| {
        for items in items.borrow().iter() {
            items.back.set_enabled(state.can_go_back);
            items.forward.set_enabled(state.can_go_forward);
        }
    });
}

/// Enable each View item only when it would change something.
pub(crate) fn sync_items(scale: TextScale) {
    ZOOM_ITEMS.with(|items| {
        for items in items.borrow().iter() {
            items.increase.set_enabled(scale.can_increase());
            items.decrease.set_enabled(scale.can_decrease());
            items.reset.set_enabled(!scale.is_default());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_accelerator_parses() {
        for accelerator in [
            "CmdOrCtrl+Equal",
            "CmdOrCtrl+Minus",
            "CmdOrCtrl+Digit0",
            "CmdOrCtrl+BracketLeft",
            "CmdOrCtrl+BracketRight",
            "CmdOrCtrl+KeyB",
            "CmdOrCtrl+KeyI",
            "CmdOrCtrl+KeyJ",
            "CmdOrCtrl+KeyW",
            "CmdOrCtrl+Shift+KeyW",
            "CmdOrCtrl+Shift+KeyN",
            "CmdOrCtrl+KeyT",
            "CmdOrCtrl+Shift+KeyT",
            "Ctrl+Tab",
            "Ctrl+Shift+Tab",
            "Ctrl+Shift+Backquote",
            "CmdOrCtrl+Alt+KeyE",
            "CmdOrCtrl+Alt+KeyA",
            "CmdOrCtrl+Alt+Shift+KeyA",
        ]
        .into_iter()
        .chain(COMMANDER_ACCELERATOR)
        {
            assert!(
                accelerator.parse::<Accelerator>().is_ok(),
                "{accelerator} does not parse"
            );
        }
    }

    #[test]
    fn a_window_entry_names_its_window() {
        let event = MenuEvent {
            id: format!("{SHOW_WINDOW}3").into(),
        };
        assert_eq!(window_for(&event), Some(3));
        let other = MenuEvent {
            id: NEW_WINDOW.into(),
        };
        assert_eq!(window_for(&other), None);
        assert!(is_new_window(&other));
    }

    /// Off macOS, Ctrl+K stays with a focused terminal's shell: the menu must not bind it.
    #[test]
    fn commander_accelerator_is_mac_only() {
        if cfg!(target_os = "macos") {
            assert_eq!(COMMANDER_ACCELERATOR, Some("CmdOrCtrl+K"));
        } else {
            assert_eq!(COMMANDER_ACCELERATOR, None);
        }
    }
}
