//! Several windows, each with its own app (plan 01a2785b): one [`crate::App`], and so one
//! app-core driver and connection to the daemon, per window. What a launcher calls from outside
//! the page (a menu, the status item) goes to the window in front; what the daemon's manager
//! reports goes to every window.
//!
//! A launcher with more than one window gives each `App` an [`AppWindow`] in context and calls
//! [`set_front_window`] when one comes to the front. With none, every app is window 0, and the
//! one started last is in front. Each named window's driver takes a seat in one window group,
//! which keeps what is once per app once: the cache, notifications, daemon news toasts (in the
//! front window) and the preference files (`ot_app_core::window_group`). The launcher runs
//! [`window_requests`] to bring forward the window a notification, a toast's link or a commander
//! result goes to, and to open a window on what Open in New Window names.

use std::sync::{Arc, LazyLock, Mutex};

use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::window_group::{TabDestination, WindowEvent, WindowGroup, WindowSeat};
use ot_app_core::window_tabs_file::SavedTab;
use ot_app_core::{AppView, Event};
use tokio::sync::mpsc;

/// Which window an [`crate::App`] draws in: a key the launcher chooses, unique among its open
/// windows. Provide it in context above the `App`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AppWindow(pub u64);

struct Registry {
    /// Each open window's controller, in the order they started.
    apps: Vec<(u64, Controller)>,
    /// The window in front; `None` until the launcher says.
    front: Option<u64>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    apps: Vec::new(),
    front: None,
});

/// The drivers of every window's app, so the cache, notifications, daemon news and the
/// preference files are settled once among them (`ot_app_core::window_group`).
static GROUP: LazyLock<Arc<WindowGroup>> = LazyLock::new(|| {
    let group = WindowGroup::new();
    group.set_focuser(|window| request(WindowRequest::Focus(window)));
    group.set_opener(|tab, at| request(WindowRequest::Open { tab, at }));
    group.set_closer(|window| request(WindowRequest::Close(window)));
    group
});

/// What the window group asks of the launcher, on its UI thread ([`window_requests`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    /// Bring this window forward: a notification, a toast's link or a commander result for
    /// something open in a window behind.
    Focus(u64),
    /// Bring the window used last forward ([`come_forward`]).
    ComeForward,
    /// Open a new window with this one tab (Open in New Window, a tab moved out of its window),
    /// with its top left at `at` on the desktop, in points, or cascaded with none.
    Open {
        tab: SavedTab,
        at: Option<(i32, i32)>,
    },
    /// Close this window: its last tab moved to another.
    Close(u64),
}

/// The group's requests, for the launcher on the UI thread ([`window_requests`]).
static REQUESTS: LazyLock<Mutex<RequestChannel>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::unbounded_channel();
    Mutex::new((tx, Some(rx)))
});

/// The sending end, and the receiving end until the launcher takes it.
type RequestChannel = (
    mpsc::UnboundedSender<WindowRequest>,
    Option<mpsc::UnboundedReceiver<WindowRequest>>,
);

/// Bring the window used last forward, from any thread: a notification was clicked, or another program
/// sent a link.
pub fn come_forward() {
    request(WindowRequest::ComeForward);
}

fn request(request: WindowRequest) {
    if let Ok(requests) = REQUESTS.lock() {
        let _ = requests.0.send(request);
    }
}

/// The seat of `window`'s driver in the app's window group.
pub(crate) fn seat(window: AppWindow) -> WindowSeat {
    GROUP.seat(window.0)
}

/// The app's window group: a notification clicked goes through it
/// (`WindowGroup::open_notification`).
#[must_use]
pub fn window_group() -> Arc<WindowGroup> {
    Arc::clone(&GROUP)
}

/// Call `handle` with each request of the window group, for as long as the app runs. A launcher
/// with several windows runs this once, on its UI thread; a second call returns at once.
pub async fn window_requests(mut handle: impl FnMut(WindowRequest)) {
    let rx = REQUESTS.lock().ok().and_then(|mut slot| slot.1.take());
    let Some(mut rx) = rx else {
        return;
    };
    while let Some(request) = rx.recv().await {
        handle(request);
    }
}

/// Remember `window`'s controller (again, after a re-render: the same one replaces itself).
pub(crate) fn register(window: AppWindow, controller: &Controller) {
    if let Ok(mut registry) = REGISTRY.lock() {
        match registry.apps.iter_mut().find(|(key, _)| *key == window.0) {
            Some(slot) => slot.1 = controller.clone(),
            None => registry.apps.push((window.0, controller.clone())),
        }
    }
}

/// `window`'s app is gone: its window closed.
pub(crate) fn unregister(window: AppWindow) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.apps.retain(|(key, _)| *key != window.0);
        if registry.front == Some(window.0) {
            registry.front = None;
        }
    }
}

/// The window the calling component draws in (window 0 without a launcher's [`AppWindow`]).
pub(crate) fn use_this_window() -> AppWindow {
    try_use_context::<AppWindow>().unwrap_or_default()
}

/// `window` came to the front: what a menu or the status item sends goes to its app from now on.
pub fn set_front_window(window: AppWindow) {
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.front = Some(window.0);
    }
    // Daemon news shows in it.
    GROUP.set_front(window.0);
}

/// The front window's controller: the one the launcher named, else the one started last.
fn front() -> Option<Controller> {
    let registry = REGISTRY.lock().ok()?;
    let named = registry
        .front
        .and_then(|front| registry.apps.iter().find(|(key, _)| *key == front));
    named
        .or_else(|| registry.apps.last())
        .map(|(_, controller)| controller.clone())
}

/// `window`'s active tab as the tabs file keeps it, for a new window opened from it to start on
/// (New Window). `None` before its app's first view, or with no app in that window.
pub fn window_active_tab(window: AppWindow) -> Option<SavedTab> {
    let registry = REGISTRY.lock().ok()?;
    let (_, controller) = registry.apps.iter().find(|(key, _)| *key == window.0)?;
    controller.active_tab()
}

/// Send `event` to the front window's app. Whether there was one to send to.
pub(crate) fn send_to_front(event: Event) -> bool {
    front().is_some_and(|controller| {
        controller.send(event);
        true
    })
}

/// Send `event` to `window`'s app. Whether it is open.
pub(crate) fn send_to_window(window: AppWindow, event: Event) -> bool {
    let controller = REGISTRY.lock().ok().and_then(|registry| {
        registry
            .apps
            .iter()
            .find(|(key, _)| *key == window.0)
            .map(|(_, controller)| controller.clone())
    });
    controller.is_some_and(|controller| {
        controller.send(event);
        true
    })
}

/// Move the front window's active tab, with its back and forward, to a new window (Move Tab to
/// New Window in the Window menu). Whether there was a window to send it to.
pub fn move_tab_to_new_window() -> bool {
    send_to_front(Event::Window(WindowEvent::MoveTabOut {
        id: None,
        to: TabDestination::NewWindow { at: None },
    }))
}

/// Send `event` to every window's app. Whether there was one.
pub(crate) fn send_to_all(event: &Event) -> bool {
    let controllers: Vec<Controller> = REGISTRY.lock().map_or_else(
        |_| Vec::new(),
        |registry| registry.apps.iter().map(|(_, c)| c.clone()).collect(),
    );
    for controller in &controllers {
        controller.send(event.clone());
    }
    !controllers.is_empty()
}

/// What a launcher needs of one window's app beyond the page: for ⌘W on its last tab and the
/// window's entry in a Window menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    /// How many tabs the window has open; 0 until the first view.
    pub tabs: u32,
    /// The window's title: its active tab's (`AppView::window_title`).
    pub title: String,
}

impl WindowState {
    pub(crate) fn of(view: &AppView) -> Self {
        Self {
            tabs: view.open_tabs.count,
            title: view.window_title.clone(),
        }
    }
}

/// A signal [`crate::App`] keeps up to date with its window's tabs and title, for a launcher with
/// several windows. Call it in a component above `App`, as [`crate::use_history_state`].
pub fn use_window_state() -> Signal<WindowState> {
    use_context_provider(|| Signal::new(WindowState::default()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ot_app_core::Intent;
    use ot_app_core::driver::{self, Demo, Options, Source, ViewSink};

    use super::*;

    /// Keeps the newest view a driver pushed.
    #[derive(Default)]
    struct Newest(Mutex<Option<AppView>>);

    impl ViewSink for Newest {
        fn render(&self, view: AppView) {
            if let Ok(mut newest) = self.0.lock() {
                *newest = Some(view);
            }
        }
    }

    impl Newest {
        fn sidebar_hidden(&self) -> Option<bool> {
            self.0.lock().ok()?.as_ref().map(|view| view.sidebar_hidden)
        }

        /// Wait up to five seconds for the sidebar to be `hidden`.
        fn wait_for(&self, hidden: bool) -> bool {
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(5) {
                if self.sidebar_hidden() == Some(hidden) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }
    }

    fn app() -> (Controller, Arc<Newest>) {
        let views = Arc::new(Newest::default());
        let sink: Arc<dyn ViewSink> = views.clone();
        let controller = driver::spawn(Source::Demo(Demo::default()), Options::default(), sink);
        (controller, views)
    }

    #[test]
    fn what_a_menu_sends_reaches_the_front_window_only() {
        let _runtime = crate::runtime().enter();
        let (one, one_views) = app();
        let (two, two_views) = app();
        register(AppWindow(1), &one);
        register(AppWindow(2), &two);
        assert!(one_views.wait_for(false) && two_views.wait_for(false));

        set_front_window(AppWindow(1));
        assert!(send_to_front(Event::Intent(Intent::ToggleSidebar)));
        assert!(
            one_views.wait_for(true),
            "the front window hides its sidebar"
        );
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            two_views.sidebar_hidden(),
            Some(false),
            "the other keeps it"
        );

        set_front_window(AppWindow(2));
        assert!(send_to_front(Event::Intent(Intent::ToggleSidebar)));
        assert!(two_views.wait_for(true));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            one_views.sidebar_hidden(),
            Some(true),
            "toggled once, by the first press"
        );

        // The front window closed: what a menu sends goes to the one left.
        unregister(AppWindow(2));
        assert!(send_to_front(Event::Intent(Intent::ToggleSidebar)));
        assert!(one_views.wait_for(false));
        unregister(AppWindow(1));
        assert!(!send_to_front(Event::Intent(Intent::ToggleSidebar)));
    }
}
