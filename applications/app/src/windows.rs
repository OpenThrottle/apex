//! Several windows (plan 01a2785b): New Window (⇧⌘N) opens another, with its own app (its own
//! app-core driver and connection to the daemon, `ot_ui::App`), its own tabs and its own sidebar.
//! It starts with one tab on the route the front window's active tab is on. Open in New Window
//! (⇧⌘-click, a row menu, ⇧⌘↵ in the commander) opens one the same way, on what it names.
//!
//! The first window is the primary: it carries the status item, and on macOS closing it hides it,
//! as closing the one window did before, so the app stays in the menu bar. Every other window
//! closes for good. Off macOS the primary hides while another window is open and closes (ending
//! the app) once none is: closing the last window quits there, as before.
//!
//! The windows are kept in the order they were last used. Menu commands and shortcuts act on the
//! front one only: every window's menu handler sees each menu event (muda's events are not tied
//! to a window), and all but the front one's ignore it. "Open OpenThrottle" (the status item, a
//! Dock click with no window showing) focuses the window used last, and shows the hidden primary
//! only when no window is open.
//!
//! The windows come back at launch (`restore`): each one's tabs, sidebar, place and size, and
//! the one used last in front. A window saved on a display that is gone opens on the main one,
//! fully on screen. Each window reports its place as it moves and resizes, and whether it is
//! shown, to the app's window group, which keeps the file (`ot_app_core::window_group`).
//!
//! Everything here runs on the main thread, as every Dioxus desktop component does, so
//! thread-locals are enough.

use std::cell::{Cell, RefCell};
use std::rc::Weak;

use dioxus::desktop::{DesktopService, LogicalSize, WindowCloseBehaviour};
use dioxus::prelude::*;
use ot_ui::{AppWindow, Launch, SavedFrame, SavedTab, SavedWindow, SavedWindows, WindowState};

use crate::Boot;

/// The primary window's key.
pub(crate) const PRIMARY: u64 = 0;

/// The offset of a new window from the front one, in points, so it does not sit exactly on it.
const CASCADE: f64 = 28.0;

struct Entry {
    key: u64,
    window: Weak<DesktopService>,
    state: WindowState,
}

impl Entry {
    fn is_open(&self) -> bool {
        self.window
            .upgrade()
            .is_some_and(|window| window.is_visible())
    }
}

thread_local! {
    /// The open windows, the one used last at the end.
    static WINDOWS: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    /// The key the next window takes.
    static NEXT_KEY: Cell<u64> = const { Cell::new(PRIMARY + 1) };
    /// What a new window launches with: the primary's launch (its paired source, once paired),
    /// without the start intents, script and flags meant for the first window only.
    static BASE: RefCell<Option<Launch>> = const { RefCell::new(None) };
    /// The windows to bring back once the primary is up (`restore`), until it is.
    static RESTORE: RefCell<Option<Restore>> = const { RefCell::new(None) };
    /// The window to bring to the front once the restored windows are all up, and how many are
    /// still to come.
    static FOCUS_WHEN_UP: Cell<Option<(u64, usize)>> = const { Cell::new(None) };
}

/// The windows of the last launch, still to be brought back.
struct Restore {
    /// The primary's place: it opened there (`main`), and moves fully on screen once up.
    primary: Option<SavedFrame>,
    /// The other windows, in the order they opened.
    others: Vec<SavedWindow>,
    /// Which window was used last: 0 the primary, `n` the nth of `others`.
    last_used: usize,
}

/// Bring back `saved`'s windows: the primary takes the first (`main` opens it there and on its
/// tabs), and the others open once it is up, the one used last in front. Call before launch.
pub(crate) fn restore(saved: &SavedWindows) {
    let Some(first) = saved.windows.first() else {
        return;
    };
    // A maximized window reports no place of its own until un-zoomed: keep the saved one.
    ot_ui::window_group().set_place(PRIMARY, first.frame, first.maximized);
    let restore = Restore {
        primary: first.frame,
        others: saved.windows[1..].to_vec(),
        last_used: saved.last_used.min(saved.windows.len() - 1),
    };
    RESTORE.with(|slot| *slot.borrow_mut() = Some(restore));
}

/// The primary is up: move it fully on screen if its display is gone, and open the other
/// restored windows, the one used last in front once they are all up.
fn restore_others() {
    let Some(restore) = RESTORE.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    if let (Some(frame), Some(primary)) = (restore.primary, window_of(PRIMARY)) {
        let fitted = frame.fit(&displays(&primary));
        if fitted != frame {
            let maximized = primary.is_maximized();
            if maximized {
                primary.set_maximized(false);
            }
            place(&primary, fitted);
            if maximized {
                primary.set_maximized(true);
            }
            ot_ui::window_group().set_place(PRIMARY, Some(fitted), maximized);
        }
    }
    let mut keys = vec![PRIMARY];
    for window in restore.others {
        let place = Some((window.frame, window.maximized));
        keys.extend(open_window(window, place, None));
    }
    let front = keys.get(restore.last_used).copied().unwrap_or(PRIMARY);
    match keys.len() - 1 {
        0 => {}
        coming => FOCUS_WHEN_UP.with(|slot| slot.set(Some((front, coming)))),
    }
}

/// A restored window is up: once the last one is, the one used last comes to the front.
fn restored_window_up() {
    let Some((front, coming)) = FOCUS_WHEN_UP.with(Cell::get) else {
        return;
    };
    if coming > 1 {
        FOCUS_WHEN_UP.with(|slot| slot.set(Some((front, coming - 1))));
        return;
    }
    FOCUS_WHEN_UP.with(|slot| slot.set(None));
    show(front);
}

/// Every display's bounds in points, the main display first.
fn displays(window: &DesktopService) -> Vec<SavedFrame> {
    let main = window.primary_monitor();
    let mut monitors: Vec<_> = window.available_monitors().collect();
    monitors.sort_by_key(|monitor| Some(monitor) != main.as_ref());
    monitors
        .into_iter()
        .map(|monitor| {
            let scale = monitor.scale_factor();
            let at = monitor.position().to_logical::<f64>(scale);
            let size = monitor.size().to_logical::<f64>(scale);
            frame(at.x, at.y, size.width, size.height)
        })
        .collect()
}

/// A frame from points, rounded.
fn frame(x: f64, y: f64, width: f64, height: f64) -> SavedFrame {
    SavedFrame {
        x: x.round() as i32,
        y: y.round() as i32,
        width: width.round().max(1.0) as u32,
        height: height.round().max(1.0) as u32,
    }
}

/// Where `window` is, in points, as a window builder's `with_position` takes it: its content's
/// top left on macOS (where tao builds the window from its content rect), its outer frame's
/// elsewhere. Read any other way, a window saved and restored would creep by its title bar.
fn position_of(window: &DesktopService) -> Option<dioxus::desktop::LogicalPosition<f64>> {
    let scale = window.scale_factor();
    let at = if cfg!(target_os = "macos") {
        window.inner_position()
    } else {
        window.outer_position()
    };
    Some(at.ok()?.to_logical(scale))
}

/// Where `window` is and its size, in points.
pub(crate) fn frame_of(window: &DesktopService) -> Option<SavedFrame> {
    let scale = window.scale_factor();
    let at = position_of(window)?;
    let size = window.inner_size().to_logical::<f64>(scale);
    Some(frame(at.x, at.y, size.width, size.height))
}

/// Move and size `window` to `frame`.
fn place(window: &DesktopService, frame: SavedFrame) {
    // Only the outer frame can be moved: offset by where the position is read from.
    let scale = window.scale_factor();
    let outer = window
        .outer_position()
        .map(|at| at.to_logical::<f64>(scale));
    let (dx, dy) = match (position_of(window), outer) {
        (Some(at), Ok(outer)) => (at.x - outer.x, at.y - outer.y),
        _ => (0.0, 0.0),
    };
    window.set_outer_position(dioxus::desktop::LogicalPosition::new(
        f64::from(frame.x) - dx,
        f64::from(frame.y) - dy,
    ));
    window.set_inner_size(LogicalSize::new(
        f64::from(frame.width),
        f64::from(frame.height),
    ));
}

/// `key`'s window moved or was resized: tell the window group, which keeps its place. A
/// maximized window keeps the place it had before, to un-zoom to; a minimized one is not placed.
pub(crate) fn moved(key: u64) {
    let Some(window) = window_of(key) else {
        return;
    };
    if window.is_minimized() {
        return;
    }
    let maximized = window.is_maximized();
    let frame = if maximized { None } else { frame_of(&window) };
    ot_ui::window_group().set_place(key, frame, maximized);
}

/// `key`'s window is closing (hidden, for the primary on macOS): it is not brought back at
/// launch while another window is open.
pub(crate) fn closing(key: u64) {
    ot_ui::window_group().set_shown(key, false);
}

/// Remember what the primary window launched its app with, for New Window.
pub(crate) fn set_base_launch(launch: &Launch) {
    let base = Launch {
        start_intents: Vec::new(),
        start_intent_delay: std::time::Duration::ZERO,
        changes_open: false,
        script: None,
        start_window: None,
        ..launch.clone()
    };
    BASE.with(|slot| *slot.borrow_mut() = Some(base));
}

/// Put the calling window (`key`) on the list for as long as the calling component lives, with
/// its app's [`WindowState`], kept current. Call in the window's root, above `ot_ui::App`.
pub(crate) fn use_window(key: u64) {
    use_context_provider(|| AppWindow(key));
    let state = ot_ui::use_window_state();
    use_hook(|| {
        let window = std::rc::Rc::downgrade(&dioxus::desktop::window());
        WINDOWS.with(|windows| {
            windows.borrow_mut().push(Entry {
                key,
                window,
                state: WindowState::default(),
            });
        });
        // A new window comes up in front.
        focused(key);
        moved(key);
        sync_close_behaviour();
        if key == PRIMARY {
            // Once its first render is done: the base launch is known by then.
            spawn(async { restore_others() });
        } else {
            restored_window_up();
        }
    });
    use_effect(move || {
        let now = state.read().clone();
        WINDOWS.with(|windows| {
            if let Some(entry) = windows.borrow_mut().iter_mut().find(|e| e.key == key) {
                entry.state = now;
            }
        });
        crate::menu::sync_windows(&titles());
    });
    use_drop(move || closed(key));
}

/// `key`'s window closed: off the list, and off macOS a hidden primary left alone closes too.
fn closed(key: u64) {
    WINDOWS.with(|windows| windows.borrow_mut().retain(|e| e.key != key));
    crate::menu::sync_windows(&titles());
    if key == PRIMARY {
        return;
    }
    if let Some(front) = last_used() {
        ot_ui::set_front_window(AppWindow(front));
    }
    if cfg!(not(target_os = "macos")) && only_primary_left() {
        let primary = window_of(PRIMARY);
        if let Some(primary) = primary.filter(|w| !w.is_visible()) {
            primary.set_close_behavior(WindowCloseBehaviour::WindowCloses);
            primary.close();
        }
    }
    sync_close_behaviour();
}

fn only_primary_left() -> bool {
    WINDOWS.with(|windows| windows.borrow().iter().all(|e| e.key == PRIMARY))
}

/// Off macOS the primary hides while another window is open, so closing it does not end the app
/// under them; with none it closes, which ends the app. On macOS it always hides (`main`).
fn sync_close_behaviour() {
    if cfg!(target_os = "macos") {
        return;
    }
    if let Some(primary) = window_of(PRIMARY) {
        primary.set_close_behavior(if only_primary_left() {
            WindowCloseBehaviour::WindowCloses
        } else {
            WindowCloseBehaviour::WindowHides
        });
    }
}

/// `key`'s window came to the front: it is the one used last, and menus act on it.
pub(crate) fn focused(key: u64) {
    ot_ui::window_group().set_shown(key, true);
    WINDOWS.with(|windows| {
        let mut windows = windows.borrow_mut();
        if let Some(at) = windows.iter().position(|e| e.key == key) {
            let entry = windows.remove(at);
            windows.push(entry);
        }
    });
    ot_ui::set_front_window(AppWindow(key));
}

/// Whether `key`'s window is the one in front, which menu commands act on.
pub(crate) fn is_front(key: u64) -> bool {
    last_used() == Some(key)
}

/// The window used last.
fn last_used() -> Option<u64> {
    WINDOWS.with(|windows| windows.borrow().last().map(|e| e.key))
}

pub(crate) fn window_of(key: u64) -> Option<std::rc::Rc<DesktopService>> {
    WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .find(|e| e.key == key)
            .and_then(|e| e.window.upgrade())
    })
}

/// The front window, for a dialog to sit on.
#[cfg(any(target_os = "macos", windows))] // Only their tray has a dialog.
pub(crate) fn front_window() -> Option<std::rc::Rc<DesktopService>> {
    last_used().and_then(window_of)
}

/// Every window's key and title, in the order they opened, for the Window menu.
fn titles() -> Vec<(u64, String)> {
    let mut titles: Vec<(u64, String)> = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .filter(|e| e.is_open())
            .map(|e| (e.key, e.state.title.clone()))
            .collect()
    });
    titles.sort_by_key(|(key, _)| *key);
    titles
}

/// Bring `key`'s window forward: shown, restored and focused, and in front for the menus at once
/// (the OS says it is focused a moment later).
pub(crate) fn show(key: u64) {
    if let Some(window) = window_of(key) {
        window.set_visible(true);
        window.set_minimized(false);
        window.set_focus();
        focused(key);
    }
}

/// The window used last that is still open: the one a capture goes to.
pub(crate) fn last_open() -> Option<u64> {
    WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .rev()
            .find(|e| e.is_open())
            .map(|e| e.key)
    })
}

/// "Open OpenThrottle": focus the window used last that is still open, or bring back the hidden
/// primary when none is. Never makes another window.
pub(crate) fn show_last_used() {
    show(last_open().unwrap_or(PRIMARY));
}

/// ⌘W with no terminal in the way: the front window's active tab, or the window itself when it
/// is on its last tab (hidden, for the primary on macOS).
pub(crate) fn close_tab_or_window(key: u64) {
    let tabs = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .find(|e| e.key == key)
            .map_or(0, |e| e.state.tabs)
    });
    if tabs > 1 {
        ot_ui::close_window_tab();
    } else if let Some(window) = window_of(key) {
        window.close();
    }
}

/// New Window: another window, with its own app, starting with one tab on the route the front
/// window's active tab is on, a little below and right of it at its size. Does nothing until the
/// primary's app has started (a pairing screen still up).
pub(crate) fn open_new_window() {
    let active_tab = last_used().and_then(|front| ot_ui::window_active_tab(AppWindow(front)));
    open_window_on_tab(active_tab);
}

/// Open in New Window, Move Tab to New Window, a tab dragged out: another window, as New Window
/// opens one, starting with one tab on `tab` (its back and forward too, when it moved), with its
/// top left at `at` (a drop point on the desktop, in points) or cascaded from the front window.
pub(crate) fn open_window_on(tab: SavedTab, at: Option<(i32, i32)>) {
    let start = SavedWindow {
        tabs: vec![tab],
        ..SavedWindow::default()
    };
    let _ = open_window(start, None, at);
}

/// Another window on `tab` (none: the app's first tab), cascaded from the front one.
fn open_window_on_tab(tab: Option<SavedTab>) {
    let start = SavedWindow {
        tabs: tab.into_iter().collect(),
        ..SavedWindow::default()
    };
    let _ = open_window(start, None, None);
}

/// Close `key`'s window: its last tab moved to another window (hidden, for the primary on
/// macOS, which has already put a fresh tab in its place).
pub(crate) fn close(key: u64) {
    if let Some(window) = window_of(key) {
        closing(key);
        window.close();
    }
}

/// Another window, with its own app, on `start`'s tabs and sidebar: at `restored`'s place (moved
/// fully on screen) and maximized as it says, or, with none, at the front window's size with its
/// top left at `at` (kept on screen), else cascaded from it. Its key; `None` until the primary's
/// app has started (a pairing screen still up).
fn open_window(
    start: SavedWindow,
    restored: Option<(Option<SavedFrame>, bool)>,
    at: Option<(i32, i32)>,
) -> Option<u64> {
    let base = BASE.with(|slot| slot.borrow().clone())?;
    let front = last_used();
    let key = NEXT_KEY.with(|next| {
        let key = next.get();
        next.set(key + 1);
        key
    });
    let launch = Launch {
        start_window: Some(start),
        ..base
    };
    let dom = VirtualDom::new(crate::Root).with_root_context(Boot {
        launch,
        pair: false,
        window: key,
    });
    let mut builder = dioxus::desktop::WindowBuilder::new().with_title("OpenThrottle");
    let (width, height) = crate::RESTORED_WINDOW_SIZE;
    let mut size = LogicalSize::new(width, height);
    if let Some((frame, maximized)) = restored {
        let primary = window_of(PRIMARY).unwrap_or_else(dioxus::desktop::window);
        let frame = frame.map(|frame| frame.fit(&displays(&primary)));
        ot_ui::window_group().set_place(key, frame, maximized);
        if let Some(frame) = frame {
            size = LogicalSize::new(f64::from(frame.width), f64::from(frame.height));
            builder = builder.with_position(dioxus::desktop::LogicalPosition::new(
                f64::from(frame.x),
                f64::from(frame.y),
            ));
        }
        builder = builder.with_maximized(maximized);
    } else if let Some(window) = front.and_then(window_of) {
        let scale = window.scale_factor();
        if !window.is_maximized() {
            size = window.inner_size().to_logical(scale);
        }
        let point = match (at, position_of(&window)) {
            (Some((x, y)), _) => Some((f64::from(x), f64::from(y))),
            (None, Some(at)) => Some((at.x + CASCADE, at.y + CASCADE)),
            (None, None) => None,
        };
        if let Some((x, y)) = point {
            // Kept on screen: a tab dropped by a display's edge still makes a window there.
            let placed = frame(x, y, size.width, size.height).fit(&displays(&window));
            builder = builder.with_position(dioxus::desktop::LogicalPosition::new(
                f64::from(placed.x),
                f64::from(placed.y),
            ));
        }
    }
    let config = crate::window_config(builder.with_inner_size(size))
        .with_close_behaviour(WindowCloseBehaviour::WindowCloses);
    // On macOS the menu bar is the app's, set once by the primary; elsewhere each window carries
    // its own copy.
    let config = if cfg!(target_os = "macos") {
        config.with_menu(None)
    } else {
        config.with_menu(crate::menu::menu_bar(crate::snap_shots().is_some()))
    };
    dioxus::desktop::window().new_window(dom, config);
    Some(key)
}
