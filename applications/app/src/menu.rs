//! The desktop menu bar: the menus Dioxus gives by default plus a View menu for the text size and
//! a Go menu for the commander.
//!
//! Dioxus replaces its default menu bar when one is given and does not export the default, so
//! [`menu_bar`] rebuilds the same Window and Edit menus (Edit carries the macOS copy and paste
//! shortcuts) and, in debug builds, the Help menu whose items Dioxus handles by id.

use std::cell::RefCell;

use dioxus::desktop::muda::accelerator::Accelerator;
use dioxus::desktop::muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use ot_ui::{TextScale, TextZoom};

const INCREASE: &str = "ot-text-increase";
const DECREASE: &str = "ot-text-decrease";
const RESET: &str = "ot-text-reset";
const COMMANDER: &str = "ot-open-commander";

/// The View menu's items, kept so their enabled state can follow the text size. Menus live on
/// the main thread, as does every Dioxus desktop component, so a thread-local is enough.
struct ZoomItems {
    increase: MenuItem,
    decrease: MenuItem,
    reset: MenuItem,
}

thread_local! {
    static ZOOM_ITEMS: RefCell<Option<ZoomItems>> = const { RefCell::new(None) };
}

fn item(id: &str, label: &str, accelerator: &str) -> MenuItem {
    MenuItem::with_id(id, label, true, accelerator.parse::<Accelerator>().ok())
}

/// Dioxus's default Window and Edit menus.
fn default_menus() -> Result<Menu, dioxus::desktop::muda::Error> {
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
        &PredefinedMenuItem::close_window(None),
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
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::select_all(None),
    ])?;
    menu.append_items(&[&window, &edit])?;
    #[cfg(target_os = "macos")]
    window.set_as_windows_menu_for_nsapp();
    Ok(menu)
}

/// Dioxus's debug-only Help menu; it handles these ids itself.
fn debug_help_menu() -> Result<Submenu, dioxus::desktop::muda::Error> {
    let help = Submenu::new("Help", true);
    help.append_items(&[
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
    #[cfg(target_os = "macos")]
    help.set_as_help_menu_for_nsapp();
    Ok(help)
}

/// The menu bar: Window, Edit, View (Increase / Decrease / Actual Size), and Help in debug builds.
pub(crate) fn menu_bar() -> Menu {
    let menu = default_menus().unwrap_or_else(|err| {
        eprintln!("ot-app: cannot build the default menus: {err}");
        Menu::new()
    });
    let increase = item(INCREASE, "Increase Text Size", "CmdOrCtrl+Equal");
    let decrease = item(DECREASE, "Decrease Text Size", "CmdOrCtrl+Minus");
    let reset = item(RESET, "Actual Size", "CmdOrCtrl+Digit0");
    let view = Submenu::new("View", true);
    if let Err(err) = view.append_items(&[&increase, &decrease, &reset]) {
        eprintln!("ot-app: cannot build the View menu: {err}");
    } else if let Err(err) = menu.append(&view) {
        eprintln!("ot-app: cannot add the View menu: {err}");
    }
    let commander = item(COMMANDER, "Open Commander…", "CmdOrCtrl+K");
    let go = Submenu::new("Go", true);
    if let Err(err) = go.append_items(&[&commander]) {
        eprintln!("ot-app: cannot build the Go menu: {err}");
    } else if let Err(err) = menu.append(&go) {
        eprintln!("ot-app: cannot add the Go menu: {err}");
    }
    if cfg!(debug_assertions) {
        match debug_help_menu() {
            Ok(help) => {
                if let Err(err) = menu.append(&help) {
                    eprintln!("ot-app: cannot add the Help menu: {err}");
                }
            }
            Err(err) => eprintln!("ot-app: cannot build the Help menu: {err}"),
        }
    }
    ZOOM_ITEMS.with(|items| {
        *items.borrow_mut() = Some(ZoomItems {
            increase,
            decrease,
            reset,
        });
    });
    menu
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

/// Whether a menu event is Go → Open Commander….
pub(crate) fn is_commander(event: &MenuEvent) -> bool {
    event.id().as_ref() == COMMANDER
}

/// Enable each View item only when it would change something.
pub(crate) fn sync_items(scale: TextScale) {
    ZOOM_ITEMS.with(|items| {
        if let Some(items) = items.borrow().as_ref() {
            items.increase.set_enabled(scale.can_increase());
            items.decrease.set_enabled(scale.can_decrease());
            items.reset.set_enabled(!scale.is_default());
        }
    });
}
