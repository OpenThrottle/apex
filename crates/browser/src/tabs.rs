//! The user's own tabs in the profile's browser, streamed to clients (plan 01a27bad).
//!
//! `otd` opens each tab as a page target of the browser it runs on the dedicated profile, attaches a
//! flat session to it, and relays it: [`TabSession::subscribe`] starts `Page.startScreencast` for the
//! first viewer and frames go to every viewer until the last one leaves, when the screencast stops.
//! Input comes back the other way (`Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`,
//! `Input.insertText`), mapped from the viewer's size to the page's.
//!
//! An agent's tab (one `ot-mcp --browser` opened) is watched, not taken over:
//! [`TabSession::watch`] attaches a session of `otd`'s own beside the agent's, and its viewers get
//! frames without the page's layout or colour scheme changing, and without its new windows being
//! closed. [`TabSession::release`] detaches once the last viewer has gone; the tab stays open.
//!
//! Find on page ([`TabSession::find`]) runs a script in an isolated world of each of the page's
//! frames, which highlights the matches; it is cleared on close and when the page navigates.
//! The element picker runs its own script the same way, in the main frame
//! ([`TabSession::evaluate_isolated`]), crops the picked element from a screenshot
//! ([`TabSession::capture`]), and has its overlay removed on a navigation within the document
//! ([`TabSession::set_navigation_cleanup`]); a new document has none.
//!
//! **Never reads cookies, storage or the profile folder.** It speaks only the `Target`, `Page`,
//! `Emulation` and `Input` domains, and `Runtime.evaluate` in its own isolated worlds, and reads a
//! page's address and title from its navigation history and target info. The one exception writes:
//! an import of sign-ins the user started sets the cookies it was handed with `Network.setCookies`
//! ([`TabSession::set_cookies`]), and reads none back.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::AbortHandle;

use crate::cdp::{self, Cdp, Event};

mod cookies;
mod find;

pub use cookies::{CookieSameSite, CookiesSet, NewCookie};
pub use find::Found;

/// JPEG quality of a streamed frame.
const FRAME_QUALITY: u32 = 80;
/// How many of a tab's new-window requests [`TabState::popups`] keeps.
pub const POPUPS_KEPT: usize = 8;
/// How many frames a slow viewer may fall behind before it skips to the newest.
const FRAME_BACKLOG: usize = 4;

/// Why a tab call failed.
#[derive(Debug, thiserror::Error)]
pub enum TabError {
    #[error(transparent)]
    Cdp(#[from] cdp::Error),
    #[error("no browser tab {0}: it was closed, or the browser restarted")]
    NoTab(String),
    #[error("only http and https addresses open in a browser tab, not {0:?}")]
    Url(String),
    #[error("the browser's answer to {0} had no {1}")]
    Reply(&'static str, &'static str),
    #[error("the page script failed: {0}")]
    Script(String),
}

/// What a client shows of a tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabState {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page is a bot check ("Just a moment..."), which loops forever in a browser with a
    /// debugging port open: the UI offers the sign-in window instead.
    pub bot_check: bool,
    /// Pages the tab asked to open in a new window (`target=_blank`, `window.open`), newest last:
    /// the browser's window for each is closed at once, and the owner opens the address where
    /// its user wants it. At most [`POPUPS_KEPT`] are kept; `popup_count` counts them all.
    pub popups: Vec<String>,
    pub popup_count: u64,
    /// The tab is gone: closed here, closed in the browser, or the connection ended.
    pub closed: bool,
}

/// The area a viewer shows a tab in, in its points, and its device scale (2 on a Retina screen).
/// `mobile` lays the page out as a phone or a tablet would.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub mobile: bool,
    /// The colour scheme the page sees: dark, light, or `None` for the browser's own.
    pub dark: Option<bool>,
}

impl Viewport {
    /// The size in device pixels, at least 1 × 1.
    fn pixels(self) -> (u32, u32) {
        let side = |points: f64| {
            let pixels = (points * self.scale.max(0.1)).ceil();
            // Clamped first, so the cast cannot overflow.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pixels = pixels.clamp(1.0, 16_384.0) as u32;
            pixels
        };
        (side(self.width), side(self.height))
    }
}

/// One screencast frame.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Base64 JPEG.
    pub data: Arc<str>,
    /// The page's viewport in CSS pixels, which the image shows.
    pub page_width: f64,
    pub page_height: f64,
    /// When the browser drew it, in seconds, when it says.
    pub timestamp: Option<f64>,
}

/// `Input.dispatch*Event` modifier bits.
pub mod modifiers {
    pub const ALT: u32 = 1;
    pub const CTRL: u32 = 2;
    pub const META: u32 = 4;
    pub const SHIFT: u32 = 8;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Move,
    Press,
    Release,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseButton {
    #[default]
    None,
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

impl MouseButton {
    fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
            Self::Back => "back",
            Self::Forward => "forward",
        }
    }
}

/// A mouse event at (`x`, `y`) in the viewer's points, from the frame's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mouse {
    pub kind: MouseKind,
    pub x: f64,
    pub y: f64,
    pub button: MouseButton,
    pub click_count: u32,
    /// [`modifiers`] bits.
    pub modifiers: u32,
}

/// A wheel or trackpad scroll at (`x`, `y`), by (`delta_x`, `delta_y`), all in the viewer's points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wheel {
    pub x: f64,
    pub y: f64,
    pub delta_x: f64,
    pub delta_y: f64,
    pub modifiers: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    /// A key that types `text` when it has some.
    Down,
    Up,
    /// A key with no text of its own (arrows, Backspace).
    RawDown,
    Char,
}

/// A key event, in the DOM's terms (`key` "a", `code` "KeyA").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub kind: KeyKind,
    pub key: String,
    pub code: String,
    pub text: Option<String>,
    /// The Windows virtual key code, which Chrome needs for keys such as Enter and the arrows.
    pub key_code: Option<u32>,
    pub modifiers: u32,
}

/// Whether a page is a bot check: Cloudflare's "Just a moment...", and the like.
#[must_use]
pub fn is_bot_check(url: &str, title: &str) -> bool {
    const TITLES: [&str; 6] = [
        "just a moment",
        "attention required! | cloudflare",
        "checking your browser",
        "verifying you are human",
        "please wait... | cloudflare",
        "ddos-guard",
    ];
    const URLS: [&str; 5] = [
        "/cdn-cgi/challenge-platform/",
        "__cf_chl_",
        "challenges.cloudflare.com/",
        "google.com/sorry/",
        "/captcha/",
    ];
    let title = title.trim().to_lowercase();
    let url = url.to_lowercase();
    TITLES.iter().any(|t| title.starts_with(t)) || URLS.iter().any(|u| url.contains(u))
}

/// Map a point in a viewer of `viewport` to the page's CSS pixels, the page being `page` (CSS
/// width and height, from the newest frame). With no frame yet the page is laid out to the viewer,
/// so the point is the same.
#[must_use]
pub fn to_page(viewport: Viewport, page: Option<(f64, f64)>, x: f64, y: f64) -> (f64, f64) {
    let ratio = |page_side: f64, view_side: f64| {
        if page_side > 0.0 && view_side > 0.0 {
            page_side / view_side
        } else {
            1.0
        }
    };
    match page {
        Some((width, height)) => (
            x * ratio(width, viewport.width),
            y * ratio(height, viewport.height),
        ),
        None => (x, y),
    }
}

/// The screencast and layout a tab's viewers call for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cast {
    /// The page is laid out to this viewer's size.
    layout: Viewport,
    max_width: u32,
    max_height: u32,
}

#[derive(Debug, Default)]
struct Viewers {
    /// By viewer id, in the order they joined or last resized: the newest sets the layout.
    open: BTreeMap<u64, (u64, Viewport)>,
    stamp: u64,
}

impl Viewers {
    fn set(&mut self, id: u64, viewport: Viewport) {
        self.stamp += 1;
        self.open.insert(id, (self.stamp, viewport));
    }

    fn cast(&self) -> Option<Cast> {
        let (_, layout) = self.open.values().max_by_key(|(stamp, _)| *stamp)?;
        let (max_width, max_height) = self
            .open
            .values()
            .map(|(_, viewport)| viewport.pixels())
            .fold((1, 1), |(w, h), (vw, vh)| (w.max(vw), h.max(vh)));
        Some(Cast {
            layout: *layout,
            max_width,
            max_height,
        })
    }
}

#[derive(Debug)]
struct Tab {
    target_id: String,
    session_id: String,
    state: watch::Sender<TabState>,
    /// `None` once the tab is closed, which ends every viewer's stream.
    frames: Mutex<Option<broadcast::Sender<Frame>>>,
    viewers: Mutex<Viewers>,
    /// The page's CSS size, from the newest frame.
    page: Mutex<Option<(f64, f64)>>,
    /// Tells the tab's task to bring the screencast in line with the viewers.
    sync: mpsc::UnboundedSender<()>,
    task: Mutex<Option<AbortHandle>>,
    /// A find's highlights may be on the page: a navigation within the document clears them.
    finding: AtomicBool,
    /// What to run, and in which isolated world, when the page navigates within its document:
    /// the picker's overlay removal while it may be on the page. Taken when it runs.
    cleanup: Mutex<Option<(String, String)>>,
    /// Someone else's tab (an agent's), only watched: its layout, colour scheme and new windows
    /// are left alone, and it is detached from, never closed.
    watch_only: bool,
}

impl Tab {
    fn new(
        target_id: String,
        session_id: String,
        state: TabState,
        sync: mpsc::UnboundedSender<()>,
        watch_only: bool,
    ) -> Self {
        let (frames, _) = broadcast::channel(FRAME_BACKLOG);
        Self {
            target_id,
            session_id,
            state: watch::Sender::new(state),
            frames: Mutex::new(Some(frames)),
            viewers: Mutex::default(),
            page: Mutex::new(None),
            sync,
            task: Mutex::new(None),
            finding: AtomicBool::new(false),
            cleanup: Mutex::new(None),
            watch_only,
        }
    }

    fn update(&self, change: impl FnOnce(&mut TabState)) {
        self.state.send_if_modified(|state| {
            let before = state.clone();
            change(state);
            state.bot_check = is_bot_check(&state.url, &state.title);
            *state != before
        });
    }

    /// Stop the task and end the streams.
    fn finish(&self) {
        if let Some(task) = lock(&self.task).take() {
            task.abort();
        }
        lock(&self.frames).take();
        lock(&self.viewers).open.clear();
        self.update(|state| {
            state.closed = true;
            state.loading = false;
        });
    }

    fn page_point(&self, viewport: Viewport, x: f64, y: f64) -> (f64, f64) {
        to_page(viewport, *lock(&self.page), x, y)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One viewer of a tab: its frames, for as long as it is held. Dropping it leaves the tab; the
/// screencast stops when no viewer is left.
#[derive(Debug)]
pub struct Viewer {
    id: u64,
    viewport: Viewport,
    frames: broadcast::Receiver<Frame>,
    tab: Arc<Tab>,
}

impl Viewer {
    /// The next frame, skipping any this viewer fell behind on; `None` once the tab is closed.
    pub async fn frame(&mut self) -> Option<Frame> {
        loop {
            match self.frames.recv().await {
                Ok(frame) => return Some(frame),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// The viewer's area changed: the page is laid out to it and frames come at its size.
    pub fn resize(&mut self, viewport: Viewport) {
        self.viewport = viewport;
        lock(&self.tab.viewers).set(self.id, viewport);
        let _ = self.tab.sync.send(());
    }

    #[must_use]
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// The tab this viewer shows.
    #[must_use]
    pub fn tab_id(&self) -> &str {
        &self.tab.target_id
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        lock(&self.tab.viewers).open.remove(&self.id);
        // A closed tab's task is gone, and so is the screencast.
        let _ = self.tab.sync.send(());
    }
}

/// The user's tabs on one connection to the browser. A new connection (the browser restarted)
/// starts a new session: the old one's tabs went with the browser.
#[derive(Debug)]
pub struct TabSession {
    cdp: Arc<Cdp>,
    tabs: Mutex<HashMap<String, Arc<Tab>>>,
    next_viewer: AtomicU64,
}

impl TabSession {
    /// Take over `cdp` for the user's tabs, told of title and address changes.
    ///
    /// # Errors
    /// When the browser refuses `Target.setDiscoverTargets`.
    pub async fn new(cdp: Arc<Cdp>) -> Result<Self, TabError> {
        cdp.send(
            None,
            "Target.setDiscoverTargets",
            json!({ "discover": true }),
        )
        .await?;
        Ok(Self {
            cdp,
            tabs: Mutex::default(),
            next_viewer: AtomicU64::new(1),
        })
    }

    /// Connect to the browser listening on `port` (its `DevToolsActivePort`).
    ///
    /// # Errors
    /// When the port does not answer, or the browser refuses the session.
    pub async fn connect_port(port: u16) -> Result<Self, TabError> {
        Self::new(Arc::new(Cdp::connect_port(port).await?)).await
    }

    /// Whether the connection is still up.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.cdp.is_open()
    }

    /// Open `url` (http or https) in a new tab of its own window, behind the user's, and return
    /// the tab's id. It comes back before the page has loaded: [`Self::state`] follows it.
    ///
    /// # Errors
    /// [`TabError::Url`] for another scheme, or when the browser refuses the tab.
    pub async fn open(&self, url: &str) -> Result<String, TabError> {
        let url = http_url(url)?;
        // A window of its own: a tab behind another tab is hidden, and Chrome stops drawing it.
        let created = self
            .cdp
            .send(
                None,
                "Target.createTarget",
                json!({ "url": "about:blank", "newWindow": true, "background": true }),
            )
            .await?;
        let target_id = string_at(&created, "Target.createTarget", "targetId")?;
        let attached = self
            .cdp
            .send(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await;
        let session_id = match attached
            .map_err(TabError::from)
            .and_then(|reply| string_at(&reply, "Target.attachToTarget", "sessionId"))
        {
            Ok(session_id) => session_id,
            Err(err) => {
                self.close_target(&target_id).await;
                return Err(err);
            }
        };
        let (sync, wants) = mpsc::unbounded_channel();
        let tab = Arc::new(Tab::new(
            target_id.clone(),
            session_id,
            TabState {
                url: url.clone(),
                loading: true,
                ..TabState::default()
            },
            sync,
            false,
        ));
        // Listening before `Page.enable`, so no event of the first load is missed.
        let events = self.cdp.subscribe();
        let task = tokio::spawn(run(Arc::clone(&self.cdp), Arc::clone(&tab), events, wants));
        *lock(&tab.task) = Some(task.abort_handle());
        let started = async {
            self.cdp
                .send(Some(&tab.session_id), "Page.enable", json!({}))
                .await?;
            self.cdp
                .send(
                    Some(&tab.session_id),
                    "Page.navigate",
                    json!({ "url": url }),
                )
                .await
        };
        if let Err(err) = started.await {
            tab.finish();
            self.close_target(&target_id).await;
            return Err(err.into());
        }
        lock(&self.tabs).insert(target_id.clone(), tab);
        Ok(target_id)
    }

    /// Watch the page target `target_id`, which someone else (an agent) opened, so it can be
    /// [subscribed](Self::subscribe) to as a viewer: its address and title are followed and its
    /// frames relayed, but nothing about the page is changed. Watching one already watched (or
    /// one of the user's tabs) is that tab.
    ///
    /// # Errors
    /// [`TabError::NoTab`] when the browser has no such page, or the browser refuses the session.
    pub async fn watch(&self, target_id: &str) -> Result<(), TabError> {
        if self.tab(target_id).is_ok() {
            return Ok(());
        }
        let attached = self
            .cdp
            .send(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await
            .map_err(|_| TabError::NoTab(target_id.to_owned()))?;
        let session_id = string_at(&attached, "Target.attachToTarget", "sessionId")?;
        let (sync, wants) = mpsc::unbounded_channel();
        let tab = Arc::new(Tab::new(
            target_id.to_owned(),
            session_id,
            TabState::default(),
            sync,
            true,
        ));
        let events = self.cdp.subscribe();
        let task = tokio::spawn(run(Arc::clone(&self.cdp), Arc::clone(&tab), events, wants));
        *lock(&tab.task) = Some(task.abort_handle());
        if let Err(err) = self
            .cdp
            .send(Some(&tab.session_id), "Page.enable", json!({}))
            .await
        {
            self.detach(&tab).await;
            return Err(err.into());
        }
        refresh(&self.cdp, &tab).await;
        let raced = {
            let mut tabs = lock(&self.tabs);
            let taken = tabs
                .get(target_id)
                .is_some_and(|other| !other.state.borrow().closed);
            if !taken {
                tabs.insert(target_id.to_owned(), Arc::clone(&tab));
            }
            taken
        };
        // Another call watched it meanwhile: that one is kept.
        if raced {
            self.detach(&tab).await;
        }
        Ok(())
    }

    /// Stop watching a [watched](Self::watch) tab once no viewer is left: `otd`'s session leaves
    /// it, and the tab stays open for whoever opened it. Nothing for the user's own tabs.
    pub async fn release(&self, id: &str) {
        let tab = {
            let mut tabs = lock(&self.tabs);
            let idle = tabs
                .get(id)
                .is_some_and(|tab| tab.watch_only && lock(&tab.viewers).open.is_empty());
            if idle { tabs.remove(id) } else { None }
        };
        if let Some(tab) = tab {
            self.detach(&tab).await;
        }
    }

    async fn detach(&self, tab: &Tab) {
        tab.finish();
        // A session that is already gone is detached all the same.
        let _ = self
            .cdp
            .send(
                None,
                "Target.detachFromTarget",
                json!({ "sessionId": tab.session_id }),
            )
            .await;
    }

    /// The open tabs' ids.
    #[must_use]
    pub fn tab_ids(&self) -> Vec<String> {
        let mut tabs = lock(&self.tabs);
        tabs.retain(|_, tab| !tab.state.borrow().closed);
        tabs.keys().cloned().collect()
    }

    /// A tab's state, which changes as its page does.
    ///
    /// # Errors
    /// [`TabError::NoTab`] for a tab that is not open.
    pub fn state(&self, id: &str) -> Result<watch::Receiver<TabState>, TabError> {
        Ok(self.tab(id)?.state.subscribe())
    }

    /// Start showing a tab in a viewer of `viewport`. The first viewer starts the screencast.
    ///
    /// # Errors
    /// [`TabError::NoTab`] for a tab that is not open.
    pub fn subscribe(&self, id: &str, viewport: Viewport) -> Result<Viewer, TabError> {
        let tab = self.tab(id)?;
        let frames = lock(&tab.frames)
            .as_ref()
            .map(broadcast::Sender::subscribe)
            .ok_or_else(|| TabError::NoTab(id.to_owned()))?;
        let viewer = self.next_viewer.fetch_add(1, Ordering::SeqCst);
        lock(&tab.viewers).set(viewer, viewport);
        let _ = tab.sync.send(());
        Ok(Viewer {
            id: viewer,
            viewport,
            frames,
            tab,
        })
    }

    /// The tab's frames, without joining its viewers: they come only while someone views the
    /// tab, at that viewer's size, and the receiver closes when the tab does. A recording reads
    /// them this way, so it never changes how the page is laid out.
    ///
    /// # Errors
    /// [`TabError::NoTab`] for a tab that is not open.
    pub fn frames(&self, id: &str) -> Result<broadcast::Receiver<Frame>, TabError> {
        let tab = self.tab(id)?;
        lock(&tab.frames)
            .as_ref()
            .map(broadcast::Sender::subscribe)
            .ok_or_else(|| TabError::NoTab(id.to_owned()))
    }

    /// Load `url` (http or https) in a tab.
    ///
    /// # Errors
    /// [`TabError::Url`] for another scheme, [`TabError::NoTab`], or when the browser refuses.
    pub async fn navigate(&self, id: &str, url: &str) -> Result<(), TabError> {
        let url = http_url(url)?;
        let tab = self.tab(id)?;
        tab.update(|state| {
            state.url.clone_from(&url);
            state.loading = true;
        });
        self.cdp
            .send(
                Some(&tab.session_id),
                "Page.navigate",
                json!({ "url": url }),
            )
            .await?;
        Ok(())
    }

    /// Go back one page; nothing when there is none.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn back(&self, id: &str) -> Result<(), TabError> {
        self.go(id, -1).await
    }

    /// Go forward one page; nothing when there is none.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn forward(&self, id: &str) -> Result<(), TabError> {
        self.go(id, 1).await
    }

    async fn go(&self, id: &str, step: i64) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        let history = self
            .cdp
            .send(
                Some(&tab.session_id),
                "Page.getNavigationHistory",
                json!({}),
            )
            .await?;
        let current = history
            .get("currentIndex")
            .and_then(Value::as_i64)
            .ok_or(TabError::Reply("Page.getNavigationHistory", "currentIndex"))?;
        let entry = usize::try_from(current + step).ok().and_then(|index| {
            history
                .get("entries")
                .and_then(Value::as_array)
                .and_then(|entries| entries.get(index))
        });
        let Some(entry_id) = entry
            .and_then(|entry| entry.get("id"))
            .and_then(Value::as_i64)
        else {
            return Ok(());
        };
        self.cdp
            .send(
                Some(&tab.session_id),
                "Page.navigateToHistoryEntry",
                json!({ "entryId": entry_id }),
            )
            .await?;
        Ok(())
    }

    /// Load the tab's page again.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn reload(&self, id: &str) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        self.cdp
            .send(Some(&tab.session_id), "Page.reload", json!({}))
            .await?;
        Ok(())
    }

    /// Stop the tab's page loading.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn stop(&self, id: &str) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        self.cdp
            .send(Some(&tab.session_id), "Page.stopLoading", json!({}))
            .await?;
        tab.update(|state| state.loading = false);
        Ok(())
    }

    /// A mouse event from a viewer of `viewport`.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn mouse(&self, id: &str, viewport: Viewport, mouse: Mouse) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        let (x, y) = tab.page_point(viewport, mouse.x, mouse.y);
        let kind = match mouse.kind {
            MouseKind::Move => "mouseMoved",
            MouseKind::Press => "mousePressed",
            MouseKind::Release => "mouseReleased",
        };
        let mut event = json!({
            "type": kind, "x": x, "y": y,
            "button": mouse.button.name(), "modifiers": mouse.modifiers,
        });
        if mouse.kind != MouseKind::Move {
            event["clickCount"] = json!(mouse.click_count.max(1));
        }
        self.cdp
            .send(Some(&tab.session_id), "Input.dispatchMouseEvent", event)
            .await?;
        Ok(())
    }

    /// A scroll from a viewer of `viewport`.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn wheel(&self, id: &str, viewport: Viewport, wheel: Wheel) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        let (x, y) = tab.page_point(viewport, wheel.x, wheel.y);
        let (delta_x, delta_y) = tab.page_point(viewport, wheel.delta_x, wheel.delta_y);
        self.cdp
            .send(
                Some(&tab.session_id),
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel", "x": x, "y": y,
                    "deltaX": delta_x, "deltaY": delta_y, "modifiers": wheel.modifiers,
                }),
            )
            .await?;
        Ok(())
    }

    /// A key event.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn key(&self, id: &str, key: &Key) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        let kind = match key.kind {
            KeyKind::Down => "keyDown",
            KeyKind::Up => "keyUp",
            KeyKind::RawDown => "rawKeyDown",
            KeyKind::Char => "char",
        };
        let mut event = json!({
            "type": kind, "key": key.key, "code": key.code, "modifiers": key.modifiers,
        });
        if let Some(text) = &key.text {
            event["text"] = json!(text);
            event["unmodifiedText"] = json!(text);
        }
        if let Some(code) = key.key_code {
            event["windowsVirtualKeyCode"] = json!(code);
            event["nativeVirtualKeyCode"] = json!(code);
        }
        self.cdp
            .send(Some(&tab.session_id), "Input.dispatchKeyEvent", event)
            .await?;
        Ok(())
    }

    /// Type `text` where the page's focus is, as an input method would.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn text(&self, id: &str, text: &str) -> Result<(), TabError> {
        let tab = self.tab(id)?;
        self.cdp
            .send(
                Some(&tab.session_id),
                "Input.insertText",
                json!({ "text": text }),
            )
            .await?;
        Ok(())
    }

    /// Find `query` on the tab's page and in its same-origin frames: every match is highlighted,
    /// match `index` (counted from 0 through the frames, the page first) is marked and scrolled
    /// into view, and the count comes back. An `index` past the last match marks the first. An
    /// empty query clears the highlights, as a navigation does.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses or the page's script fails.
    pub async fn find(&self, id: &str, query: &str, index: u32) -> Result<Found, TabError> {
        let tab = self.tab(id)?;
        tab.finding.store(!query.is_empty(), Ordering::SeqCst);
        find::find(&self.cdp, &tab.session_id, query, index).await
    }

    /// Evaluate `expression` in a fresh isolated world named `world` of the tab's main frame: the
    /// page's own scripts never see it. Its value, a promise's once it settles.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses or the script throws.
    pub async fn evaluate_isolated(
        &self,
        id: &str,
        world: &str,
        expression: &str,
    ) -> Result<Value, TabError> {
        let tab = self.tab(id)?;
        find::run_in(
            &self.cdp,
            &tab.session_id,
            &tab.target_id,
            world,
            expression,
        )
        .await
    }

    /// A viewer's point on a page shown at `viewport`, in the page's CSS pixels: where input there
    /// lands.
    ///
    /// # Errors
    /// [`TabError::NoTab`].
    pub fn page_point(
        &self,
        id: &str,
        viewport: Viewport,
        x: f64,
        y: f64,
    ) -> Result<(f64, f64), TabError> {
        Ok(self.tab(id)?.page_point(viewport, x, y))
    }

    /// While `cleanup` is set, run its expression in an isolated world of that name when the
    /// page next navigates within its document (a new document needs none); `None` forgets it.
    ///
    /// # Errors
    /// [`TabError::NoTab`].
    pub fn set_navigation_cleanup(
        &self,
        id: &str,
        cleanup: Option<(String, String)>,
    ) -> Result<(), TabError> {
        *lock(&self.tab(id)?.cleanup) = cleanup;
        Ok(())
    }

    /// A PNG of the page's area at (`x`, `y`), `width` × `height` CSS pixels from the document's
    /// top left, at one image pixel per CSS pixel; base64.
    ///
    /// # Errors
    /// [`TabError::NoTab`], or when the browser refuses.
    pub async fn capture(
        &self,
        id: &str,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> Result<String, TabError> {
        let tab = self.tab(id)?;
        let reply = self
            .cdp
            .send(
                Some(&tab.session_id),
                "Page.captureScreenshot",
                json!({
                    "format": "png",
                    "clip": { "x": x, "y": y, "width": width, "height": height, "scale": 1 },
                }),
            )
            .await?;
        string_at(&reply, "Page.captureScreenshot", "data")
    }

    /// Close a tab: its viewers' streams end. Closing one that is already gone is not an error. A
    /// [watched](Self::watch) tab is only detached from: it is not `otd`'s to close.
    pub async fn close(&self, id: &str) {
        let tab = lock(&self.tabs).remove(id);
        if let Some(tab) = tab {
            if tab.watch_only {
                self.detach(&tab).await;
                return;
            }
            tab.finish();
            self.close_target(&tab.target_id).await;
        }
    }

    async fn close_target(&self, target_id: &str) {
        // A target that is already gone is closed all the same.
        let _ = self
            .cdp
            .send(None, "Target.closeTarget", json!({ "targetId": target_id }))
            .await;
    }

    fn tab(&self, id: &str) -> Result<Arc<Tab>, TabError> {
        lock(&self.tabs)
            .get(id)
            .filter(|tab| !tab.state.borrow().closed)
            .cloned()
            .ok_or_else(|| TabError::NoTab(id.to_owned()))
    }
}

impl Drop for TabSession {
    fn drop(&mut self) {
        for tab in lock(&self.tabs).values() {
            tab.finish();
        }
    }
}

/// `raw`, trimmed, when it is an http or https address.
/// `raw` trimmed, when it is an http or https address with a host part and no whitespace.
///
/// # Errors
/// [`TabError::Url`] otherwise.
pub fn http_url(raw: &str) -> Result<String, TabError> {
    let url = raw.trim();
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    match rest {
        Some(rest) if !rest.is_empty() && !url.contains(char::is_whitespace) => Ok(url.to_owned()),
        _ => Err(TabError::Url(raw.to_owned())),
    }
}

fn string_at(reply: &Value, method: &'static str, key: &'static str) -> Result<String, TabError> {
    reply
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(TabError::Reply(method, key))
}

/// A tab's task: follows its page, relays and acknowledges frames, and keeps the screencast in
/// line with its viewers. Ends with the connection.
async fn run(
    cdp: Arc<Cdp>,
    tab: Arc<Tab>,
    mut events: broadcast::Receiver<Event>,
    mut wants: mpsc::UnboundedReceiver<()>,
) {
    let mut cast: Option<Cast> = None;
    // The colour scheme set on the page; it outlives a screencast.
    let mut dark: Option<bool> = None;
    // The new windows this tab opened, already closed.
    let mut popups: HashSet<String> = HashSet::new();
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Ok(event) => {
                    if !tab.watch_only {
                        catch_popup(&cdp, &tab, &event, &mut popups).await;
                    }
                    if !on_event(&cdp, &tab, &event).await {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => refresh(&cdp, &tab).await,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            want = wants.recv() => {
                if want.is_none() {
                    break;
                }
                // Several changes at once need one look.
                while wants.try_recv().is_ok() {}
                let wanted = lock(&tab.viewers).cast();
                if let Some(wanted) = wanted
                    && !tab.watch_only
                    && wanted.layout.dark != dark
                {
                    dark = wanted.layout.dark;
                    let _ = emulate_scheme(&cdp, &tab.session_id, dark).await;
                }
                cast = recast(&cdp, &tab.session_id, cast, wanted, !tab.watch_only).await;
            }
        }
    }
    lock(&tab.task).take();
    tab.finish();
}

/// Show the page in `dark` (`prefers-color-scheme`), or with the browser's own scheme for `None`.
async fn emulate_scheme(cdp: &Cdp, session: &str, dark: Option<bool>) -> Result<Value, cdp::Error> {
    let value = match dark {
        Some(true) => "dark",
        Some(false) => "light",
        None => "",
    };
    cdp.send(
        Some(session),
        "Emulation.setEmulatedMedia",
        json!({ "features": [{ "name": "prefers-color-scheme", "value": value }] }),
    )
    .await
}

/// A page this tab opened in a new window: close the window and add its address to the tab's
/// [`TabState::popups`]. A window opened blank is caught once it has an address.
async fn catch_popup(cdp: &Cdp, tab: &Tab, event: &Event, caught: &mut HashSet<String>) {
    if event.session_id.is_some()
        || !matches!(
            event.method.as_str(),
            "Target.targetCreated" | "Target.targetInfoChanged"
        )
    {
        return;
    }
    let info = |key: &str| {
        event
            .params
            .pointer(&format!("/targetInfo/{key}"))
            .and_then(Value::as_str)
    };
    let (Some(target), Some(url)) = (info("targetId"), info("url")) else {
        return;
    };
    if info("openerId") != Some(&tab.target_id)
        || info("type") != Some("page")
        || target == tab.target_id
        || http_url(url).is_err()
        || !caught.insert(target.to_owned())
    {
        return;
    }
    let url = url.to_owned();
    let _ = cdp
        .send(None, "Target.closeTarget", json!({ "targetId": target }))
        .await;
    tab.update(|state| {
        state.popups.push(url);
        let extra = state.popups.len().saturating_sub(POPUPS_KEPT);
        state.popups.drain(..extra);
        state.popup_count += 1;
    });
}

/// Bring the screencast from `now` to `wanted`, returning what is running after. The page is laid
/// out to the newest viewer only when `lay_out` (never a watched tab's).
async fn recast(
    cdp: &Cdp,
    session: &str,
    now: Option<Cast>,
    wanted: Option<Cast>,
    lay_out: bool,
) -> Option<Cast> {
    if now == wanted {
        return now;
    }
    if now.is_some() {
        // Stopped first: a second `startScreencast` keeps the first one's size.
        let _ = cdp
            .send(Some(session), "Page.stopScreencast", json!({}))
            .await;
    }
    let wanted = wanted?;
    if lay_out && now.map(|cast| cast.layout) != Some(wanted.layout) {
        let layout = wanted.layout;
        let _ = cdp
            .send(
                Some(session),
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": layout.width.round(), "height": layout.height.round(),
                    "deviceScaleFactor": layout.scale, "mobile": layout.mobile,
                }),
            )
            .await;
    }
    let started = cdp
        .send(
            Some(session),
            "Page.startScreencast",
            json!({
                "format": "jpeg", "quality": FRAME_QUALITY,
                "maxWidth": wanted.max_width, "maxHeight": wanted.max_height,
                "everyNthFrame": 1,
            }),
        )
        .await;
    started.ok().map(|_| wanted)
}

/// Handle one event; `false` once the tab is gone.
async fn on_event(cdp: &Arc<Cdp>, tab: &Tab, event: &Event) -> bool {
    let params = &event.params;
    if event.session_id.is_none() {
        let target = |path: &str| params.pointer(path).and_then(Value::as_str);
        return match event.method.as_str() {
            "Target.targetInfoChanged"
                if target("/targetInfo/targetId") == Some(&tab.target_id) =>
            {
                let url = target("/targetInfo/url").unwrap_or_default().to_owned();
                let title = target("/targetInfo/title").unwrap_or_default().to_owned();
                tab.update(|state| {
                    if !url.is_empty() && url != "about:blank" {
                        state.url = url;
                    }
                    state.title = title;
                });
                true
            }
            "Target.targetDestroyed" => target("/targetId") != Some(&tab.target_id),
            "Target.detachedFromTarget" => target("/sessionId") != Some(&tab.session_id),
            _ => true,
        };
    }
    if event.session_id.as_deref() != Some(&tab.session_id) {
        return true;
    }
    let main_frame =
        |path: &str| params.pointer(path).and_then(Value::as_str) == Some(&tab.target_id);
    match event.method.as_str() {
        "Page.screencastFrame" => {
            let data = params
                .get("data")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let number = |key: &str| {
                params
                    .pointer(&format!("/metadata/{key}"))
                    .and_then(Value::as_f64)
            };
            let page_width = number("deviceWidth").unwrap_or(0.0);
            let page_height = number("deviceHeight").unwrap_or(0.0);
            if page_width > 0.0 && page_height > 0.0 {
                *lock(&tab.page) = Some((page_width, page_height));
            }
            if let Some(frames) = lock(&tab.frames).as_ref() {
                // No viewer between the last one leaving and the stop is a normal state.
                let _ = frames.send(Frame {
                    data: Arc::from(data),
                    page_width,
                    page_height,
                    timestamp: number("timestamp"),
                });
            }
            // The browser sends the next frame only once this one is acknowledged.
            if let Some(frame) = params.get("sessionId").cloned() {
                let cdp = Arc::clone(cdp);
                let session = tab.session_id.clone();
                tokio::spawn(async move {
                    let _ = cdp
                        .send(
                            Some(&session),
                            "Page.screencastFrameAck",
                            json!({ "sessionId": frame }),
                        )
                        .await;
                });
            }
        }
        "Page.frameStartedLoading" if main_frame("/frameId") => {
            tab.update(|state| state.loading = true);
        }
        "Page.frameStoppedLoading" if main_frame("/frameId") => {
            tab.update(|state| state.loading = false);
            refresh(cdp, tab).await;
        }
        "Page.loadEventFired" => {
            tab.update(|state| state.loading = false);
            refresh(cdp, tab).await;
        }
        "Page.frameNavigated" if params.pointer("/frame/parentId").is_none() => {
            // A new document: the old one's highlights and overlay went with it.
            tab.finding.store(false, Ordering::SeqCst);
            lock(&tab.cleanup).take();
            refresh(cdp, tab).await;
        }
        "Page.navigatedWithinDocument" if main_frame("/frameId") => {
            if tab.finding.swap(false, Ordering::SeqCst) {
                let cdp = Arc::clone(cdp);
                let session = tab.session_id.clone();
                tokio::spawn(async move {
                    let _ = find::find(&cdp, &session, "", 0).await;
                });
            }
            if let Some((world, expression)) = lock(&tab.cleanup).take() {
                let cdp = Arc::clone(cdp);
                let (session, frame) = (tab.session_id.clone(), tab.target_id.clone());
                tokio::spawn(async move {
                    let _ = find::run_in(&cdp, &session, &frame, &world, &expression).await;
                });
            }
            refresh(cdp, tab).await;
        }
        "Inspector.detached" | "Inspector.targetCrashed" => return false,
        _ => {}
    }
    true
}

/// Read the tab's address, title and back and forward from its navigation history.
async fn refresh(cdp: &Cdp, tab: &Tab) {
    let Ok(history) = cdp
        .send(
            Some(&tab.session_id),
            "Page.getNavigationHistory",
            json!({}),
        )
        .await
    else {
        return;
    };
    let entries = history
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let Some(index) = history
        .get("currentIndex")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
    else {
        return;
    };
    let Some(entry) = entries.get(index) else {
        return;
    };
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (url, title) = (text("url"), text("title"));
    tab.update(|state| {
        if !url.is_empty() && url != "about:blank" {
            state.url = url;
        }
        state.title = title;
        state.can_go_back = index > 0;
        state.can_go_forward = index + 1 < entries.len();
    });
}

#[cfg(test)]
mod tests;
