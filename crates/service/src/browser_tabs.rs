//! `browser.tabs.*` (plan 01a27bad): a thread's browser tabs, kept in `chat_browser_tabs` and
//! streamed from the dedicated profile's browser over otd's own DevTools connection
//! ([`Service::browser_tabs`], `ot_browser::tabs`).
//!
//! A kept tab is opened in the browser lazily: when a client streams it (or goes back, forward or
//! reloads it). Each open tab has a watcher that records the page's address and title as they
//! change and tells `browser.tabs.subscribe` followers; when the tab goes from the browser (closed
//! there, or the browser quit) it drops out of the open set and opens again on the next stream.
//!
//! A paired phone may call every method here, as the user's own device; agents may not (they are
//! in `AGENT_DENIED`). Nothing here reads cookies, storage or the profile folder.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use jsonrpsee::types::ErrorObjectOwned;
use ot_api::domain::{BrowserTabId, ChatId, NewWindowTarget, SettingKey, new_window_target};
use ot_api::{
    ApiError, BrowserFound, BrowserInput, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind,
    BrowserTab, BrowserTabLive, BrowserTabStream, BrowserTabs, BrowserViewport, RpcResult,
};
use ot_browser::tabs::{
    Key, KeyKind, Mouse, MouseButton, MouseKind, TabError, TabSession, TabState, Viewer, Viewport,
    Wheel, http_url,
};
use ot_store::Store;
use tokio::sync::{broadcast, mpsc, watch};
use tokio::task::AbortHandle;

use crate::Service;
use crate::browser_record::{Press, key_press};
use crate::rpc::store_error;

/// The open tabs, the streams' resize channels, and the change feed `browser.tabs.subscribe`
/// follows.
#[derive(Debug)]
pub(crate) struct UserTabs {
    /// Kept tabs that are open in the browser now, by their kept id.
    live: tokio::sync::Mutex<HashMap<BrowserTabId, Live>>,
    /// A chat whose tabs changed.
    changed: broadcast::Sender<ChatId>,
    /// Each open stream's resize channel, by the `viewer` its `attached` named.
    viewers: Mutex<HashMap<u64, (BrowserTabId, mpsc::UnboundedSender<Viewport>)>>,
    next_viewer: AtomicU64,
}

impl Default for UserTabs {
    fn default() -> Self {
        Self {
            live: tokio::sync::Mutex::default(),
            changed: broadcast::channel(64).0,
            viewers: Mutex::default(),
            next_viewer: AtomicU64::new(1),
        }
    }
}

#[derive(Debug)]
struct Live {
    chat_id: ChatId,
    session: Arc<TabSession>,
    /// The browser's id for the tab, which a reopen changes.
    target: String,
    watcher: AbortHandle,
}

impl Live {
    fn state(&self) -> Option<TabState> {
        if !self.session.is_open() {
            return None;
        }
        let state = self.session.state(&self.target).ok()?;
        let state = state.borrow().clone();
        (!state.closed).then_some(state)
    }

    async fn close(self) {
        self.watcher.abort();
        self.session.close(&self.target).await;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn live_of(state: &TabState) -> BrowserTabLive {
    BrowserTabLive {
        loading: state.loading,
        can_go_back: state.can_go_back,
        can_go_forward: state.can_go_forward,
        bot_check: state.bot_check,
    }
}

pub(crate) fn tab_error(err: TabError) -> ErrorObjectOwned {
    match err {
        TabError::Url(_) => ApiError::Invalid(err.to_string()),
        TabError::NoTab(_) => {
            ApiError::Invalid("the tab is not open in the browser: show it first".to_owned())
        }
        TabError::Cdp(_) | TabError::Reply(..) | TabError::Script(_) => {
            ApiError::Internal(err.to_string())
        }
    }
    .into()
}

fn checked_url(url: &str) -> RpcResult<String> {
    http_url(url).map_err(tab_error)
}

pub(crate) fn viewport(viewport: BrowserViewport) -> RpcResult<Viewport> {
    let positive = |side: f64| side.is_finite() && side > 0.0;
    if !(positive(viewport.width) && positive(viewport.height) && positive(viewport.scale)) {
        return Err(ApiError::Invalid(
            "a viewport's width, height and scale must be positive numbers".to_owned(),
        )
        .into());
    }
    Ok(Viewport {
        width: viewport.width,
        height: viewport.height,
        scale: viewport.scale,
        mobile: viewport.mobile,
        dark: viewport
            .color_scheme
            .map(|scheme| scheme == ot_api::BrowserColorScheme::Dark),
    })
}

/// Follow an open tab's page: record its address and title, tell followers, and leave the open
/// set when it goes from the browser.
async fn watch_tab(
    store: Store,
    tabs: Arc<UserTabs>,
    id: BrowserTabId,
    chat_id: ChatId,
    target: String,
    mut state: watch::Receiver<TabState>,
) {
    // New windows the page opened before this watch are not this watch's to open.
    let mut popups_seen = state.borrow().popup_count;
    loop {
        let (url, title, closed, popups) = {
            let now = state.borrow_and_update();
            let new = usize::try_from(now.popup_count - popups_seen).unwrap_or(usize::MAX);
            popups_seen = now.popup_count;
            let popups: Vec<String> = now
                .popups
                .iter()
                .skip(now.popups.len().saturating_sub(new))
                .cloned()
                .collect();
            (now.url.clone(), now.title.clone(), now.closed, popups)
        };
        if closed {
            break;
        }
        if !popups.is_empty() {
            open_popups(&store, &tabs, id, chat_id, &target, popups).await;
        }
        if http_url(&url).is_ok()
            && let Err(err) = store.set_browser_tab_page(id, &url, &title).await
        {
            tracing::warn!(%err, "could not record a browser tab's page");
        }
        let _ = tabs.changed.send(chat_id);
        if state.changed().await.is_err() {
            break;
        }
    }
    {
        let mut live = tabs.live.lock().await;
        if live.get(&id).is_some_and(|open| open.target == target) {
            live.remove(&id);
        }
    }
    let _ = tabs.changed.send(chat_id);
}

/// Open the pages a tab asked for in new windows where `browser.newWindowTarget` says: each in a
/// new tab of the chat, selected, or the last one in the tab itself.
async fn open_popups(
    store: &Store,
    tabs: &UserTabs,
    id: BrowserTabId,
    chat_id: ChatId,
    target: &str,
    urls: Vec<String>,
) {
    let target_setting = store
        .resolve_setting(SettingKey::BrowserNewWindowTarget, None)
        .await
        .map(|resolved| new_window_target(&resolved.value))
        .unwrap_or_default();
    match target_setting {
        NewWindowTarget::SameTab => {
            let Some(url) = urls.last() else {
                return;
            };
            let session = tabs
                .live
                .lock()
                .await
                .get(&id)
                .map(|open| Arc::clone(&open.session));
            if let Some(session) = session
                && let Err(err) = session.navigate(target, url).await
            {
                tracing::warn!(%err, "could not open a new window's page in its tab");
            }
        }
        NewWindowTarget::NewTab => {
            for url in urls {
                if let Err(err) = store.add_browser_tab(chat_id, &url).await {
                    tracing::warn!(%err, "could not open a new window's page in a new tab");
                }
            }
            let _ = tabs.changed.send(chat_id);
        }
    }
}

impl Service {
    fn tabs_changed(&self, chat_id: ChatId) {
        let _ = self.user_tabs.changed.send(chat_id);
    }

    /// A chat's kept tabs, with how the open ones are doing.
    async fn browser_tabs_of(&self, chat_id: ChatId) -> RpcResult<BrowserTabs> {
        let mut tabs = self
            .store
            .browser_tabs(chat_id)
            .await
            .map_err(store_error)?;
        let live = self.user_tabs.live.lock().await;
        for tab in &mut tabs {
            tab.live = live
                .get(&tab.id)
                .and_then(Live::state)
                .map(|state| live_of(&state));
        }
        Ok(BrowserTabs { chat_id, tabs })
    }

    /// The tab's session and browser id while it is open in the browser.
    pub(crate) async fn open_tab(&self, id: BrowserTabId) -> Option<(Arc<TabSession>, String)> {
        let live = self.user_tabs.live.lock().await;
        live.get(&id)
            .filter(|open| open.state().is_some())
            .map(|open| (Arc::clone(&open.session), open.target.clone()))
    }

    /// The tab's session and browser id, opening it in the browser at its kept address when it
    /// is not open: the first time since otd started, or after the browser quit.
    async fn ensure_tab(&self, id: BrowserTabId) -> RpcResult<(Arc<TabSession>, String)> {
        let kept = self.store.browser_tab(id).await.map_err(store_error)?;
        let mut live = self.user_tabs.live.lock().await;
        if let Some(open) = live.get(&id)
            && open.state().is_some()
        {
            return Ok((Arc::clone(&open.session), open.target.clone()));
        }
        if let Some(gone) = live.remove(&id) {
            gone.close().await;
        }
        // The thread's profile, as its agent's browser uses (plan 01a27bad-f70c).
        let profile = self.chat_browser_profile(kept.chat_id).await?;
        let session = self.browser_tabs(profile).await?;
        let target = session.open(&kept.url).await.map_err(tab_error)?;
        let state = session.state(&target).map_err(tab_error)?;
        let watcher = tokio::spawn(watch_tab(
            self.store.clone(),
            Arc::clone(&self.user_tabs),
            id,
            kept.chat_id,
            target.clone(),
            state,
        ))
        .abort_handle();
        live.insert(
            id,
            Live {
                chat_id: kept.chat_id,
                session: Arc::clone(&session),
                target: target.clone(),
                watcher,
            },
        );
        drop(live);
        // Closed (or its thread archived) while it opened: it goes again.
        if self.store.browser_tab(id).await.is_err() {
            self.close_live_tabs(|tab, _| *tab == id).await;
            return Err(ApiError::NotFound("browser tab".to_owned()).into());
        }
        self.tabs_changed(kept.chat_id);
        Ok((session, target))
    }

    /// Close the open tabs `which` picks, in the browser.
    async fn close_live_tabs(&self, which: impl Fn(&BrowserTabId, &Live) -> bool) {
        let closing: Vec<Live> = {
            let mut live = self.user_tabs.live.lock().await;
            let ids: Vec<BrowserTabId> = live
                .iter()
                .filter(|(id, open)| which(id, open))
                .map(|(id, _)| *id)
                .collect();
            ids.iter().filter_map(|id| live.remove(id)).collect()
        };
        for open in closing {
            open.close().await;
        }
    }

    /// A thread was archived or deleted: its kept tabs went with it (a trigger removes the rows),
    /// and its open ones close in the browser.
    pub(crate) async fn close_chat_browser_tabs(&self, chat_id: ChatId) {
        // The agent's tabs the user held are the agent's again (plan 01a27bad).
        self.hand_back_agent_tabs(ot_api::BrowserAgentOwner::Chat(chat_id))
            .await;
        self.close_live_tabs(|_, open| open.chat_id == chat_id)
            .await;
        self.tabs_changed(chat_id);
    }

    pub(crate) async fn browser_tabs_list_now(&self, chat_id: ChatId) -> RpcResult<BrowserTabs> {
        self.browser_tabs_of(chat_id).await
    }

    pub(crate) async fn browser_pages_create_now(&self) -> RpcResult<ChatId> {
        self.store.add_browser_page().await.map_err(store_error)
    }

    /// Remove a Browser page: its kept tabs go with it (a trigger), its open ones close in the
    /// browser.
    pub(crate) async fn browser_pages_remove_now(&self, page_id: ChatId) -> RpcResult<bool> {
        let removed = self
            .store
            .remove_browser_page(page_id)
            .await
            .map_err(store_error)?;
        self.close_live_tabs(|_, open| open.chat_id == page_id)
            .await;
        self.tabs_changed(page_id);
        Ok(removed)
    }

    pub(crate) async fn browser_tabs_open_now(
        &self,
        chat_id: ChatId,
        url: &str,
    ) -> RpcResult<BrowserTab> {
        let url = checked_url(url)?;
        let tab = self
            .store
            .add_browser_tab(chat_id, &url)
            .await
            .map_err(store_error)?;
        self.tabs_changed(chat_id);
        Ok(tab)
    }

    pub(crate) async fn browser_tabs_close_now(&self, id: BrowserTabId) -> RpcResult<BrowserTabs> {
        let chat_id = self
            .store
            .remove_browser_tab(id)
            .await
            .map_err(store_error)?;
        self.close_live_tabs(|tab, _| *tab == id).await;
        self.tabs_changed(chat_id);
        self.browser_tabs_of(chat_id).await
    }

    pub(crate) async fn browser_tabs_select_now(&self, id: BrowserTabId) -> RpcResult<BrowserTabs> {
        let chat_id = self
            .store
            .select_browser_tab(id)
            .await
            .map_err(store_error)?;
        self.tabs_changed(chat_id);
        self.browser_tabs_of(chat_id).await
    }

    pub(crate) async fn browser_tabs_move_now(
        &self,
        id: BrowserTabId,
        index: u32,
    ) -> RpcResult<BrowserTabs> {
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let chat_id = self
            .store
            .move_browser_tab(id, index)
            .await
            .map_err(store_error)?;
        self.tabs_changed(chat_id);
        self.browser_tabs_of(chat_id).await
    }

    pub(crate) async fn browser_tabs_navigate_now(
        &self,
        id: BrowserTabId,
        url: &str,
    ) -> RpcResult<()> {
        let url = checked_url(url)?;
        let kept = self.store.browser_tab(id).await.map_err(store_error)?;
        if let Some((session, target)) = self.open_tab(id).await {
            session.navigate(&target, &url).await.map_err(tab_error)?;
        }
        // Where it opens next, whether or not it is open now. The new page's title comes later.
        self.store
            .set_browser_tab_page(id, &url, "")
            .await
            .map_err(store_error)?;
        self.tabs_changed(kept.chat_id);
        Ok(())
    }

    pub(crate) async fn browser_tabs_back_now(&self, id: BrowserTabId) -> RpcResult<()> {
        let (session, target) = self.ensure_tab(id).await?;
        session.back(&target).await.map_err(tab_error)
    }

    pub(crate) async fn browser_tabs_forward_now(&self, id: BrowserTabId) -> RpcResult<()> {
        let (session, target) = self.ensure_tab(id).await?;
        session.forward(&target).await.map_err(tab_error)
    }

    pub(crate) async fn browser_tabs_reload_now(&self, id: BrowserTabId) -> RpcResult<()> {
        let (session, target) = self.ensure_tab(id).await?;
        session.reload(&target).await.map_err(tab_error)
    }

    pub(crate) async fn browser_tabs_stop_now(&self, id: BrowserTabId) -> RpcResult<()> {
        self.store.browser_tab(id).await.map_err(store_error)?;
        match self.open_tab(id).await {
            Some((session, target)) => session.stop(&target).await.map_err(tab_error),
            None => Ok(()),
        }
    }

    pub(crate) async fn browser_tabs_find_now(
        &self,
        id: BrowserTabId,
        query: &str,
        index: u32,
    ) -> RpcResult<BrowserFound> {
        self.store.browser_tab(id).await.map_err(store_error)?;
        let Some((session, target)) = self.open_tab(id).await else {
            // Nothing to clear on a page that is not open.
            if query.is_empty() {
                return Ok(BrowserFound::default());
            }
            return Err(tab_error(TabError::NoTab(id.to_string())));
        };
        let found = session
            .find(&target, query, index)
            .await
            .map_err(tab_error)?;
        Ok(BrowserFound {
            count: found.count,
            current: found.current,
        })
    }

    pub(crate) async fn browser_tabs_input_now(
        &self,
        id: BrowserTabId,
        shown: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()> {
        let shown = viewport(shown)?;
        self.store.browser_tab(id).await.map_err(store_error)?;
        let (session, target) = self
            .open_tab(id)
            .await
            .ok_or_else(|| tab_error(TabError::NoTab(id.to_string())))?;
        let press = self
            .recordings
            .recording(id)
            .then(|| recorded_press(&session, &target, shown, &input))
            .flatten();
        send_input(&session, &target, shown, input)
            .await
            .map_err(tab_error)?;
        if let Some(press) = press {
            self.recordings.press(id, press);
        }
        Ok(())
    }

    pub(crate) fn browser_tabs_resize_now(
        &self,
        id: BrowserTabId,
        viewer: u64,
        shown: BrowserViewport,
    ) -> RpcResult<()> {
        let shown = viewport(shown)?;
        let viewers = lock(&self.user_tabs.viewers);
        match viewers.get(&viewer) {
            Some((tab, resize)) if *tab == id && resize.send(shown).is_ok() => Ok(()),
            _ => Err(ApiError::NotFound("browser tab stream".to_owned()).into()),
        }
    }

    pub(crate) async fn browser_tabs_subscribe_now(
        &self,
        pending: PendingSubscriptionSink,
        chat_id: ChatId,
    ) -> SubscriptionResult {
        // Listening before the first list, so no change in between is missed.
        let mut changed = self.user_tabs.changed.subscribe();
        let first = match self.browser_tabs_of(chat_id).await {
            Ok(tabs) => tabs,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let sink = pending.accept().await?;
        sink.send(serde_json::value::to_raw_value(&first)?).await?;
        loop {
            let resend = tokio::select! {
                () = sink.closed() => return Ok(()),
                got = changed.recv() => match got {
                    Ok(chat) => chat == chat_id,
                    Err(broadcast::error::RecvError::Lagged(_)) => true,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
            };
            if !resend {
                continue;
            }
            // A chat that is gone ends the stream.
            let Ok(tabs) = self.browser_tabs_of(chat_id).await else {
                return Ok(());
            };
            sink.send(serde_json::value::to_raw_value(&tabs)?).await?;
        }
    }

    pub(crate) async fn browser_tabs_stream_now(
        &self,
        pending: PendingSubscriptionSink,
        id: BrowserTabId,
        shown: BrowserViewport,
    ) -> SubscriptionResult {
        let started = async {
            let shown = viewport(shown)?;
            let (session, target) = self.ensure_tab(id).await?;
            let state = session.state(&target).map_err(tab_error)?;
            let viewer = session.subscribe(&target, shown).map_err(tab_error)?;
            RpcResult::Ok((state, viewer))
        };
        let (mut state, mut viewer) = match started.await {
            Ok(started) => started,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let key = self.user_tabs.next_viewer.fetch_add(1, Ordering::SeqCst);
        let (resize, mut resized) = mpsc::unbounded_channel();
        lock(&self.user_tabs.viewers).insert(key, (id, resize));
        let _registered = Unregister {
            tabs: Arc::clone(&self.user_tabs),
            key,
        };
        let sink = pending.accept().await?;
        relay(
            &sink,
            key,
            &mut state,
            &mut viewer,
            &mut resized,
            std::future::pending(),
        )
        .await
    }
}

/// What a recording of the tab draws for `input`: a mouse press where it lands on the page, a
/// key going down, typed text; nothing for moves, releases and the wheel.
fn recorded_press(
    session: &TabSession,
    target: &str,
    shown: Viewport,
    input: &BrowserInput,
) -> Option<Press> {
    match input {
        BrowserInput::Mouse {
            event: BrowserMouseKind::Press,
            x,
            y,
            ..
        } => {
            let (x, y) = session.page_point(target, shown, *x, *y).ok()?;
            Some(Press::Click { x, y })
        }
        BrowserInput::Key {
            event: BrowserKeyKind::Down | BrowserKeyKind::RawDown,
            key,
            modifiers,
            ..
        } => key_press(key, *modifiers),
        BrowserInput::Text { text } if !text.is_empty() => Some(Press::Text(text.clone())),
        _ => None,
    }
}

/// The user's `input` to the open tab `target`, from a stream of it shown at `shown`.
pub(crate) async fn send_input(
    session: &TabSession,
    target: &str,
    shown: Viewport,
    input: BrowserInput,
) -> Result<(), TabError> {
    match input {
        BrowserInput::Mouse {
            event,
            x,
            y,
            button,
            click_count,
            modifiers,
        } => {
            let mouse = Mouse {
                kind: match event {
                    BrowserMouseKind::Move => MouseKind::Move,
                    BrowserMouseKind::Press => MouseKind::Press,
                    BrowserMouseKind::Release => MouseKind::Release,
                },
                x,
                y,
                button: match button {
                    BrowserMouseButton::None => MouseButton::None,
                    BrowserMouseButton::Left => MouseButton::Left,
                    BrowserMouseButton::Middle => MouseButton::Middle,
                    BrowserMouseButton::Right => MouseButton::Right,
                    BrowserMouseButton::Back => MouseButton::Back,
                    BrowserMouseButton::Forward => MouseButton::Forward,
                },
                click_count,
                modifiers,
            };
            session.mouse(target, shown, mouse).await
        }
        BrowserInput::Wheel {
            x,
            y,
            delta_x,
            delta_y,
            modifiers,
        } => {
            let wheel = Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            };
            session.wheel(target, shown, wheel).await
        }
        BrowserInput::Key {
            event,
            key,
            code,
            text,
            key_code,
            modifiers,
        } => {
            let key = Key {
                kind: match event {
                    BrowserKeyKind::Down => KeyKind::Down,
                    BrowserKeyKind::Up => KeyKind::Up,
                    BrowserKeyKind::RawDown => KeyKind::RawDown,
                    BrowserKeyKind::Char => KeyKind::Char,
                },
                key,
                code,
                text,
                key_code,
                modifiers,
            };
            session.key(target, &key).await
        }
        BrowserInput::Text { text } => session.text(target, &text).await,
    }
}

/// Send a tab's stream to `sink`: `attached` naming `key`, the page's state now and on every
/// change, and its frames, until the tab closes or `gone` resolves (then `closed`), or the
/// subscriber leaves. Resizes on `resized` reach the viewer.
pub(crate) async fn relay(
    sink: &jsonrpsee::SubscriptionSink,
    key: u64,
    state: &mut watch::Receiver<TabState>,
    viewer: &mut Viewer,
    resized: &mut mpsc::UnboundedReceiver<Viewport>,
    gone: impl std::future::Future<Output = ()>,
) -> SubscriptionResult {
    tokio::pin!(gone);
    let send = |item: &BrowserTabStream| serde_json::value::to_raw_value(item);
    sink.send(send(&BrowserTabStream::Attached { viewer: key })?)
        .await?;
    loop {
        let snapshot = state.borrow_and_update().clone();
        if snapshot.closed {
            break;
        }
        sink.send(send(&BrowserTabStream::State {
            url: snapshot.url.clone(),
            title: snapshot.title.clone(),
            live: live_of(&snapshot),
        })?)
        .await?;
        let page_changed = loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                () = &mut gone => break false,
                frame = viewer.frame() => match frame {
                    Some(frame) => {
                        sink.send(send(&BrowserTabStream::Frame {
                            data: frame.data.to_string(),
                            page_width: frame.page_width,
                            page_height: frame.page_height,
                            timestamp: frame.timestamp,
                        })?)
                        .await?;
                    }
                    None => break false,
                },
                changed = state.changed() => break changed.is_ok(),
                Some(shown) = resized.recv() => viewer.resize(shown),
            }
        };
        if !page_changed {
            break;
        }
    }
    sink.send(send(&BrowserTabStream::Closed)?).await?;
    Ok(())
}

/// Drops a stream's resize channel when the stream ends.
struct Unregister {
    tabs: Arc<UserTabs>,
    key: u64,
}

impl Drop for Unregister {
    fn drop(&mut self) {
        lock(&self.tabs.viewers).remove(&self.key);
    }
}

#[cfg(test)]
mod tests;
