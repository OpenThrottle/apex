//! Several windows of one app (plan 01a2785b): each window has its own driver (its own
//! [`App`](crate::App) and connection to the daemon), and what used to happen once per app must
//! still happen once. The drivers of one app's windows sit in one [`WindowGroup`], which settles
//! it:
//!
//! - **The offline cache** (`app-cache.json`) is written by the primary window only: the one that
//!   joined first among those still open. When it closes, the next oldest takes over, and writes
//!   at its next cache tick.
//! - **Daemon news** (a run settled, a pull request opened or merged, an automation run's
//!   notification, the daemon replaced) reaches every window's driver, each from its own
//!   stream. The first window to raise a piece of news claims it by its key; the others' copies
//!   are dropped. A toast goes to the front window, whichever window raised it, and a
//!   notification is posted once. A toast caused by an action in a window (a failed write, a copy)
//!   is not news: it shows in that window, as before.
//! - **A page a terminal's command opened** (plan 01a2bf4e) reaches every window's driver too, and
//!   one window reacts: the one showing the terminal's thread, else the front one.
//! - **Going to something** (a toast's "Open chat", a notification clicked) goes to the window and
//!   tab that already show it, which comes to the front, or opens it in the front window.
//! - **The composer's and the commander's preferences** (`chat-prefs.json`,
//!   `commander-prefs.json`): a window's save is merged three ways (what that window changed since
//!   it last agreed with the others, over the newest the group holds), written once, in order, and
//!   handed to every other window, which picks it up. A window's older copy never undoes another's
//!   change. Each window keeps its own layout (the drawer, the inspector and the dock).
//!
//! - **SnapShots** ([`crate::snap_shot`]): the windows share one engine, which watches the shortcut
//!   once, as the newest settings any window saved say. A press and its capture go to the
//!   window used last, a hidden one only when none is shown; where a permission stands goes to every window.
//! - **Where web links open** (`link-prefs.json`): a window's change is handed to the others.
//!
//! - **The offline queue** (`offline-queue.json`, [`crate::offline_queue`]) is one for all
//!   windows: a thread settled in one shows so in the others, and one window at a time sends it.
//! - **The open windows** (`window-tabs.json`): each window's tabs and sidebar as its driver
//!   publishes them, and its place and size as the launcher reports them, are written as one
//!   file, by the primary window's driver, a moment after any of them changes; and once more when
//!   the app quits ([`WindowGroup::save_at_quit`]), after which nothing writes it. A window
//!   hidden (the primary closed on macOS) is left out; with none shown the file is left as it
//!   was, so the window closed last is the one that comes back. Nothing is
//!   written until the launcher names the folder ([`WindowGroup::keep_windows_in`]): a scripted
//!   launch keeps the user's windows as they were.
//!
//! First-launch and connection sheets are the launcher's: in the Dioxus app the pairing screen and
//! the status item (Connect Claude Code, the daemon's login item) belong to the primary window
//! alone. Dictation and the terminal panel are each window's own: a window's driver starts its
//! dictation sessions and terminals, and their output comes back to it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ot_client::domain::ChatId;
use tokio::sync::mpsc::UnboundedSender;

use crate::app::{CommandPage, Event, TabTarget};
use crate::chat_prefs::{self, ChatPrefs};
use crate::commander_prefs::{self, CommanderPrefs};
use crate::link_prefs::LinkPrefs;
use crate::notifications::Notification;
use crate::offline_queue::{Outbox, QueueChange};
use crate::snap_shot::{self, SnapShotEngine, SnapShotShortcut, SnapShotSink};
use crate::toasts::{Toast, ToastLink};
use crate::window_tabs_file::{self, SavedFrame, SavedRoute, SavedTab, SavedWindow, SavedWindows};

/// How long a claimed piece of news stays claimed: every window's stream brings the same event
/// within moments, and a later event with the same key is new news.
const CLAIM_FOR: Duration = Duration::from_secs(30);

/// What the group sends a window's app.
#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    /// Show this toast: news another window (or this one) raised, for the front window.
    ShowToast(Toast),
    /// The composer's preferences as the group now has them: take them, keeping this window's
    /// layout.
    ChatPrefs(Box<ChatPrefs>),
    /// Another window changed where web links open.
    LinkPrefs(LinkPrefs),
    /// The commander's recents as the group now has them.
    CommanderPrefs(CommanderPrefs),
    /// Another window changed the offline queue (`crate::offline_queue`), or sending it did.
    OfflineQueue(QueueChange),
    /// Go to what `link` opens: the tab that shows it, else open it in the active tab.
    Show(ToastLink),
    /// A terminal's command opened a page, and this window is the one to react to it.
    CommandPage(CommandPage),
    /// The other open windows and their tabs, by key, whenever one of them changes: for the
    /// commander to mark a result open in another window.
    OtherWindows(Vec<(u64, SavedWindow)>),
    /// The open windows changed (tabs, a place, which is in front): the primary's driver writes
    /// them a moment later. Nothing for the app.
    SaveWindows,
    /// Go to the tab that shows `target`, else open it in a new tab: this window was brought
    /// forward for it (a commander result open here, picked in another window).
    ShowTarget(TabTarget),
    /// Take in a tab moved from another window (dropped on this window's strip), with its back
    /// and forward, at position `to` (0 is first; past the end is last), and select it.
    TakeTab { tab: SavedTab, to: u32 },
    /// Move a tab, with its back and forward, out of this window to `to`: the active one when
    /// `id` is `None` (Move Tab to New Window, a tab dragged out of the strip or onto another
    /// window's). A window's last tab takes the window with it: it closes.
    MoveTabOut {
        id: Option<String>,
        to: TabDestination,
    },
}

/// Where a tab moved out of its window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabDestination {
    /// A new window: with its top left at `at` (a point on the desktop, in points: where the tab
    /// was dropped), or cascaded from the front window with none.
    NewWindow { at: Option<(i32, i32)> },
    /// Another open window of the group, at position `to` of its tabs.
    Window { window: u64, to: u32 },
}

/// What brings a window to the front, by its key.
type Focuser = Arc<dyn Fn(u64) + Send + Sync>;

/// What opens a new window on one tab, at a point on the desktop or cascaded.
type Opener = Arc<dyn Fn(SavedTab, Option<(i32, i32)>) + Send + Sync>;

/// What closes a window, by its key.
type Closer = Arc<dyn Fn(u64) + Send + Sync>;

/// The drivers of one app's windows. Make one per app process and give each window's driver a
/// [`WindowSeat`] (`driver::Options::window`).
pub struct WindowGroup {
    inner: Mutex<Inner>,
    /// Brings a window to the front; the launcher's (`set_focuser`).
    focuser: Mutex<Option<Focuser>>,
    /// Opens a new window; the launcher's (`set_opener`).
    opener: Mutex<Option<Opener>>,
    /// Closes a window whose last tab moved out; the launcher's (`set_closer`).
    closer: Mutex<Option<Closer>>,
    chat_writes: Latest<ChatPrefs>,
    commander_writes: Latest<CommanderPrefs>,
    /// The offline queue of each daemon a window has followed, by its key.
    outboxes: Mutex<HashMap<String, Arc<Outbox>>>,
    /// Held while the windows file is written, so writes land in order.
    windows_write: Mutex<()>,
    /// What the SnapShots engine was told, held while it is told.
    snap_shot_watch: Mutex<SnapShotWatch>,
}

#[derive(Default)]
struct SnapShotWatch {
    /// The shortcut it was told to watch.
    shortcut: Option<SnapShotShortcut>,
    /// The window recording a shortcut, for which it is paused.
    paused_by: Option<(u64, Arc<dyn SnapShotEngine>)>,
}

impl std::fmt::Debug for WindowGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = lock(&self.inner);
        f.debug_struct("WindowGroup")
            .field(
                "windows",
                &inner.members.iter().map(|m| m.window).collect::<Vec<_>>(),
            )
            .field("front", &inner.front)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Inner {
    /// The open windows' drivers, in the order they joined: the first is the primary.
    members: Vec<Member>,
    /// The window in front, as the launcher last said.
    front: Option<u64>,
    /// News claimed lately: by key, the window that raised it and when.
    claims: HashMap<String, (u64, Instant)>,
    /// The newest composer preferences any window saved; `None` until one did.
    chat_prefs: Option<ChatPrefs>,
    /// Why the SnapShots shortcut is not watched, when nothing is: for a window that opens later.
    snap_shot_failed: Option<snap_shot::Event>,
    /// The same for the commander's recents.
    commander_prefs: Option<CommanderPrefs>,
    /// Each window's place, as the launcher last reported it, by key. Kept apart from the
    /// members: a window has a place before its driver joins.
    places: HashMap<u64, Place>,
    /// Where the windows file is written; `None` writes nothing.
    windows_dir: Option<PathBuf>,
    /// The primary was asked to write the windows file and has not yet.
    save_asked: bool,
    /// The app is quitting: the file was written for the last time.
    quitting: bool,
}

/// A window's place, size and whether it is shown, from the launcher.
#[derive(Clone, Copy, Debug)]
struct Place {
    frame: Option<SavedFrame>,
    maximized: bool,
    shown: bool,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            frame: None,
            maximized: false,
            shown: true,
        }
    }
}

struct Member {
    window: u64,
    events: UnboundedSender<Event>,
    /// Its tabs as its driver last published them.
    tabs: SavedWindow,
    /// The thread on its screen, whose Browser pane it can show.
    thread: Option<ChatId>,
}

impl WindowGroup {
    /// An empty group.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            focuser: Mutex::new(None),
            opener: Mutex::new(None),
            closer: Mutex::new(None),
            chat_writes: Latest::default(),
            commander_writes: Latest::default(),
            outboxes: Mutex::default(),
            windows_write: Mutex::new(()),
            snap_shot_watch: Mutex::default(),
        })
    }

    /// The seat for the driver of `window`, a key the launcher chooses, unique among its open
    /// windows. The driver joins when it starts and leaves when it stops.
    #[must_use]
    pub fn seat(self: &Arc<Self>, window: u64) -> WindowSeat {
        WindowSeat {
            group: Arc::clone(self),
            window,
            bases: Arc::default(),
        }
    }

    /// `window` came to the front: news toasts go to it from now on, and it is the one used
    /// last when the windows are saved.
    pub fn set_front(&self, window: u64) {
        let mut inner = lock(&self.inner);
        if inner.front != Some(window) {
            inner.front = Some(window);
            Self::ask_to_save(&mut inner);
        }
    }

    /// Keep the open windows in `dir`'s windows file from now on (`window_tabs_file`).
    pub fn keep_windows_in(&self, dir: PathBuf) {
        let mut inner = lock(&self.inner);
        inner.windows_dir = Some(dir);
        Self::ask_to_save(&mut inner);
    }

    /// `window` is now at `frame` (`None`: keep the last one, as while it is maximized), and
    /// maximized or not.
    pub fn set_place(&self, window: u64, frame: Option<SavedFrame>, maximized: bool) {
        let mut inner = lock(&self.inner);
        let place = inner.places.entry(window).or_default();
        let frame = frame.or(place.frame);
        if (place.frame, place.maximized) != (frame, maximized) {
            (place.frame, place.maximized) = (frame, maximized);
            Self::ask_to_save(&mut inner);
        }
    }

    /// `window` was hidden (closed, for the primary on macOS) or shown again.
    pub fn set_shown(&self, window: u64, shown: bool) {
        let mut inner = lock(&self.inner);
        let place = inner.places.entry(window).or_default();
        if place.shown != shown {
            place.shown = shown;
            Self::ask_to_save(&mut inner);
        }
    }

    /// The open windows as the file keeps them: the shown ones, in the order they were opened,
    /// with the front one as the one used last. `None` with none shown: the file keeps the
    /// windows as they were before the last one closed.
    #[must_use]
    pub fn saved_windows(&self) -> Option<SavedWindows> {
        saved_windows(&lock(&self.inner))
    }

    /// The app is quitting: write the windows file one last time, now, and never again. The
    /// windows closing after this do not change it.
    pub fn save_at_quit(&self) {
        let _writing = lock(&self.windows_write);
        let (saved, dir) = {
            let mut inner = lock(&self.inner);
            if inner.quitting {
                return;
            }
            inner.quitting = true;
            (saved_windows(&inner), inner.windows_dir.clone())
        };
        if let (Some(saved), Some(dir)) = (saved, dir) {
            // Windows that cannot be written only cost the next launch its windows.
            let _ = window_tabs_file::save(&dir, &saved);
        }
    }

    /// Write the windows file, when the launcher named a folder and the app is not quitting.
    /// Blocking: run it off the async threads.
    fn save_windows(&self) {
        let _writing = lock(&self.windows_write);
        let (saved, dir) = {
            let mut inner = lock(&self.inner);
            inner.save_asked = false;
            if inner.quitting {
                return;
            }
            (saved_windows(&inner), inner.windows_dir.clone())
        };
        if let (Some(saved), Some(dir)) = (saved, dir) {
            let _ = window_tabs_file::save(&dir, &saved);
        }
    }

    /// Something the windows file holds changed: ask the primary's driver to write it, once
    /// until it has.
    fn ask_to_save(inner: &mut Inner) {
        if inner.save_asked || inner.quitting || inner.windows_dir.is_none() {
            return;
        }
        if let Some(primary) = inner.members.first() {
            let _ = primary.events.send(Event::Window(WindowEvent::SaveWindows));
            inner.save_asked = true;
        }
    }

    /// How the launcher brings a window to the front (shown, focused). It is called from the
    /// drivers' threads: hop to the UI thread inside.
    pub fn set_focuser(&self, focus: impl Fn(u64) + Send + Sync + 'static) {
        *lock(&self.focuser) = Some(Arc::new(focus));
    }

    /// How the launcher opens a new window on one tab (Open in New Window, a tab moved out),
    /// with its top left at a point on the desktop or, with none, cascaded from the front window.
    /// It is called from the drivers' threads: hop to the UI thread inside.
    pub fn set_opener(&self, open: impl Fn(SavedTab, Option<(i32, i32)>) + Send + Sync + 'static) {
        *lock(&self.opener) = Some(Arc::new(open));
    }

    /// How the launcher closes a window whose last tab moved to another. It is called from the
    /// drivers' threads: hop to the UI thread inside.
    pub fn set_closer(&self, close: impl Fn(u64) + Send + Sync + 'static) {
        *lock(&self.closer) = Some(Arc::new(close));
    }

    /// The primary window: the one that joined first among those open.
    #[must_use]
    pub fn primary(&self) -> Option<u64> {
        lock(&self.inner).members.first().map(|m| m.window)
    }

    /// The window in front: the one the launcher named while it is open, else the one that
    /// joined last.
    #[must_use]
    pub fn front(&self) -> Option<u64> {
        front_of(&lock(&self.inner))
    }

    /// The user clicked `notification`: go to its chat in the window and tab that show it, else
    /// open it in the front window, and bring that window forward. Whether a window was told.
    pub fn open_notification(&self, notification: &Notification) -> bool {
        let Some(chat_id) = notification
            .chat_id
            .as_deref()
            .and_then(|id| id.parse().ok())
        else {
            return false;
        };
        self.open_link(None, ToastLink::Chat(chat_id))
    }

    fn focus(&self, window: u64) {
        let focus = lock(&self.focuser).clone();
        if let Some(focus) = focus {
            focus(window);
        }
    }

    fn open_window(&self, tab: SavedTab, at: Option<(i32, i32)>) {
        let open = lock(&self.opener).clone();
        if let Some(open) = open {
            open(tab, at);
        }
    }

    fn close_window(&self, window: u64) {
        let close = lock(&self.closer).clone();
        if let Some(close) = close {
            close(window);
        }
    }

    /// Move `tab`, which `from` gave up, to `to`: into that window, brought to the front, or into
    /// a new one. A window that is gone (or `from` itself) gets a new window instead.
    fn move_tab(&self, from: u64, tab: SavedTab, to: TabDestination) {
        let (taken_by, at) = match to {
            TabDestination::Window { window, to } if window != from => {
                let inner = lock(&self.inner);
                let take = || {
                    Event::Window(WindowEvent::TakeTab {
                        tab: tab.clone(),
                        to,
                    })
                };
                let taken = inner
                    .members
                    .iter()
                    .find(|m| m.window == window)
                    .is_some_and(|m| m.events.send(take()).is_ok());
                (taken.then_some(window), None)
            }
            TabDestination::Window { .. } => (None, None),
            TabDestination::NewWindow { at } => (None, at),
        };
        match taken_by {
            Some(window) => self.focus(window),
            None => self.open_window(tab, at),
        }
    }

    /// Bring `window` forward on the tab that shows `target`. Whether it is open.
    fn show_in(&self, window: u64, target: TabTarget) -> bool {
        {
            let inner = lock(&self.inner);
            let Some(member) = inner.members.iter().find(|m| m.window == window) else {
                return false;
            };
            let _ = member
                .events
                .send(Event::Window(WindowEvent::ShowTarget(target)));
        }
        self.focus(window);
        true
    }

    /// Tell every window the others' tabs, after a window joined, left or changed its tabs.
    fn share_windows(inner: &Inner) {
        for member in &inner.members {
            let others = inner
                .members
                .iter()
                .filter(|m| m.window != member.window && !m.tabs.tabs.is_empty())
                .map(|m| (m.window, m.tabs.clone()))
                .collect();
            let _ = member
                .events
                .send(Event::Window(WindowEvent::OtherWindows(others)));
        }
    }

    fn join(&self, window: u64, events: UnboundedSender<Event>) {
        let mut inner = lock(&self.inner);
        inner.members.retain(|m| m.window != window);
        // A window that opens while another's save is still being written starts from the
        // group's newest, not from the file.
        if let Some(newest) = &inner.chat_prefs {
            let _ = events.send(Event::Window(WindowEvent::ChatPrefs(Box::new(
                newest.clone(),
            ))));
        }
        if let Some(newest) = &inner.commander_prefs {
            let _ = events.send(Event::Window(WindowEvent::CommanderPrefs(newest.clone())));
        }
        if let Some(failed) = &inner.snap_shot_failed {
            let _ = events.send(Event::SnapShot(failed.clone()));
        }
        inner.members.push(Member {
            window,
            events,
            tabs: SavedWindow::default(),
            thread: None,
        });
    }

    fn leave(&self, window: u64) {
        let mut inner = lock(&self.inner);
        if inner.quitting {
            // Saved as they were: the app is going, not this window.
            return;
        }
        let was_primary = inner.members.first().is_some_and(|m| m.window == window);
        inner.members.retain(|m| m.window != window);
        inner.places.remove(&window);
        if inner.front == Some(window) {
            inner.front = None;
        }
        if was_primary {
            // The next primary writes from now on: what was asked of the one gone is asked again.
            inner.save_asked = false;
        }
        Self::ask_to_save(&mut inner);
        Self::share_windows(&inner);
    }

    fn is_primary(&self, window: u64) -> bool {
        self.primary() == Some(window)
    }

    /// Whether `window` is the one to act on the news `key` (show its toast, post its
    /// notification): the first to raise it lately, or the same window raising it again.
    fn claim(&self, window: u64, key: &str, now: Instant) -> bool {
        let mut inner = lock(&self.inner);
        inner
            .claims
            .retain(|_, (_, at)| now.saturating_duration_since(*at) < CLAIM_FOR);
        match inner.claims.get(key) {
            Some((owner, _)) if *owner != window => false,
            _ => {
                inner.claims.insert(key.to_owned(), (window, now));
                true
            }
        }
    }

    /// Show the news `toast` that `from` raised, once, in the front window.
    fn news(&self, from: u64, toast: Toast, now: Instant) {
        if let Some(key) = toast.key()
            && !self.claim(from, &format!("toast:{key}"), now)
        {
            return;
        }
        let inner = lock(&self.inner);
        let to = front_of(&inner).unwrap_or(from);
        let member = inner
            .members
            .iter()
            .find(|m| m.window == to)
            .or_else(|| inner.members.iter().find(|m| m.window == from));
        if let Some(member) = member {
            let _ = member
                .events
                .send(Event::Window(WindowEvent::ShowToast(toast)));
        }
    }

    fn publish_thread(&self, window: u64, thread: Option<ChatId>) {
        let mut inner = lock(&self.inner);
        if let Some(member) = inner.members.iter_mut().find(|m| m.window == window) {
            member.thread = thread;
        }
    }

    /// Give the page `from` heard of to one window, once: the one showing its thread (the front
    /// one first), else the front one.
    fn command_page(&self, from: u64, page: CommandPage, now: Instant) {
        if !self.claim(from, &format!("command-page:{}", page.tab_id), now) {
            return;
        }
        let inner = lock(&self.inner);
        let front = front_of(&inner);
        let shown = |m: &&Member| inner.places.get(&m.window).is_none_or(|place| place.shown);
        let showing = |m: &&Member| m.thread == Some(page.chat_id) && shown(m);
        let member = inner
            .members
            .iter()
            .filter(showing)
            .max_by_key(|m| Some(m.window) == front)
            .or_else(|| inner.members.iter().find(|m| Some(m.window) == front));
        if let Some(member) = member {
            let _ = member
                .events
                .send(Event::Window(WindowEvent::CommandPage(page)));
        }
    }

    fn publish_tabs(&self, window: u64, tabs: SavedWindow) {
        let mut inner = lock(&self.inner);
        let Some(member) = inner.members.iter_mut().find(|m| m.window == window) else {
            return;
        };
        // Only a change goes out: a window taking the others' tabs in does not change its own.
        if member.tabs != tabs {
            member.tabs = tabs;
            Self::share_windows(&inner);
            Self::ask_to_save(&mut inner);
        }
    }

    /// Go to what `link` opens: the window and tab that show it (`from` first, then the front
    /// window, then the others), else `from`, else the front window. A window other than `from`
    /// comes to the front. Whether a window was told.
    fn open_link(&self, from: Option<u64>, link: ToastLink) -> bool {
        let to = {
            let inner = lock(&self.inner);
            let front = front_of(&inner);
            let mut order: Vec<u64> = from.into_iter().chain(front).collect();
            order.extend(inner.members.iter().rev().map(|m| m.window));
            let showing = order.iter().copied().find(|window| {
                inner
                    .members
                    .iter()
                    .find(|m| m.window == *window)
                    .is_some_and(|m| m.tabs.tabs.iter().any(|tab| shows(tab, &link)))
            });
            let Some(to) = showing.or(from).or(front) else {
                return false;
            };
            let Some(member) = inner.members.iter().find(|m| m.window == to) else {
                return false;
            };
            let _ = member.events.send(Event::Window(WindowEvent::Show(link)));
            to
        };
        if from != Some(to) {
            self.focus(to);
        }
        true
    }

    /// `from` saved `prefs`, having last agreed with the group on `base`: merge what it changed
    /// into the group's newest, hand the result to every window (`from` too, when it lacks
    /// something), and return it to be written.
    fn share_chat_prefs(&self, from: u64, base: &ChatPrefs, prefs: &ChatPrefs) -> ChatPrefs {
        let mut inner = lock(&self.inner);
        let newest = inner.chat_prefs.clone().unwrap_or_else(|| base.clone());
        let merged = chat_prefs::merge(base, prefs, &newest);
        inner.chat_prefs = Some(merged.clone());
        for member in &inner.members {
            if member.window != from || prefs.adopt(&merged) != *prefs {
                let _ = member
                    .events
                    .send(Event::Window(WindowEvent::ChatPrefs(Box::new(
                        merged.clone(),
                    ))));
            }
        }
        merged
    }

    /// Have `engine` watch what the newest settings say: `wanted`, a window's own, only until one
    /// saved. A window that opens or lags behind so never turns on what another turned off.
    fn watch_snap_shots(
        self: &Arc<Self>,
        engine: &dyn SnapShotEngine,
        wanted: Option<SnapShotShortcut>,
    ) {
        let mut watched = lock(&self.snap_shot_watch);
        let newest = lock(&self.inner)
            .chat_prefs
            .as_ref()
            .map(|prefs| prefs.snap_shots.watched(engine.support()).cloned());
        let wanted = newest.unwrap_or(wanted);
        // Also while a window records: a window that opens then does not end the pause.
        if watched.shortcut == wanted {
            return;
        }
        lock(&self.inner).snap_shot_failed = None;
        match &wanted {
            Some(shortcut) => {
                engine.watch(shortcut, SnapShotSink::for_windows(Arc::clone(self)));
            }
            None => engine.stop_watching(),
        }
        *watched = SnapShotWatch {
            shortcut: wanted,
            paused_by: None,
        };
    }

    /// Have `engine` watch nothing while `window` records a shortcut.
    fn pause_snap_shots(&self, window: u64, engine: &Arc<dyn SnapShotEngine>) {
        let mut watched = lock(&self.snap_shot_watch);
        if watched.shortcut.is_some() {
            engine.pause_watching();
            watched.paused_by = Some((window, Arc::clone(engine)));
        }
    }

    /// `window` is done recording, or gone: watch again, unless a new shortcut already is.
    fn resume_snap_shots(self: &Arc<Self>, window: u64) {
        let mut watched = lock(&self.snap_shot_watch);
        if let Some((_, engine)) = watched.paused_by.take_if(|(by, _)| *by == window)
            && let Some(shortcut) = &watched.shortcut
        {
            engine.watch(shortcut, SnapShotSink::for_windows(Arc::clone(self)));
        }
    }

    /// The SnapShots engine reported `event`.
    pub(crate) fn snap_shot(&self, event: snap_shot::Event) {
        let mut inner = lock(&self.inner);
        if event.for_every_window() {
            if matches!(event, snap_shot::Event::WatchFailed { kept: None, .. }) {
                inner.snap_shot_failed = Some(event.clone());
            }
            for member in &inner.members {
                let _ = member.events.send(Event::SnapShot(event.clone()));
            }
            return;
        }
        // The one the launcher would bring forward (`Effect::BringForward`): the front window, but
        // not the hidden primary while another is open.
        let front = front_of(&inner);
        let shown = |m: &&Member| inner.places.get(&m.window).is_none_or(|place| place.shown);
        let member = inner
            .members
            .iter()
            .filter(shown)
            .max_by_key(|m| Some(m.window) == front)
            .or_else(|| inner.members.iter().find(|m| Some(m.window) == front));
        if let Some(member) = member {
            let _ = member.events.send(Event::SnapShot(event));
        }
    }

    /// `from` changed where web links open: every other window takes it.
    fn share_link_prefs(&self, from: u64, prefs: LinkPrefs) {
        for member in &lock(&self.inner).members {
            if member.window != from {
                let _ = member
                    .events
                    .send(Event::Window(WindowEvent::LinkPrefs(prefs)));
            }
        }
    }

    /// The same for the commander's recents.
    fn share_commander_prefs(
        &self,
        from: u64,
        base: &CommanderPrefs,
        prefs: &CommanderPrefs,
    ) -> CommanderPrefs {
        let mut inner = lock(&self.inner);
        let newest = inner
            .commander_prefs
            .clone()
            .unwrap_or_else(|| base.clone());
        let merged = commander_prefs::merge(base, prefs, &newest);
        inner.commander_prefs = Some(merged.clone());
        for member in &inner.members {
            if member.window != from || merged != *prefs {
                let _ = member
                    .events
                    .send(Event::Window(WindowEvent::CommanderPrefs(merged.clone())));
            }
        }
        merged
    }
}

/// One window's place in a [`WindowGroup`], for its driver.
#[derive(Clone)]
pub struct WindowSeat {
    group: Arc<WindowGroup>,
    window: u64,
    /// The preferences this window last agreed on with the group, as its driver took events in:
    /// what its next save is compared with, to tell what it changed.
    bases: Arc<Mutex<Bases>>,
}

#[derive(Default)]
struct Bases {
    chat: ChatPrefs,
    commander: CommanderPrefs,
}

impl std::fmt::Debug for WindowSeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowSeat")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

/// The driver's membership: it leaves the group when dropped.
pub(crate) struct Joined(WindowSeat);

impl Drop for Joined {
    fn drop(&mut self) {
        self.0.group.resume_snap_shots(self.0.window);
        self.0.group.leave(self.0.window);
    }
}

impl WindowSeat {
    /// The window's key.
    #[must_use]
    pub const fn window(&self) -> u64 {
        self.window
    }

    /// Join the group, with the preferences the driver read at startup.
    pub(crate) fn join(
        &self,
        events: UnboundedSender<Event>,
        chat_prefs: &ChatPrefs,
        commander_prefs: &CommanderPrefs,
    ) -> Joined {
        *lock(&self.bases) = Bases {
            chat: chat_prefs.clone(),
            commander: commander_prefs.clone(),
        };
        self.group.join(self.window, events);
        Joined(self.clone())
    }

    /// The driver is about to hand `event` to its app: preferences from the group are what the
    /// app agrees on from now on.
    pub(crate) fn taking(&self, event: &Event) {
        let mut bases = lock(&self.bases);
        match event {
            Event::Window(WindowEvent::ChatPrefs(prefs)) => {
                bases.chat = bases.chat.adopt(prefs);
            }
            Event::Window(WindowEvent::CommanderPrefs(prefs)) => {
                bases.commander = prefs.clone();
            }
            _ => {}
        }
    }

    /// The windows' one offline queue for `daemon`, read from `dir` by the first to ask.
    pub(crate) fn outbox(&self, dir: Option<PathBuf>, daemon: &str) -> Arc<Outbox> {
        Arc::clone(
            lock(&self.group.outboxes)
                .entry(daemon.to_owned())
                .or_insert_with(|| Arc::new(Outbox::open(dir, daemon))),
        )
    }

    pub(crate) fn is_primary(&self) -> bool {
        self.group.is_primary(self.window)
    }

    /// Whether this window posts the notification for the run `id` (no other window has).
    pub(crate) fn claim_notification(&self, id: &str) -> bool {
        self.group
            .claim(self.window, &format!("notify:{id}"), Instant::now())
    }

    pub(crate) fn news(&self, toast: Toast) {
        self.group.news(self.window, toast, Instant::now());
    }

    pub(crate) fn command_page(&self, page: CommandPage) {
        self.group.command_page(self.window, page, Instant::now());
    }

    /// The thread this window shows now ([`crate::App::pane_thread`]).
    pub(crate) fn publish_thread(&self, thread: Option<ChatId>) {
        self.group.publish_thread(self.window, thread);
    }

    pub(crate) fn publish_tabs(&self, tabs: SavedWindow) {
        self.group.publish_tabs(self.window, tabs);
    }

    /// Write the open windows' file (the primary's driver, when asked by
    /// [`WindowEvent::SaveWindows`]). Blocking: run it off the async threads.
    pub(crate) fn save_windows(&self) {
        self.group.save_windows();
    }

    pub(crate) fn open_link(&self, link: ToastLink) {
        self.group.open_link(Some(self.window), link);
    }

    pub(crate) fn open_window(&self, tab: SavedTab) {
        self.group.open_window(tab, None);
    }

    /// This window gave `tab` up: move it to `to`.
    pub(crate) fn move_tab(&self, tab: SavedTab, to: TabDestination) {
        self.group.move_tab(self.window, tab, to);
    }

    /// Bring this window forward.
    pub(crate) fn bring_forward(&self) {
        self.group.focus(self.window);
    }

    /// This window's last tab moved out: close it.
    pub(crate) fn close_window(&self) {
        self.group.close_window(self.window);
    }

    pub(crate) fn show_in(&self, window: u64, target: TabTarget) {
        self.group.show_in(window, target);
    }

    /// This window's app saved `prefs`: the merge with the other windows' changes, to write.
    pub(crate) fn share_chat_prefs(&self, prefs: &ChatPrefs) -> ChatPrefs {
        let mut bases = lock(&self.bases);
        let merged = self.group.share_chat_prefs(self.window, &bases.chat, prefs);
        bases.chat = prefs.adopt(&merged);
        merged
    }

    /// Watch the SnapShots shortcut, or stop, once for all windows.
    pub(crate) fn watch_snap_shots(
        &self,
        engine: &dyn SnapShotEngine,
        wanted: Option<SnapShotShortcut>,
    ) {
        self.group.watch_snap_shots(engine, wanted);
    }

    /// Watch nothing while this window records a shortcut.
    pub(crate) fn pause_snap_shots(&self, engine: &Arc<dyn SnapShotEngine>) {
        self.group.pause_snap_shots(self.window, engine);
    }

    /// This window is done recording.
    pub(crate) fn resume_snap_shots(&self) {
        self.group.resume_snap_shots(self.window);
    }

    /// Where the SnapShots engine reports for this app's windows.
    pub(crate) fn snap_shot_sink(&self) -> SnapShotSink {
        SnapShotSink::for_windows(Arc::clone(&self.group))
    }

    /// This window's app changed where web links open.
    pub(crate) fn share_link_prefs(&self, prefs: LinkPrefs) {
        self.group.share_link_prefs(self.window, prefs);
    }

    /// The same for the commander's recents.
    pub(crate) fn share_commander_prefs(&self, prefs: &CommanderPrefs) -> CommanderPrefs {
        let mut bases = lock(&self.bases);
        let merged = self
            .group
            .share_commander_prefs(self.window, &bases.commander, prefs);
        bases.commander = merged.clone();
        merged
    }

    /// Write the newest composer preferences with `save`, after any write already under way, so
    /// an older one never lands last. Blocking: run it off the async threads.
    pub(crate) fn write_chat_prefs(&self, prefs: ChatPrefs, save: impl FnOnce(&ChatPrefs)) {
        self.group.chat_writes.put(prefs);
        self.group.chat_writes.flush(save);
    }

    /// The same for the commander's recents.
    pub(crate) fn write_commander_prefs(
        &self,
        prefs: CommanderPrefs,
        save: impl FnOnce(&CommanderPrefs),
    ) {
        self.group.commander_writes.put(prefs);
        self.group.commander_writes.flush(save);
    }
}

/// The newest value waiting to be written, and the lock that keeps writes in order.
struct Latest<T> {
    pending: Mutex<Option<T>>,
    write: Mutex<()>,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            pending: Mutex::new(None),
            write: Mutex::new(()),
        }
    }
}

impl<T> Latest<T> {
    fn put(&self, value: T) {
        *lock(&self.pending) = Some(value);
    }

    /// Write the newest waiting value, if any: each write takes the newest under the lock.
    fn flush(&self, save: impl FnOnce(&T)) {
        let _writing = lock(&self.write);
        let pending = lock(&self.pending).take();
        if let Some(value) = pending {
            save(&value);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn saved_windows(inner: &Inner) -> Option<SavedWindows> {
    let mut members: Vec<&Member> = inner.members.iter().collect();
    // In the order they were opened, the primary (key 0 in the app) first, whatever order their
    // drivers joined in.
    members.sort_by_key(|m| m.window);
    let place = |m: &Member| inner.places.get(&m.window).copied().unwrap_or_default();
    let shown: Vec<&Member> = members.iter().copied().filter(|m| place(m).shown).collect();
    if shown.is_empty() {
        return None;
    }
    let front = front_of(inner);
    let last_used = shown
        .iter()
        .position(|m| Some(m.window) == front)
        .unwrap_or(shown.len() - 1);
    let windows = shown
        .into_iter()
        .map(|m| {
            let place = place(m);
            SavedWindow {
                frame: place.frame,
                maximized: place.maximized,
                ..m.tabs.clone()
            }
        })
        .collect();
    Some(SavedWindows {
        version: window_tabs_file::VERSION,
        windows,
        last_used,
    })
}

fn front_of(inner: &Inner) -> Option<u64> {
    inner
        .front
        .filter(|front| inner.members.iter().any(|m| m.window == *front))
        .or_else(|| inner.members.last().map(|m| m.window))
}

/// Whether the saved `tab` shows what `link` opens, on top.
fn shows(tab: &SavedTab, link: &ToastLink) -> bool {
    let top = tab.stack.last();
    match link {
        ToastLink::Chat(chat_id) | ToastLink::CommandPage(CommandPage { chat_id, .. }) => {
            matches!(top, Some(SavedRoute::Threads | SavedRoute::Thread))
                && tab
                    .thread
                    .as_ref()
                    .and_then(|thread| thread.chat_id.as_deref())
                    == Some(chat_id.to_string().as_str())
        }
        ToastLink::Plan(plan_id) => {
            matches!(top, Some(SavedRoute::Plan { plan_id: id }) if *id == plan_id.to_string())
        }
        ToastLink::Task { plan_id, task_id } => matches!(
            top,
            Some(SavedRoute::Task { plan_id: p, task_id: t })
                if *p == plan_id.to_string() && *t == task_id.to_string()
        ),
        ToastLink::Run { plan_id, .. } => {
            matches!(top, Some(SavedRoute::Run { plan_id: id, .. }) if *id == plan_id.to_string())
        }
        ToastLink::Automation(automation_id) => matches!(
            top,
            Some(SavedRoute::Automation { automation_id: id }) if *id == automation_id.to_string()
        ),
        ToastLink::Project(project_id) => matches!(
            top,
            Some(SavedRoute::Project { project_id: id }) if *id == project_id.to_string()
        ),
        ToastLink::Settings(_) | ToastLink::BrowserSites(_) | ToastLink::ChatOn { .. } => false,
    }
}

/// The tab target `link` names, for finding the tab of a window that shows it; `None` for a
/// link that only navigates.
pub(crate) fn tab_target(link: &ToastLink) -> Option<TabTarget> {
    Some(match link {
        ToastLink::Chat(chat_id) | ToastLink::CommandPage(CommandPage { chat_id, .. }) => {
            TabTarget::Thread {
                chat_id: Some(chat_id.to_string()),
            }
        }
        ToastLink::Plan(plan_id) => TabTarget::Plan {
            plan_id: plan_id.to_string(),
        },
        ToastLink::Task { plan_id, task_id } => TabTarget::Task {
            plan_id: plan_id.to_string(),
            task_id: task_id.to_string(),
        },
        ToastLink::Run { plan_id, run_id } => TabTarget::Run {
            plan_id: plan_id.to_string(),
            run_id: run_id.map(|id| id.to_string()),
        },
        ToastLink::Automation(automation_id) => TabTarget::Automation {
            automation_id: automation_id.to_string(),
        },
        ToastLink::Project(project_id) => TabTarget::Project {
            project_id: project_id.to_string(),
        },
        ToastLink::Settings(_) | ToastLink::BrowserSites(_) | ToastLink::ChatOn { .. } => {
            return None;
        }
    })
}

/// Merge a recents list three ways: the entries `mine` added or moved up since `base` first, in
/// its order, then `theirs`, each entry once (by `key`) and in `mine`'s version when `mine`
/// changed it, at most `max`.
pub(crate) fn merge_recent<T: Clone + PartialEq, K: PartialEq>(
    base: &[T],
    mine: &[T],
    theirs: &[T],
    key: impl Fn(&T) -> K,
    max: usize,
) -> Vec<T> {
    if mine == base {
        return theirs.to_vec();
    }
    if theirs == base {
        return mine.to_vec();
    }
    let position = |list: &[T], k: &K| list.iter().position(|t| key(t) == *k);
    let mut merged: Vec<T> = mine
        .iter()
        .enumerate()
        .filter(|(at, t)| position(base, &key(t)).is_none_or(|was| *at < was))
        .map(|(_, t)| t.clone())
        .collect();
    for entry in theirs {
        let k = key(entry);
        if position(&merged, &k).is_some() {
            continue;
        }
        let own = mine.iter().find(|t| key(t) == k);
        let was = base.iter().find(|t| key(t) == k);
        merged.push(match own {
            Some(own) if Some(own) != was => own.clone(),
            _ => entry.clone(),
        });
    }
    merged.truncate(max);
    merged
}

/// One field merged three ways: `mine` when it changed it since `base`, else `theirs`.
pub(crate) fn pick<T: Clone + PartialEq>(base: &T, mine: &T, theirs: &T) -> T {
    if mine == base {
        theirs.clone()
    } else {
        mine.clone()
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::{self, UnboundedReceiver};

    use super::*;
    use crate::chat_prefs::ModelChoice;
    use crate::window_tabs_file::SavedThread;

    fn member(
        group: &Arc<WindowGroup>,
        window: u64,
    ) -> (Joined, UnboundedReceiver<Event>, WindowSeat) {
        let (tx, rx) = mpsc::unbounded_channel();
        let seat = group.seat(window);
        let joined = seat.join(tx, &ChatPrefs::default(), &CommanderPrefs::default());
        (joined, rx, seat)
    }

    fn drain(rx: &mut UnboundedReceiver<Event>) -> Vec<WindowEvent> {
        let mut out = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                Event::Window(WindowEvent::OtherWindows(_)) => {}
                Event::Window(event) => out.push(event),
                _ => {}
            }
        }
        out
    }

    fn chat() -> ChatId {
        "00000000-0000-7000-8000-0000000103e9"
            .parse()
            .expect("a chat id")
    }

    fn on_thread(chat: ChatId) -> SavedTab {
        SavedTab {
            stack: vec![SavedRoute::Threads, SavedRoute::Thread],
            thread: Some(SavedThread {
                chat_id: Some(chat.to_string()),
            }),
            settings_return: Vec::new(),
            pinned: false,
            plan_tab: None,
            history: None,
        }
    }

    fn on_plans() -> SavedTab {
        SavedTab {
            stack: vec![SavedRoute::Plans],
            thread: None,
            settings_return: Vec::new(),
            pinned: false,
            plan_tab: None,
            history: None,
        }
    }

    #[test]
    fn the_first_window_is_primary_and_the_next_oldest_takes_over_when_it_closes() {
        let group = WindowGroup::new();
        let (one, _rx1, one_seat) = member(&group, 0);
        let (two, _rx2, two_seat) = member(&group, 1);
        let (three, _rx3, three_seat) = member(&group, 2);
        assert!(one_seat.is_primary());
        assert!(!two_seat.is_primary() && !three_seat.is_primary());

        drop(one);
        assert!(
            two_seat.is_primary(),
            "the next oldest writes the cache now"
        );
        assert!(!three_seat.is_primary());
        drop(two);
        assert!(three_seat.is_primary());
        drop(three);
        assert_eq!(group.primary(), None);
    }

    #[test]
    fn news_from_three_windows_shows_once_in_the_front_window() {
        let group = WindowGroup::new();
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, two) = member(&group, 1);
        let (_three, mut rx3, three) = member(&group, 2);
        group.set_front(1);
        let toast = Toast::success("Plan run completed").with_key("run-1");
        // Every window's stream brings the run settling; window 2 sees it first.
        for seat in [&three, &one, &two] {
            seat.news(toast.clone());
        }
        assert!(drain(&mut rx1).is_empty());
        assert_eq!(drain(&mut rx2), [WindowEvent::ShowToast(toast)]);
        assert!(drain(&mut rx3).is_empty());

        // And its notification is posted once.
        let posted = [&three, &one, &two]
            .iter()
            .filter(|seat| seat.claim_notification("run-1"))
            .count();
        assert_eq!(posted, 1);
    }

    #[test]
    fn a_commands_page_goes_to_the_window_showing_its_thread_else_the_front_one() {
        let page = |url: &str| CommandPage {
            terminal_id: ot_client::TerminalId("t".to_owned()),
            chat_id: chat(),
            tab_id: ot_client::domain::BrowserTabId::new_v7(),
            url: url.to_owned(),
        };
        let group = WindowGroup::new();
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, two) = member(&group, 1);
        let (_three, mut rx3, three) = member(&group, 2);
        group.set_front(1);
        let mut told = |page: &CommandPage| {
            // Every window's stream brings it.
            for seat in [&three, &one, &two] {
                seat.command_page(page.clone());
            }
            [&mut rx1, &mut rx2, &mut rx3].map(|rx| drain(rx).len())
        };
        assert_eq!(told(&page("https://a.example/")), [0, 1, 0], "the front");
        one.publish_thread(Some(chat()));
        assert_eq!(told(&page("https://b.example/")), [1, 0, 0], "the thread's");
        two.publish_thread(Some(chat()));
        assert_eq!(told(&page("https://c.example/")), [0, 1, 0], "both: front");
        two.publish_thread(None);
        group.set_shown(0, false);
        assert_eq!(
            told(&page("https://d.example/")),
            [0, 1, 0],
            "one is hidden"
        );
    }

    #[test]
    fn a_claim_lapses_and_the_same_window_may_raise_its_news_again() {
        let group = WindowGroup::new();
        let (_one, _rx1, _) = member(&group, 0);
        let (_two, _rx2, _) = member(&group, 1);
        let now = Instant::now();
        assert!(group.claim(0, "toast:k", now));
        assert!(group.claim(0, "toast:k", now), "a replacement in place");
        assert!(!group.claim(1, "toast:k", now));
        assert!(group.claim(1, "toast:k", now + CLAIM_FOR));
    }

    #[test]
    fn a_notification_goes_to_the_background_window_and_tab_that_show_its_thread() {
        let group = WindowGroup::new();
        let focused = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&focused);
        group.set_focuser(move |window| lock(&seen).push(window));
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, two) = member(&group, 1);
        one.publish_tabs(SavedWindow {
            tabs: vec![on_plans()],
            active: 0,
            ..SavedWindow::default()
        });
        two.publish_tabs(SavedWindow {
            tabs: vec![on_plans(), on_thread(chat())],
            active: 0,
            ..SavedWindow::default()
        });
        group.set_front(0);

        let notification = Notification {
            id: "run".to_owned(),
            title: "Nightly failed".to_owned(),
            body: String::new(),
            chat_id: Some(chat().to_string()),
        };
        assert!(group.open_notification(&notification));
        assert!(drain(&mut rx1).is_empty());
        assert_eq!(
            drain(&mut rx2),
            [WindowEvent::Show(ToastLink::Chat(chat()))]
        );
        assert_eq!(
            *lock(&focused),
            [1],
            "the window with the thread comes forward"
        );

        // Open nowhere: it opens in the front window.
        lock(&focused).clear();
        two.publish_tabs(SavedWindow {
            tabs: vec![on_plans()],
            active: 0,
            ..SavedWindow::default()
        });
        assert!(group.open_notification(&notification));
        assert_eq!(
            drain(&mut rx1),
            [WindowEvent::Show(ToastLink::Chat(chat()))]
        );
        assert!(drain(&mut rx2).is_empty());
        assert_eq!(*lock(&focused), [0]);
    }

    #[test]
    fn a_toast_link_clicked_in_a_window_that_shows_it_stays_there() {
        let group = WindowGroup::new();
        let focused = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&focused);
        group.set_focuser(move |window| lock(&seen).push(window));
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, two) = member(&group, 1);
        for seat in [&one, &two] {
            seat.publish_tabs(SavedWindow {
                tabs: vec![on_thread(chat())],
                active: 0,
                ..SavedWindow::default()
            });
        }
        one.open_link(ToastLink::Chat(chat()));
        assert_eq!(
            drain(&mut rx1),
            [WindowEvent::Show(ToastLink::Chat(chat()))]
        );
        assert!(drain(&mut rx2).is_empty());
        assert!(lock(&focused).is_empty());
    }

    fn picked(model: &str) -> ChatPrefs {
        let mut prefs = ChatPrefs::default();
        prefs.set_new_thread_default(Some(ModelChoice {
            driver: "claude".to_owned(),
            model: Some(model.to_owned()),
            effort: None,
        }));
        prefs
    }

    fn default_model(prefs: &ChatPrefs) -> Option<&str> {
        prefs
            .new_thread_default
            .as_ref()
            .and_then(|choice| choice.model.as_deref())
    }

    /// One window as its driver and app see the preferences: what the app holds, what was
    /// written last, and the events it has not taken in yet.
    struct Window {
        _joined: Joined,
        seat: WindowSeat,
        rx: UnboundedReceiver<Event>,
        chat: ChatPrefs,
        commander: CommanderPrefs,
    }

    impl Window {
        fn open(group: &Arc<WindowGroup>, window: u64) -> Self {
            let (_joined, rx, seat) = member(group, window);
            Self {
                _joined,
                seat,
                rx,
                chat: ChatPrefs::default(),
                commander: CommanderPrefs::default(),
            }
        }

        /// The driver takes in what the group sent, in order, as the app does.
        fn take_in(&mut self) {
            while let Ok(event) = self.rx.try_recv() {
                self.seat.taking(&event);
                match event {
                    Event::Window(WindowEvent::ChatPrefs(prefs)) => {
                        self.chat = self.chat.adopt(&prefs);
                    }
                    Event::Window(WindowEvent::CommanderPrefs(prefs)) => self.commander = prefs,
                    _ => {}
                }
            }
        }

        /// The app changes its composer preferences and saves them: what is written.
        fn save(&mut self, change: impl FnOnce(&mut ChatPrefs)) -> ChatPrefs {
            change(&mut self.chat);
            self.seat.share_chat_prefs(&self.chat)
        }

        fn record_command(&mut self, id: &str) -> CommanderPrefs {
            self.commander.record_command(id);
            self.seat.share_commander_prefs(&self.commander)
        }
    }

    #[test]
    fn the_windows_share_one_snap_shot_watch_and_a_press_goes_to_the_front_one() {
        use crate::snap_shot::{
            Event as SnapShot, FakeSnapShotEngine, SnapShotPermission, SnapShotPermissionStatus,
        };
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let mut two = Window::open(&group, 1);
        let engine = FakeSnapShotEngine::default();
        let shortcut = Some(SnapShotShortcut::default());

        one.save(|p| p.snap_shots.enabled = true);
        one.seat.watch_snap_shots(&engine, shortcut.clone());
        two.seat.watch_snap_shots(&engine, shortcut.clone());
        assert_eq!(engine.calls(), ["watch both-shift"], "told once");

        let reports = |window: &mut Window| {
            let mut out = Vec::new();
            while let Ok(event) = window.rx.try_recv() {
                window.seat.taking(&event);
                if let Event::SnapShot(event) = event {
                    out.push(event);
                }
            }
            out
        };
        group.set_front(0);
        let sink = engine.sink().expect("a sink");
        sink.pressed();
        assert_eq!(reports(&mut one), [SnapShot::Pressed]);
        assert_eq!(reports(&mut two), []);
        sink.permission(
            SnapShotPermission::Accessibility,
            SnapShotPermissionStatus::Granted,
        );
        assert_eq!(reports(&mut one).len(), 1);
        assert_eq!(reports(&mut two).len(), 1);

        // Off in one window: another that still has them on does not turn the watch on again.
        one.save(|p| p.snap_shots.enabled = false);
        one.seat.watch_snap_shots(&engine, None);
        two.seat.watch_snap_shots(&engine, shortcut);
        assert_eq!(engine.calls(), ["watch both-shift", "stop"]);
    }

    #[test]
    fn recording_a_shortcut_pauses_the_watch_until_that_window_is_done_or_gone() {
        use crate::snap_shot::{FakeSnapShotEngine, SnapShotModifier};
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let two = Window::open(&group, 1);
        let fake = Arc::new(FakeSnapShotEngine::default());
        let engine: Arc<dyn SnapShotEngine> = fake.clone();
        let shortcut = Some(SnapShotShortcut::default());
        one.seat.pause_snap_shots(&engine);
        assert_eq!(fake.calls(), [""; 0], "off: nothing to pause");

        one.save(|p| p.snap_shots.enabled = true);
        one.seat.watch_snap_shots(engine.as_ref(), shortcut.clone());
        one.seat.pause_snap_shots(&engine);
        two.seat.watch_snap_shots(engine.as_ref(), shortcut);
        two.seat.resume_snap_shots();
        assert_eq!(fake.calls(), ["watch both-shift", "pause"]);
        one.seat.resume_snap_shots();
        one.seat.resume_snap_shots();
        assert_eq!(fake.calls()[2..], ["watch both-shift"]);

        // The new shortcut ends the pause itself.
        one.seat.pause_snap_shots(&engine);
        one.save(|p| p.snap_shots.shortcut = SnapShotShortcut::Pair(SnapShotModifier::Option));
        one.seat.watch_snap_shots(engine.as_ref(), None);
        one.seat.resume_snap_shots();
        assert_eq!(fake.calls()[3..], ["pause", "watch both-option"]);

        // A window closed while it records.
        two.seat.pause_snap_shots(&engine);
        drop(Joined(two.seat.clone()));
        assert_eq!(fake.calls()[5..], ["pause", "watch both-option"]);
    }

    #[test]
    fn a_window_that_opens_later_hears_why_no_shortcut_is_watched() {
        use crate::snap_shot::{Event as SnapShot, FakeSnapShotEngine};
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let engine = FakeSnapShotEngine::default();
        one.save(|p| p.snap_shots.enabled = true);
        one.seat
            .watch_snap_shots(&engine, Some(SnapShotShortcut::default()));
        let failed = |window: &mut Window| {
            std::iter::from_fn(|| window.rx.try_recv().ok())
                .any(|event| matches!(event, Event::SnapShot(SnapShot::WatchFailed { .. })))
        };
        let sink = engine.sink().expect("a sink");
        sink.watch_failed(SnapShotShortcut::default(), None, "Taken.".to_owned());
        assert!(failed(&mut one));
        assert!(failed(&mut Window::open(&group, 1)));
        one.save(|p| p.snap_shots.enabled = false);
        one.seat.watch_snap_shots(&engine, None);
        assert!(!failed(&mut Window::open(&group, 2)));
    }

    #[test]
    fn a_model_picked_in_one_window_is_the_others_default_and_no_write_undoes_another() {
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let mut two = Window::open(&group, 1);

        let written = one.save(|p| *p = picked("opus"));
        assert_eq!(default_model(&written), Some("opus"));
        two.take_in();
        assert_eq!(
            default_model(&two.chat),
            Some("opus"),
            "the other window's next new thread starts on it"
        );

        // Window 1 switches to the plain composer: its write keeps window 0's model, and
        // window 0 picks the switch up.
        let written = two.save(|p| p.plain_composer = true);
        assert_eq!(default_model(&written), Some("opus"));
        assert!(written.plain_composer);
        one.take_in();
        assert!(one.chat.plain_composer);
        assert_eq!(default_model(&one.chat), Some("opus"));
    }

    #[test]
    fn two_windows_saving_at_once_keep_each_others_change() {
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let mut two = Window::open(&group, 1);

        // Both save before either has taken in the other's change.
        one.save(|p| *p = picked("opus"));
        let written = two.save(|p| p.plain_composer = true);
        assert_eq!(
            default_model(&written),
            Some("opus"),
            "window 1's older copy"
        );
        assert!(written.plain_composer);

        // Once each has taken in what was sent, both hold both changes.
        one.take_in();
        two.take_in();
        for window in [&one, &two] {
            assert_eq!(default_model(&window.chat), Some("opus"));
            assert!(window.chat.plain_composer);
        }

        // And a later change in window 0 keeps window 1's switch.
        let written = one.save(|p| {
            p.set_new_thread_default(picked("sonnet").new_thread_default);
        });
        assert_eq!(default_model(&written), Some("sonnet"));
        assert!(written.plain_composer);
    }

    #[test]
    fn each_window_keeps_its_own_drawer() {
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let mut two = Window::open(&group, 1);
        one.save(|p| p.set_drawer_open(chat_prefs::WidthClass::Wide, false));
        two.take_in();
        assert_eq!(
            two.chat.drawer_wide, None,
            "window 1's drawer stays as it is"
        );
        let written = two.save(|p| *p = picked("opus"));
        assert_eq!(
            written.drawer_wide,
            Some(false),
            "the file keeps the last choice"
        );
    }

    #[test]
    fn a_window_that_opens_later_starts_from_the_newest_preferences() {
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        one.save(|p| *p = picked("opus"));
        let mut two = Window::open(&group, 1);
        two.take_in();
        assert_eq!(default_model(&two.chat), Some("opus"));
    }

    #[test]
    fn commander_recents_from_two_windows_both_stay() {
        let group = WindowGroup::new();
        let mut one = Window::open(&group, 0);
        let mut two = Window::open(&group, 1);
        one.record_command("new-plan");
        // Window 1 records its own before it takes window 0's in.
        let written = two.record_command("settings");
        assert_eq!(written.commands, ["settings", "new-plan"]);
        one.take_in();
        two.take_in();
        assert_eq!(one.commander, written);
        assert_eq!(two.commander, written);
    }

    #[test]
    fn recents_merge_keeps_both_sides_newest_first() {
        let base = vec!["a", "b", "c"];
        let mine = vec!["x", "a", "b"];
        let theirs = vec!["y", "a", "b", "c"];
        let merged = merge_recent(&base, &mine, &theirs, |s| *s, 4);
        assert_eq!(merged, ["x", "y", "a", "b"]);
        assert_eq!(merge_recent(&base, &base, &theirs, |s| *s, 4), theirs);
        assert_eq!(merge_recent(&base, &mine, &base, |s| *s, 4), mine);
        // Moved up on mine's side.
        let mine = vec!["c", "a", "b"];
        let merged = merge_recent(&base, &mine, &theirs, |s| *s, 5);
        assert_eq!(merged, ["c", "y", "a", "b"]);
    }

    /// The last `OtherWindows` a window was told, if any.
    fn others(rx: &mut UnboundedReceiver<Event>) -> Option<Vec<(u64, SavedWindow)>> {
        let mut last = None;
        while let Ok(event) = rx.try_recv() {
            if let Event::Window(WindowEvent::OtherWindows(others)) = event {
                last = Some(others);
            }
        }
        last
    }

    #[test]
    fn each_window_is_told_the_others_tabs_when_they_change() {
        let group = WindowGroup::new();
        let (_one, mut rx1, one) = member(&group, 0);
        let (two, mut rx2, two_seat) = member(&group, 1);
        let plans = SavedWindow {
            tabs: vec![on_plans()],
            active: 0,
            ..SavedWindow::default()
        };
        let thread = SavedWindow {
            tabs: vec![on_plans(), on_thread(chat())],
            active: 1,
            ..SavedWindow::default()
        };
        one.publish_tabs(plans.clone());
        two_seat.publish_tabs(thread.clone());
        assert_eq!(others(&mut rx1), Some(vec![(1, thread.clone())]));
        assert_eq!(others(&mut rx2), Some(vec![(0, plans.clone())]));

        // The same tabs again: nothing goes out.
        two_seat.publish_tabs(thread);
        assert_eq!(others(&mut rx1), None);

        drop(two);
        assert_eq!(others(&mut rx1), Some(Vec::new()), "the window closed");
    }

    #[test]
    fn a_result_open_in_another_window_brings_it_forward_on_its_tab() {
        let group = WindowGroup::new();
        let focused = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&focused);
        group.set_focuser(move |window| lock(&seen).push(window));
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&opened);
        group.set_opener(move |tab, _| lock(&seen).push(tab));
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, _) = member(&group, 1);

        let target = TabTarget::Thread {
            chat_id: Some(chat().to_string()),
        };
        one.show_in(1, target.clone());
        assert!(drain(&mut rx1).is_empty());
        assert_eq!(drain(&mut rx2), [WindowEvent::ShowTarget(target.clone())]);
        assert_eq!(*lock(&focused), [1]);
        assert!(!group.show_in(7, target), "no such window");

        one.open_window(on_thread(chat()));
        assert_eq!(*lock(&opened), [on_thread(chat())]);
    }

    #[test]
    fn a_moved_tab_goes_to_the_window_it_was_dropped_on_else_a_new_one() {
        let group = WindowGroup::new();
        let focused = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&focused);
        group.set_focuser(move |window| lock(&seen).push(window));
        let opened = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&opened);
        group.set_opener(move |tab, at| lock(&seen).push((tab, at)));
        let closed = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&closed);
        group.set_closer(move |window| lock(&seen).push(window));
        let (_one, mut rx1, one) = member(&group, 0);
        let (_two, mut rx2, _) = member(&group, 1);

        one.move_tab(on_plans(), TabDestination::Window { window: 1, to: 2 });
        assert!(drain(&mut rx1).is_empty());
        let take = WindowEvent::TakeTab {
            tab: on_plans(),
            to: 2,
        };
        assert_eq!(drain(&mut rx2), [take]);
        assert_eq!(*lock(&focused), [1], "the window it went to comes forward");
        assert!(lock(&opened).is_empty());

        // A window gone since, or the one it came from: a new window.
        one.move_tab(on_plans(), TabDestination::Window { window: 7, to: 0 });
        one.move_tab(on_plans(), TabDestination::Window { window: 0, to: 0 });
        let at = Some((10, 20));
        one.move_tab(on_plans(), TabDestination::NewWindow { at });
        assert_eq!(
            *lock(&opened),
            [(on_plans(), None), (on_plans(), None), (on_plans(), at)]
        );
        assert!(drain(&mut rx1).is_empty() && drain(&mut rx2).is_empty());

        one.close_window();
        assert_eq!(*lock(&closed), [0]);
    }

    #[test]
    fn writes_take_the_newest() {
        let latest = Latest::default();
        latest.put(1);
        latest.put(2);
        let mut written = Vec::new();
        latest.flush(|v| written.push(*v));
        latest.flush(|v| written.push(*v));
        assert_eq!(written, [2]);
    }

    fn asked_to_save(rx: &mut UnboundedReceiver<Event>) -> usize {
        drain(rx)
            .into_iter()
            .filter(|e| *e == WindowEvent::SaveWindows)
            .count()
    }

    #[test]
    fn every_open_window_is_saved_with_its_place_and_the_front_one_as_used_last()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let group = WindowGroup::new();
        let (one, mut rx1, one_seat) = member(&group, 0);
        let (_two, mut rx2, two_seat) = member(&group, 1);
        one_seat.publish_tabs(SavedWindow {
            tabs: vec![on_plans()],
            active: 0,
            sidebar_hidden: true,
            ..SavedWindow::default()
        });
        group.keep_windows_in(dir.path().to_owned());
        assert_eq!(asked_to_save(&mut rx1), 1, "the primary is asked");
        two_seat.publish_tabs(SavedWindow {
            tabs: vec![on_plans(), on_thread(chat())],
            active: 1,
            ..SavedWindow::default()
        });
        let place = SavedFrame {
            x: 100,
            y: 80,
            width: 900,
            height: 600,
        };
        group.set_place(1, Some(place), false);
        group.set_place(0, None, true);
        group.set_front(1);
        assert_eq!(asked_to_save(&mut rx1), 0, "asked once until it writes");
        assert_eq!(asked_to_save(&mut rx2), 0, "only the primary writes");
        one_seat.save_windows();

        let saved = window_tabs_file::load(dir.path()).expect("written");
        assert_eq!(saved.windows.len(), 2);
        assert_eq!(saved.last_used, 1);
        assert!(saved.windows[0].sidebar_hidden && saved.windows[0].maximized);
        assert_eq!(
            saved.windows[0].frame, None,
            "maximized before it was ever placed"
        );
        assert_eq!(saved.windows[1].frame, Some(place));
        assert_eq!(saved.windows[1].tabs, [on_plans(), on_thread(chat())]);
        assert_eq!(saved.windows[1].active, 1);

        // Maximized: its place is kept, to un-zoom to.
        group.set_place(1, None, true);
        assert_eq!(asked_to_save(&mut rx1), 1);
        let saved = group.saved_windows().expect("two windows");
        assert_eq!(saved.windows[1].frame, Some(place));
        assert!(saved.windows[1].maximized);

        // The primary hidden (closed on macOS): left out while another is shown.
        group.set_shown(0, false);
        let saved = group.saved_windows().expect("one window");
        assert_eq!(saved.windows.len(), 1);
        assert_eq!(saved.windows[0].tabs.len(), 2);
        assert_eq!(saved.last_used, 0);

        // The primary closed for good: the other writes from now on.
        drop(one);
        assert_eq!(asked_to_save(&mut rx2), 1, "the new primary is asked");
        Ok(())
    }

    #[test]
    fn at_quit_the_windows_are_written_once_and_closing_them_after_changes_nothing()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let group = WindowGroup::new();
        let (one, _rx1, one_seat) = member(&group, 0);
        let (two, _rx2, two_seat) = member(&group, 1);
        one_seat.publish_tabs(SavedWindow {
            tabs: vec![on_plans()],
            ..SavedWindow::default()
        });
        two_seat.publish_tabs(SavedWindow {
            tabs: vec![on_thread(chat())],
            ..SavedWindow::default()
        });
        group.keep_windows_in(dir.path().to_owned());
        group.save_at_quit();
        let at_quit = window_tabs_file::load(dir.path()).expect("written at quit");
        assert_eq!(at_quit.windows.len(), 2);
        drop(two);
        one_seat.save_windows();
        drop(one);
        assert_eq!(window_tabs_file::load(dir.path()), Some(at_quit));
        Ok(())
    }

    #[test]
    fn with_every_window_hidden_the_file_keeps_the_one_closed_last() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let group = WindowGroup::new();
        assert_eq!(group.saved_windows(), None);
        let (_one, _rx1, one_seat) = member(&group, 0);
        one_seat.publish_tabs(SavedWindow {
            tabs: vec![on_plans()],
            ..SavedWindow::default()
        });
        group.keep_windows_in(dir.path().to_owned());
        one_seat.save_windows();
        let before = window_tabs_file::load(dir.path()).expect("written");
        // The one window closed (hidden, on macOS), then the app quit.
        group.set_shown(0, false);
        assert_eq!(group.saved_windows(), None);
        one_seat.save_windows();
        group.save_at_quit();
        assert_eq!(window_tabs_file::load(dir.path()), Some(before));
        Ok(())
    }
}
