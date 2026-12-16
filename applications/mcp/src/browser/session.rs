//! One `ot-mcp --browser` process's view of the browser: its connection and the tabs it opened.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_browser::cdp::{self, Cdp};
use ot_client::{BrowserAgentPresence, BrowserAgentTabReport, Client, OtApiClient, Subscription};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use tokio::task::AbortHandle;

use super::page::{self, Doc, Found, Lookup, Mode};
use crate::state::Shared;
use crate::support::ToolError;

/// How long a page is left to draw after it has loaded, for script-drawn pages.
const SETTLE: Duration = Duration::from_millis(750);
/// How long a navigation waits for the page's load event before going on with what has loaded.
const LOAD_WAIT: Duration = Duration::from_secs(30);
/// The longest a text result may be, and its default.
pub(super) const MAX_CHARS: usize = 40_000;
/// JPEG quality of a screenshot.
const SHOT_QUALITY: u32 = 70;
/// The largest side of a full-page screenshot, in CSS pixels.
const SHOT_MAX_SIDE: f64 = 16_384.0;
/// `read_text` reads again every step until the text is unchanged this many times in a row, or
/// the maximum passes.
#[cfg(not(test))]
const TEXT_SETTLE_STEP: Duration = Duration::from_millis(1000);
#[cfg(test)]
const TEXT_SETTLE_STEP: Duration = Duration::from_millis(10);
const TEXT_SETTLE_READS: u32 = 2;
const TEXT_SETTLE_MAX: Duration = Duration::from_secs(10);
/// How often a run with tabs open asks `otd` whether its grant is still live.
#[cfg(not(test))]
const GRANT_POLL: Duration = Duration::from_secs(2);
#[cfg(test)]
const GRANT_POLL: Duration = Duration::from_millis(10);
/// What a run is told once its grant is over.
const GRANT_ENDED: &str = "this run's access to the browser has ended";
/// What an input tool says about a tab the user has taken control of (plan 01a27bad).
pub(super) const USER_HAS_CONTROL: &str =
    "The user has control of this tab. Wait, or work in another tab.";
/// How many out-of-process frames deep an element is measured through.
const MAX_FRAME_DEPTH: usize = 8;

impl From<cdp::Error> for ToolError {
    fn from(err: cdp::Error) -> Self {
        Self::new(err.to_string())
    }
}

/// A tab this process opened.
#[derive(Clone)]
struct Tab {
    target_id: String,
    /// The flat DevTools session of its page.
    session_id: String,
    /// Sessions of its out-of-process frames, in the order they attached.
    frames: Arc<StdMutex<Vec<String>>>,
    watcher: AbortHandle,
    /// Hosts this tab's top-level navigations were refused for, not yet told to the agent.
    blocked: Arc<StdMutex<Vec<String>>>,
    /// The task that answers the tab's paused navigations; only with a site list to hold it to.
    guard: Option<AbortHandle>,
}

impl Tab {
    /// Stop the tab's background tasks.
    fn stop(&self) {
        self.watcher.abort();
        if let Some(guard) = &self.guard {
            guard.abort();
        }
    }

    fn sessions(&self) -> Vec<String> {
        let mut all = vec![self.session_id.clone()];
        all.extend(lock(&self.frames).iter().cloned());
        all
    }
}

#[derive(Default)]
struct Tabs {
    open: Vec<Tab>,
    current: Option<String>,
}

impl Tabs {
    fn forget(&mut self, target_id: &str) {
        self.open.retain(|tab| {
            let keep = tab.target_id != target_id;
            if !keep {
                tab.stop();
            }
            keep
        });
        if self.current.as_deref() == Some(target_id) {
            self.current = self.open.last().map(|tab| tab.target_id.clone());
        }
    }

    fn clear(&mut self) {
        for tab in self.open.drain(..) {
            tab.stop();
        }
        self.current = None;
    }
}

/// The tabs the user has taken control of in the app (plan 01a27bad), as `otd` told this process,
/// and the hand-backs the agent has not been told of yet.
#[derive(Debug, Default)]
struct Control {
    held: HashSet<String>,
    /// `(tab, url)`, oldest first.
    handed_back: Vec<(String, String)>,
}

impl Control {
    fn told(&mut self, item: BrowserAgentPresence) {
        match item {
            BrowserAgentPresence::Held { target_id } => {
                self.handed_back.retain(|(tab, _)| *tab != target_id);
                self.held.insert(target_id);
            }
            BrowserAgentPresence::HandedBack { target_id, url } => {
                if self.held.remove(&target_id) {
                    self.handed_back.retain(|(tab, _)| *tab != target_id);
                    self.handed_back.push((target_id, url));
                }
            }
            BrowserAgentPresence::Attached { .. } => {}
        }
    }

    /// A tab this process no longer has: nothing about it is left to say.
    fn forget(&mut self, target_id: &str) {
        self.held.remove(target_id);
        self.handed_back.retain(|(tab, _)| tab != target_id);
    }
}

fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A tab as the tools report it.
#[derive(Clone, Debug)]
pub(super) struct TabInfo {
    pub(super) id: String,
    pub(super) url: String,
    pub(super) title: String,
    pub(super) current: bool,
    /// The user has taken control of it.
    pub(super) held: bool,
}

/// A page's text, frames included.
#[derive(Debug)]
pub(super) struct PageText {
    pub(super) url: String,
    pub(super) body: String,
    pub(super) frames: usize,
}

/// A screenshot: base64 JPEG.
#[derive(Debug)]
pub(super) struct Shot {
    pub(super) url: String,
    pub(super) data: String,
}

/// Whose browser this is.
#[derive(Clone, Default)]
enum Binding {
    /// A thread's: the global list only, for as long as the process runs.
    #[default]
    Thread,
    /// A run's, held to its grant (plan 01a2631d): `otd` knows the sites and whether it is live.
    Run(String),
    /// A run's whose grant a test ends by hand.
    #[cfg(test)]
    Test(Arc<AtomicBool>),
}

/// The sites an agent may open.
#[derive(Clone, Default)]
struct Rules {
    /// The global list (`browser.allowedSites`). Empty allows any site.
    global: Vec<String>,
    /// A run's own list, which a host must match too. Empty allows none; `None` is a thread.
    run: Option<Vec<String>>,
}

impl Rules {
    fn restricts(&self) -> bool {
        self.run.is_some() || !self.global.is_empty()
    }

    /// What the agent is told when `host` may not be opened; `None` when it may.
    fn refusal(&self, host: &str) -> Option<String> {
        if let Some(run) = &self.run
            && (run.is_empty() || !ot_client::domain::site_allowed(run, host))
        {
            return Some(format!(
                "{host} is not on the browser's allowed sites: it is not in the repository's \
                 .openthrottle/browser.json"
            ));
        }
        (!ot_client::domain::site_allowed(&self.global, host)).then(|| not_allowed(host))
    }
}

/// This process attached to `otd` as its grant's browser server (plan 01a27bad): its tabs are
/// listed under the grant's chat or run while the subscription is open.
struct Presence {
    client: Arc<Client>,
    process: u64,
    /// Reads what `otd` tells the process ([`read_presence`]); ends the subscription when aborted.
    reader: AbortHandle,
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// The connection to the browser (made on first use) and this process's tabs.
pub(crate) struct Session {
    /// A DevTools websocket URL to use instead of asking `otd` (tests).
    fixed: StdMutex<Option<String>>,
    settle: StdMutex<Duration>,
    cdp: Mutex<Option<Arc<Cdp>>>,
    tabs: Mutex<Tabs>,
    /// Read from `otd` each time a connection is made.
    rules: StdMutex<Rules>,
    binding: StdMutex<Binding>,
    /// The run's grant is over: no call is served again.
    ended: AtomicBool,
    /// The grant the tabs are reported to `otd` under (a thread's or a run's); `None` reports
    /// nothing.
    report: StdMutex<Option<String>>,
    presence: Mutex<Option<Presence>>,
    control: Arc<StdMutex<Control>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl Session {
    pub(crate) fn new() -> Self {
        Self {
            fixed: StdMutex::new(None),
            settle: StdMutex::new(SETTLE),
            cdp: Mutex::new(None),
            tabs: Mutex::new(Tabs::default()),
            rules: StdMutex::new(Rules::default()),
            binding: StdMutex::new(Binding::Thread),
            ended: AtomicBool::new(false),
            report: StdMutex::new(None),
            presence: Mutex::new(None),
            control: Arc::default(),
        }
    }

    /// Report the tabs this process opens and closes to `otd` under `token`, the grant `otd`
    /// gave this server: a thread's names its chat. A run's grant ([`Self::hold_to_grant`]) is
    /// reported under too.
    pub(crate) fn report_as(&self, token: String) {
        *lock(&self.report) = Some(token);
    }

    /// This process's key with `otd`, attaching first (and again after a new connection to it).
    async fn presence(&self, shared: &Shared) -> Option<(Arc<Client>, String, u64)> {
        let grant = lock(&self.report).clone()?;
        let client = shared.client().await.ok()?;
        let mut slot = self.presence.lock().await;
        if let Some(presence) = slot.as_ref()
            && Arc::ptr_eq(&presence.client, &client)
        {
            return Some((client, grant, presence.process));
        }
        let mut attached = match client.browser_agent_tabs_attach(grant.clone()).await {
            Ok(attached) => attached,
            Err(err) => {
                tracing::debug!(%err, "otd took no report of this server's tabs");
                return None;
            }
        };
        let Some(Ok(BrowserAgentPresence::Attached { process })) = attached.next().await else {
            return None;
        };
        // A new attachment: whatever an earlier `otd` said is gone with it.
        lock(&self.control).held.clear();
        let reader =
            tokio::spawn(read_presence(attached, Arc::clone(&self.control))).abort_handle();
        *slot = Some(Presence {
            client: Arc::clone(&client),
            process,
            reader,
        });
        Some((client, grant, process))
    }

    /// Tell `otd` about one of this process's tabs, so the user can watch it. Never fails a tool:
    /// an `otd` that does not take it only means the tab is not shown.
    async fn report(&self, shared: &Shared, report: BrowserAgentTabReport) {
        let Some((client, grant, process)) = self.presence(shared).await else {
            return;
        };
        if let Err(err) = client
            .browser_agent_tabs_report(grant, process, report)
            .await
        {
            tracing::debug!(%err, "otd refused a report of this server's tab");
        }
    }

    async fn report_open(&self, shared: &Shared, tab: &TabInfo) {
        self.report(
            shared,
            BrowserAgentTabReport::Opened {
                target_id: tab.id.clone(),
                url: tab.url.clone(),
                title: tab.title.clone(),
            },
        )
        .await;
    }

    async fn report_closed(&self, shared: &Shared, target_id: &str) {
        lock(&self.control).forget(target_id);
        self.report(
            shared,
            BrowserAgentTabReport::Closed {
                target_id: target_id.to_owned(),
            },
        )
        .await;
    }

    /// What `otd` told this process about one of its tabs: the user took control of it or handed
    /// it back, said by hand.
    #[cfg(test)]
    pub(super) fn told(&self, item: BrowserAgentPresence) {
        lock(&self.control).told(item);
    }

    fn held(&self, target_id: &str) -> bool {
        lock(&self.control).held.contains(target_id)
    }

    /// Refuse an input tool in a tab the user has control of.
    fn refuse_held(&self, target_id: &str) -> Result<(), ToolError> {
        if self.held(target_id) {
            return Err(ToolError::new(USER_HAS_CONTROL));
        }
        Ok(())
    }

    /// The tabs the user handed back since the last call, with the address each is on: the tools
    /// put a note about each at the top of their next result.
    pub(super) fn take_handed_back(&self) -> Vec<(String, String)> {
        std::mem::take(&mut lock(&self.control).handed_back)
    }

    /// Make this a run's browser, held to the grant `token`. It may open nothing until `otd` has
    /// said what the grant allows.
    pub(crate) fn hold_to_grant(&self, token: String) {
        *lock(&self.report) = Some(token.clone());
        *lock(&self.binding) = Binding::Run(token);
        lock(&self.rules).run = Some(Vec::new());
    }

    /// Allow only `sites` (and their subdomains), as `otd` would report them on connecting.
    #[cfg(test)]
    pub(super) fn restrict_to(&self, sites: &[&str]) {
        lock(&self.rules).global = sites.iter().map(|site| (*site).to_owned()).collect();
    }

    /// Make this a run's browser with `sites` as its own list, as `otd` would report them, its
    /// grant live while `live` is true.
    #[cfg(test)]
    pub(super) fn held_to(&self, sites: &[&str], live: Arc<AtomicBool>) {
        *lock(&self.binding) = Binding::Test(live);
        lock(&self.rules).run = Some(sites.iter().map(|site| (*site).to_owned()).collect());
    }

    fn rules(&self) -> Rules {
        lock(&self.rules).clone()
    }

    /// What the agent is told about a `host` a navigation was refused for.
    pub(super) fn refusal(&self, host: &str) -> String {
        self.rules()
            .refusal(host)
            .unwrap_or_else(|| not_allowed(host))
    }

    /// Whether the run's grant is still live; a thread's browser always is.
    async fn grant_live(&self, shared: &Shared) -> Result<bool, ToolError> {
        let binding = lock(&self.binding).clone();
        match binding {
            Binding::Thread => Ok(true),
            Binding::Run(token) => Ok(shared.client().await?.browser_check_grant(token).await?),
            #[cfg(test)]
            Binding::Test(live) => Ok(live.load(Ordering::SeqCst)),
        }
    }

    /// Refuse a call once the run's grant is over, closing its tabs. Every tool starts here.
    async fn admit(&self, shared: &Shared) -> Result<(), ToolError> {
        if !self.ended.load(Ordering::SeqCst) && self.grant_live(shared).await? {
            return Ok(());
        }
        self.end().await;
        Err(ToolError::new(GRANT_ENDED))
    }

    /// Close the tabs and serve nothing more.
    async fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.shutdown().await;
    }

    /// End the session as soon as its grant does, without waiting for a call. Returns once it has.
    pub(crate) async fn watch_grant(&self, shared: &Shared) {
        while !self.ended.load(Ordering::SeqCst) {
            tokio::time::sleep(GRANT_POLL).await;
            if self.tabs.lock().await.open.is_empty() {
                continue;
            }
            // An `otd` that does not answer has not said the grant is over: ask again.
            if matches!(self.grant_live(shared).await, Ok(false)) {
                self.end().await;
            }
        }
    }

    /// Use `ws_url` instead of asking `otd` for the browser, and a short settle.
    #[cfg(test)]
    pub(super) fn pointed_at(&self, ws_url: &str) {
        *lock(&self.fixed) = Some(ws_url.to_owned());
        *lock(&self.settle) = Duration::from_millis(20);
    }

    /// The connection, made through `otd` (`browser.ensure`, which starts the browser if need be).
    /// A new connection means the browser restarted, so the tabs of the old one are forgotten.
    async fn cdp(&self, shared: &Shared) -> Result<Arc<Cdp>, ToolError> {
        let mut slot = self.cdp.lock().await;
        if let Some(cdp) = slot.as_ref()
            && cdp.is_open()
        {
            return Ok(Arc::clone(cdp));
        }
        let gone: Vec<String> = {
            let mut tabs = self.tabs.lock().await;
            let ids = tabs.open.iter().map(|tab| tab.target_id.clone()).collect();
            tabs.clear();
            ids
        };
        for id in gone {
            self.report_closed(shared, &id).await;
        }
        let fixed = lock(&self.fixed).clone();
        let ws_url = match fixed {
            Some(url) => url,
            None => {
                let (grant, run) = match &*lock(&self.binding) {
                    Binding::Run(token) => (Some(token.clone()), true),
                    _ => (lock(&self.report).clone(), false),
                };
                let endpoint = shared
                    .client()
                    .await?
                    .browser_ensure(grant.clone(), None)
                    .await?;
                // A grant `otd` holds to a run's sites is a run's, with or without `--run-grant`.
                let run = run || endpoint.run_sites.is_some();
                if run && let Some(token) = grant {
                    *lock(&self.binding) = Binding::Run(token);
                }
                *lock(&self.rules) = Rules {
                    global: endpoint.allowed_sites,
                    // A run told of no list may open nothing, never what a thread may.
                    run: run.then(|| endpoint.run_sites.unwrap_or_default()),
                };
                cdp::browser_ws_url(endpoint.port).await?
            }
        };
        let cdp = Arc::new(Cdp::connect(&ws_url).await?);
        *slot = Some(Arc::clone(&cdp));
        Ok(cdp)
    }

    async fn tab(&self, id: Option<&str>) -> Result<Tab, ToolError> {
        let tabs = self.tabs.lock().await;
        let wanted = id.or(tabs.current.as_deref());
        let Some(wanted) = wanted else {
            return Err(ToolError::new(
                "no tab is open in this session: call open with a URL first",
            ));
        };
        tabs.open
            .iter()
            .find(|tab| tab.target_id == wanted)
            .cloned()
            .ok_or_else(|| {
                ToolError::new(format!(
                    "no tab {wanted} in this session: list_tabs shows the tabs it opened"
                ))
            })
    }

    async fn eval(&self, cdp: &Cdp, session: &str, expression: &str) -> Result<Value, ToolError> {
        let reply = cdp
            .send(
                Some(session),
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": false }),
            )
            .await?;
        if let Some(thrown) = reply.get("exceptionDetails") {
            let why = thrown
                .pointer("/exception/description")
                .or_else(|| thrown.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(ToolError::new(format!("the page script failed: {why}")));
        }
        Ok(reply
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Run `expression` in a fresh isolated world of the frame `frame` (found in `session`'s
    /// tree), so a frame the page's own scripts cannot reach is read all the same.
    async fn eval_in_frame(
        &self,
        cdp: &Cdp,
        session: &str,
        frame: &str,
        expression: &str,
    ) -> Result<Value, ToolError> {
        let world = cdp
            .send(
                Some(session),
                "Page.createIsolatedWorld",
                json!({ "frameId": frame, "worldName": "ot-read" }),
            )
            .await?;
        let context = world
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| ToolError::new("the browser made no world to read the frame in"))?;
        let reply = cdp
            .send(
                Some(session),
                "Runtime.evaluate",
                json!({ "expression": expression, "contextId": context, "returnByValue": true }),
            )
            .await?;
        if let Some(thrown) = reply.get("exceptionDetails") {
            let why = thrown
                .pointer("/exception/description")
                .or_else(|| thrown.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(ToolError::new(format!("the page script failed: {why}")));
        }
        Ok(reply
            .pointer("/result/value")
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Open `raw` (http or https only) in a new tab of this session, or in its tab `tab`, and make
    /// it current.
    pub(super) async fn open(
        &self,
        shared: &Shared,
        raw: &str,
        tab: Option<&str>,
    ) -> Result<TabInfo, ToolError> {
        let url = http_url(raw)?;
        self.admit(shared).await?;
        let existing = match tab {
            Some(id) => {
                let tab = self.tab(Some(id)).await?;
                self.refuse_held(&tab.target_id)?;
                Some(tab)
            }
            None => None,
        };
        let cdp = self.cdp(shared).await?;
        let rules = self.rules();
        if let Some(why) = rules.refusal(&url_host(&url)) {
            return Err(ToolError::new(why));
        }
        if let Some(tab) = existing {
            return self.load_in(shared, &cdp, tab, &url).await;
        }
        // A window of its own, opened behind the user's: a tab behind another tab is hidden, and
        // Chrome stops drawing it, so a canvas opened before the agent's next tab never finishes.
        let created = cdp
            .send(
                None,
                "Target.createTarget",
                json!({ "url": "about:blank", "newWindow": true, "background": true }),
            )
            .await?;
        let target_id = string_at(&created, "targetId")?;
        let attached = cdp
            .send(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let session_id = string_at(&attached, "sessionId")?;
        let frames: Arc<StdMutex<Vec<String>>> = Arc::default();
        let watcher = tokio::spawn(watch_frames(
            Arc::clone(&cdp),
            cdp.subscribe(),
            session_id.clone(),
            Arc::clone(&frames),
        ))
        .abort_handle();
        let mut tab = Tab {
            target_id: target_id.clone(),
            session_id,
            frames,
            watcher,
            blocked: Arc::default(),
            guard: None,
        };
        match self.navigate(&cdp, &mut tab, &url, rules).await {
            Ok((url, title)) => {
                let mut tabs = self.tabs.lock().await;
                // The grant ended while the page loaded: this tab missed the closing.
                if self.ended.load(Ordering::SeqCst) {
                    tab.stop();
                    let _ = cdp
                        .send(None, "Target.closeTarget", json!({ "targetId": target_id }))
                        .await;
                    return Err(ToolError::new(GRANT_ENDED));
                }
                tabs.open.push(tab);
                tabs.current = Some(target_id.clone());
                drop(tabs);
                let opened = TabInfo {
                    id: target_id,
                    url,
                    title,
                    current: true,
                    held: false,
                };
                self.report_open(shared, &opened).await;
                Ok(opened)
            }
            Err(err) => {
                tab.stop();
                let _ = cdp
                    .send(None, "Target.closeTarget", json!({ "targetId": target_id }))
                    .await;
                // A redirect to a site that is not allowed fails the load: say why, not the
                // browser's "blocked by client".
                match lock(&tab.blocked).first() {
                    Some(host) => Err(ToolError::new(self.refusal(host))),
                    None => Err(err),
                }
            }
        }
    }

    /// Load `url` in this session's `tab`, already set up and guarded by [`Self::open`], and make
    /// it current.
    async fn load_in(
        &self,
        shared: &Shared,
        cdp: &Cdp,
        tab: Tab,
        url: &str,
    ) -> Result<TabInfo, ToolError> {
        let session = tab.session_id.as_str();
        let mut events = cdp.subscribe();
        let started = cdp
            .send(Some(session), "Page.navigate", json!({ "url": url }))
            .await?;
        if let Some(why) = started.get("errorText").and_then(Value::as_str) {
            return match lock(&tab.blocked).first() {
                Some(host) => Err(ToolError::new(self.refusal(host))),
                None => Err(ToolError::new(format!("could not load {url}: {why}"))),
            };
        }
        match Cdp::wait_for(&mut events, Some(session), "Page.loadEventFired", LOAD_WAIT).await {
            Ok(_) | Err(cdp::Error::Timeout(_)) => {}
            Err(err) => return Err(err.into()),
        }
        let settle = *lock(&self.settle);
        tokio::time::sleep(settle).await;
        let info = self.eval(cdp, session, page::INFO).await?;
        let (url, title) = info_of(&info);
        self.tabs.lock().await.current = Some(tab.target_id.clone());
        let loaded = TabInfo {
            id: tab.target_id,
            url,
            title,
            current: true,
            held: false,
        };
        self.report_open(shared, &loaded).await;
        Ok(loaded)
    }

    async fn navigate(
        &self,
        cdp: &Arc<Cdp>,
        tab: &mut Tab,
        url: &str,
        rules: Rules,
    ) -> Result<(String, String), ToolError> {
        let session = tab.session_id.clone();
        let session = session.as_str();
        // Frames in other processes attach to the page, and recursively to each other.
        cdp.send(Some(session), "Target.setAutoAttach", auto_attach())
            .await?;
        cdp.send(Some(session), "Page.enable", json!({})).await?;
        if rules.restricts() {
            tab.guard = Some(self.guard(cdp, tab, rules).await?);
        }
        let mut events = cdp.subscribe();
        let started = cdp
            .send(Some(session), "Page.navigate", json!({ "url": url }))
            .await?;
        if let Some(why) = started.get("errorText").and_then(Value::as_str) {
            return Err(ToolError::new(format!("could not load {url}: {why}")));
        }
        match Cdp::wait_for(&mut events, Some(session), "Page.loadEventFired", LOAD_WAIT).await {
            // A page that never finishes loading is still read as far as it got.
            Ok(_) | Err(cdp::Error::Timeout(_)) => {}
            Err(err) => return Err(err.into()),
        }
        let settle = *lock(&self.settle);
        tokio::time::sleep(settle).await;
        let info = self.eval(cdp, session, page::INFO).await?;
        Ok(info_of(&info))
    }

    /// Hold the tab's top-level navigations to `rules`: each document request is paused, and one
    /// for the top frame to a host they refuse is failed (and remembered in `tab.blocked`);
    /// every other one, a subframe's or an allowed host's, goes on. Never used without a list.
    async fn guard(
        &self,
        cdp: &Arc<Cdp>,
        tab: &Tab,
        rules: Rules,
    ) -> Result<AbortHandle, ToolError> {
        let session = tab.session_id.as_str();
        let tree = cdp
            .send(Some(session), "Page.getFrameTree", json!({}))
            .await?;
        let top_frame = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ToolError::new("the browser's frame tree had no frame id"))?;
        // Listen before pausing starts, so no paused request is missed.
        let events = cdp.subscribe();
        cdp.send(
            Some(session),
            "Fetch.enable",
            json!({ "patterns": [{ "resourceType": "Document", "requestStage": "Request" }] }),
        )
        .await?;
        Ok(tokio::spawn(guard_navigations(
            Arc::clone(cdp),
            events,
            session.to_owned(),
            top_frame,
            rules,
            Arc::clone(&tab.blocked),
        ))
        .abort_handle())
    }

    /// The hosts refused for `tab` (default: the current tab) since the last call, each once. The
    /// tools add them to their next result so the agent can tell the user.
    pub(super) async fn take_blocked(&self, tab: Option<&str>) -> Vec<String> {
        let tabs = self.tabs.lock().await;
        let wanted = tab.or(tabs.current.as_deref());
        drain_blocked(
            tabs.open
                .iter()
                .filter(|open| wanted == Some(open.target_id.as_str())),
        )
    }

    /// [`Self::take_blocked`] for every tab of the session.
    pub(super) async fn take_blocked_all(&self) -> Vec<String> {
        drain_blocked(self.tabs.lock().await.open.iter())
    }

    /// The visible text of a tab: its document and every frame, same-origin or not.
    pub(super) async fn read_text(
        &self,
        shared: &Shared,
        tab: Option<&str>,
        max_chars: usize,
    ) -> Result<PageText, ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(tab).await?;
        let cdp = self.cdp(shared).await?;
        // A script-drawn page (a design canvas in a frame) keeps filling in after its load event,
        // first showing "Loading…". Read until the text holds still, or the time runs out.
        let deadline = tokio::time::Instant::now() + TEXT_SETTLE_MAX;
        let mut last = self.read_once(&cdp, &tab, max_chars).await?;
        let mut unchanged = 0;
        while unchanged < TEXT_SETTLE_READS && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(TEXT_SETTLE_STEP).await;
            let next = self.read_once(&cdp, &tab, max_chars).await?;
            if next.body == last.body && next.frames == last.frames {
                unchanged += 1;
            } else {
                unchanged = 0;
            }
            last = next;
        }
        Ok(last)
    }

    /// The tab's text as it stands now, frames included.
    async fn read_once(
        &self,
        cdp: &Cdp,
        tab: &Tab,
        max_chars: usize,
    ) -> Result<PageText, ToolError> {
        let mut body = String::new();
        let mut top_url = String::new();
        let mut frames = 0;
        // A frame shows up in its parent's tree and, when out of process, as the root of its own
        // session's tree too; it is read once, wherever it reads.
        let mut read = HashSet::new();
        for (index, session) in tab.sessions().iter().enumerate() {
            let ids = match cdp
                .send(Some(session), "Page.getFrameTree", json!({}))
                .await
            {
                Ok(tree) => frame_ids(tree.get("frameTree")),
                // A frame that went away between listing and reading.
                Err(_) if index > 0 => continue,
                Err(err) => return Err(err.into()),
            };
            let mut docs = Vec::new();
            for id in ids {
                if read.contains(&id) {
                    continue;
                }
                match self.eval_in_frame(cdp, session, &id, page::TEXT).await {
                    Ok(value) => {
                        read.insert(id);
                        if let Ok(doc) = serde_json::from_value::<Doc>(value) {
                            docs.push(doc);
                        }
                    }
                    // The page itself must read; a frame drawn in another process reads in its
                    // own session, and one that went away is skipped.
                    Err(err) if index == 0 && docs.is_empty() && read.is_empty() => {
                        return Err(err);
                    }
                    Err(_) => {}
                }
            }
            for (n, doc) in docs.into_iter().enumerate() {
                let is_top = index == 0 && n == 0;
                if is_top {
                    top_url.clone_from(&doc.url);
                }
                if !is_top && doc.text.trim().is_empty() {
                    continue;
                }
                if !is_top {
                    frames += 1;
                }
                let kind = if is_top { "page" } else { "frame" };
                let title = if doc.title.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", doc.title)
                };
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&format!(
                    "--- {kind}: {}{title} ---\n{}",
                    doc.url,
                    doc.text.trim()
                ));
            }
        }
        let total = body.chars().count();
        if total > max_chars {
            body = body.chars().take(max_chars).collect();
            body.push_str(&format!(
                "\n[truncated: {} more characters; raise max_chars (at most {MAX_CHARS}) or read less]",
                total - max_chars
            ));
        }
        Ok(PageText {
            url: top_url,
            body,
            frames,
        })
    }

    /// Find `selector` in the tab's document, its same-origin frames and then each cross-origin
    /// frame; the session it was found in and its box.
    async fn locate(
        &self,
        cdp: &Cdp,
        tab: &Tab,
        selector: &str,
        mode: Mode,
    ) -> Result<(String, Found), ToolError> {
        let script = page::find_script(selector, mode);
        for (index, session) in tab.sessions().into_iter().enumerate() {
            let answer = match self.eval(cdp, &session, &script).await {
                Ok(answer) => answer,
                Err(_) if index > 0 => continue,
                Err(err) => return Err(err),
            };
            match page::lookup(&answer) {
                Lookup::Found(found) => return Ok((session, found)),
                Lookup::BadSelector(why) => return Err(ToolError::new(why)),
                Lookup::Missing => {}
            }
        }
        Err(ToolError::new(format!(
            "no element matches {selector:?} in the page or its frames"
        )))
    }

    /// Where the viewport of the frame `session` draws inside the tab's top-level viewport: (0, 0)
    /// for the page itself. An out-of-process frame's owner element is found in the session that
    /// holds it (`DOM.getFrameOwner`), and its content box is added up the chain of frames.
    async fn frame_offset(
        &self,
        cdp: &Cdp,
        tab: &Tab,
        session: &str,
    ) -> Result<(f64, f64), ToolError> {
        let sessions = tab.sessions();
        let (mut dx, mut dy) = (0.0, 0.0);
        let mut current = session.to_owned();
        for _ in 0..MAX_FRAME_DEPTH {
            if current == tab.session_id {
                return Ok((dx, dy));
            }
            let tree = cdp
                .send(Some(&current), "Page.getFrameTree", json!({}))
                .await?;
            let frame_id = tree
                .pointer("/frameTree/frame/id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| ToolError::new("the browser's frame tree had no frame id"))?;
            let mut parent = None;
            for candidate in sessions.iter().filter(|candidate| **candidate != current) {
                let _ = cdp.send(Some(candidate), "DOM.enable", json!({})).await;
                let Ok(owner) = cdp
                    .send(
                        Some(candidate),
                        "DOM.getFrameOwner",
                        json!({ "frameId": frame_id }),
                    )
                    .await
                else {
                    continue;
                };
                let Some(node) = owner.get("backendNodeId").and_then(Value::as_i64) else {
                    continue;
                };
                let model = cdp
                    .send(
                        Some(candidate),
                        "DOM.getBoxModel",
                        json!({ "backendNodeId": node }),
                    )
                    .await?;
                let corner = |i: usize| {
                    model
                        .pointer(&format!("/model/content/{i}"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                };
                dx += corner(0);
                dy += corner(1);
                parent = Some(candidate.clone());
                break;
            }
            current = parent.ok_or_else(|| {
                ToolError::new("could not place a frame inside the page to measure it")
            })?;
        }
        Err(ToolError::new(
            "the frames are nested too deeply to measure",
        ))
    }

    /// The top-level page's scroll offset, in CSS pixels.
    async fn page_scroll(&self, cdp: &Cdp, tab: &Tab) -> Result<(f64, f64), ToolError> {
        let value = self
            .eval(
                cdp,
                &tab.session_id,
                "({x: window.scrollX, y: window.scrollY})",
            )
            .await?;
        let axis = |name: &str| value.get(name).and_then(Value::as_f64).unwrap_or(0.0);
        Ok((axis("x"), axis("y")))
    }

    /// A JPEG of the viewport, the whole page, or the element `selector` names.
    pub(super) async fn screenshot(
        &self,
        shared: &Shared,
        tab: Option<&str>,
        selector: Option<&str>,
        full_page: bool,
    ) -> Result<Shot, ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(tab).await?;
        let cdp = self.cdp(shared).await?;
        let mut params = json!({ "format": "jpeg", "quality": SHOT_QUALITY });
        let session = tab.session_id.clone();
        if let Some(selector) = selector {
            let (found_in, found) = self.locate(&cdp, &tab, selector, Mode::Measure).await?;
            if found.w < 1.0 || found.h < 1.0 {
                return Err(ToolError::new(format!(
                    "{selector:?} has no size on the page (is it hidden?)"
                )));
            }
            // Only the top-level page can take a screenshot, so an element found in a
            // cross-origin frame is measured in the page's own coordinates.
            let (dx, dy) = self.frame_offset(&cdp, &tab, &found_in).await?;
            let (scroll_x, scroll_y) = if found_in == tab.session_id {
                (found.scroll_x, found.scroll_y)
            } else {
                self.page_scroll(&cdp, &tab).await?
            };
            params = with_clip(
                params,
                dx + found.x + scroll_x,
                dy + found.y + scroll_y,
                found.w,
                found.h,
            );
        } else if full_page {
            let metrics = cdp
                .send(Some(&session), "Page.getLayoutMetrics", json!({}))
                .await?;
            let side = |name: &str| {
                metrics
                    .pointer(&format!("/cssContentSize/{name}"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .min(SHOT_MAX_SIDE)
            };
            let (w, h) = (side("width"), side("height"));
            if w >= 1.0 && h >= 1.0 {
                params = with_clip(params, 0.0, 0.0, w, h);
            }
        }
        let reply = cdp
            .send(
                Some(&tab.session_id),
                "Page.captureScreenshot",
                params.clone(),
            )
            .await?;
        let mut data = string_at(&reply, "data")?;
        let mut info = self.eval(&cdp, &tab.session_id, page::SHOWN).await?;
        // A hidden tab is not drawn, so its capture can be a stale frame (a design canvas still
        // "Loading…"). Only then bring it to the front and capture once more: a normal capture
        // never steals focus.
        if info.get("hidden").and_then(Value::as_bool) == Some(true) {
            cdp.send(
                None,
                "Target.activateTarget",
                json!({ "targetId": tab.target_id }),
            )
            .await?;
            let reply = cdp
                .send(Some(&tab.session_id), "Page.captureScreenshot", params)
                .await?;
            data = string_at(&reply, "data")?;
            info = self.eval(&cdp, &tab.session_id, page::INFO).await?;
        }
        Ok(Shot {
            url: info_of(&info).0,
            data,
        })
    }

    /// Click the element `selector` names, or the point (`x`, `y`) of the tab's viewport.
    pub(super) async fn click(
        &self,
        shared: &Shared,
        tab: Option<&str>,
        selector: Option<&str>,
        point: Option<(f64, f64)>,
    ) -> Result<String, ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(tab).await?;
        self.refuse_held(&tab.target_id)?;
        let cdp = self.cdp(shared).await?;
        let (session, x, y, what) = match (selector, point) {
            (Some(selector), _) => {
                let (found_in, found) = self.locate(&cdp, &tab, selector, Mode::Center).await?;
                if found.w < 1.0 || found.h < 1.0 {
                    return Err(ToolError::new(format!(
                        "{selector:?} has no size on the page (is it hidden?)"
                    )));
                }
                // Input goes to the top-level page, which routes it into whichever frame is at
                // the point, so a frame's element is placed in the page's coordinates.
                let (dx, dy) = self.frame_offset(&cdp, &tab, &found_in).await?;
                (
                    tab.session_id.clone(),
                    dx + found.x + found.w / 2.0,
                    dy + found.y + found.h / 2.0,
                    format!("{selector:?}"),
                )
            }
            (None, Some((x, y))) => (tab.session_id.clone(), x, y, format!("({x}, {y})")),
            (None, None) => {
                return Err(ToolError::new("click needs a selector, or both x and y"));
            }
        };
        for (kind, extra) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 1)] {
            let mut event = json!({ "type": kind, "x": x, "y": y });
            if extra == 1 {
                event["button"] = json!("left");
                event["clickCount"] = json!(1);
            }
            cdp.send(Some(&session), "Input.dispatchMouseEvent", event)
                .await?;
        }
        Ok(what)
    }

    /// Type `text` into the element `selector` names (focused first), or into whatever has focus.
    pub(super) async fn type_text(
        &self,
        shared: &Shared,
        tab: Option<&str>,
        text: &str,
        selector: Option<&str>,
        submit: bool,
    ) -> Result<(), ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(tab).await?;
        self.refuse_held(&tab.target_id)?;
        let cdp = self.cdp(shared).await?;
        let session = match selector {
            Some(selector) => self.locate(&cdp, &tab, selector, Mode::Focus).await?.0,
            None => tab.session_id.clone(),
        };
        cdp.send(Some(&session), "Input.insertText", json!({ "text": text }))
            .await?;
        if submit {
            for kind in ["keyDown", "keyUp"] {
                let mut key = json!({
                    "type": kind, "key": "Enter", "code": "Enter",
                    "windowsVirtualKeyCode": 13, "nativeVirtualKeyCode": 13,
                });
                if kind == "keyDown" {
                    key["text"] = json!("\r");
                }
                cdp.send(Some(&session), "Input.dispatchKeyEvent", key)
                    .await?;
            }
        }
        Ok(())
    }

    /// This session's tabs, with their current address and title.
    pub(super) async fn list_tabs(&self, shared: &Shared) -> Result<Vec<TabInfo>, ToolError> {
        self.admit(shared).await?;
        let (open, current) = {
            let tabs = self.tabs.lock().await;
            (tabs.open.clone(), tabs.current.clone())
        };
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let cdp = self.cdp(shared).await?;
        let mut listed = Vec::new();
        for tab in open {
            let info = cdp
                .send(
                    None,
                    "Target.getTargetInfo",
                    json!({ "targetId": tab.target_id }),
                )
                .await;
            match info {
                Ok(info) => {
                    let (url, title) = info
                        .get("targetInfo")
                        .map_or_else(Default::default, info_of);
                    let listed_tab = TabInfo {
                        current: current.as_deref() == Some(&tab.target_id),
                        held: self.held(&tab.target_id),
                        id: tab.target_id,
                        url,
                        title,
                    };
                    // Where the page is now, for whoever watches it.
                    self.report_open(shared, &listed_tab).await;
                    listed.push(listed_tab);
                }
                // Closed by the user: no longer ours.
                Err(_) => {
                    self.tabs.lock().await.forget(&tab.target_id);
                    self.report_closed(shared, &tab.target_id).await;
                }
            }
        }
        Ok(listed)
    }

    /// Make `id` (one of this session's tabs) the current tab and bring it to the front.
    pub(super) async fn switch_tab(&self, shared: &Shared, id: &str) -> Result<TabInfo, ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(Some(id)).await?;
        let cdp = self.cdp(shared).await?;
        cdp.send(
            None,
            "Target.activateTarget",
            json!({ "targetId": tab.target_id }),
        )
        .await?;
        self.tabs.lock().await.current = Some(tab.target_id.clone());
        let info = self.eval(&cdp, &tab.session_id, page::INFO).await?;
        let (url, title) = info_of(&info);
        let switched = TabInfo {
            held: self.held(&tab.target_id),
            id: tab.target_id,
            url,
            title,
            current: true,
        };
        self.report_open(shared, &switched).await;
        Ok(switched)
    }

    /// Close one of this session's tabs.
    pub(super) async fn close_tab(&self, shared: &Shared, id: &str) -> Result<(), ToolError> {
        self.admit(shared).await?;
        let tab = self.tab(Some(id)).await?;
        let cdp = self.cdp(shared).await?;
        // Already gone is as good as closed.
        let _ = cdp
            .send(
                None,
                "Target.closeTarget",
                json!({ "targetId": tab.target_id }),
            )
            .await;
        self.tabs.lock().await.forget(&tab.target_id);
        self.report_closed(shared, &tab.target_id).await;
        Ok(())
    }

    /// Close every tab this process opened (on exit). Never fails; never starts a browser.
    pub(crate) async fn shutdown(&self) {
        let cdp = self.cdp.lock().await.clone();
        let open = std::mem::take(&mut self.tabs.lock().await.open);
        if let Some(cdp) = cdp.filter(|cdp| cdp.is_open()) {
            for tab in &open {
                tab.stop();
                let _ = cdp
                    .send(
                        None,
                        "Target.closeTarget",
                        json!({ "targetId": tab.target_id }),
                    )
                    .await;
            }
        }
    }
}

/// Applies what `otd` tells this process to `control` until the subscription ends; then nothing
/// is held any more, since the `otd` that held it is gone (a new one knows no locks).
async fn read_presence(
    mut attached: Subscription<BrowserAgentPresence>,
    control: Arc<StdMutex<Control>>,
) {
    while let Some(Ok(item)) = attached.next().await {
        lock(&control).told(item);
    }
    lock(&control).held.clear();
}

fn drain_blocked<'a>(tabs: impl Iterator<Item = &'a Tab>) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for tab in tabs {
        for host in std::mem::take(&mut *lock(&tab.blocked)) {
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
    }
    hosts
}

/// What the agent is told when a host is not on the global list.
fn not_allowed(host: &str) -> String {
    format!("{host} is not on the browser's allowed sites (Settings › Browser)")
}

/// The host of `url` (already a valid http or https URL), lower-case; empty when it has none.
fn url_host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

/// Answers the paused document requests of one tab's page session until aborted (see
/// [`Session::guard`]). Every request is answered, whatever happens: one left paused would hang the
/// page.
async fn guard_navigations(
    cdp: Arc<Cdp>,
    mut events: broadcast::Receiver<cdp::Event>,
    page: String,
    top_frame: String,
    rules: Rules,
    blocked: Arc<StdMutex<Vec<String>>>,
) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        if event.method != "Fetch.requestPaused" || event.session_id.as_deref() != Some(&page) {
            continue;
        }
        let Some(request_id) = event.params.get("requestId").and_then(Value::as_str) else {
            continue;
        };
        let top = event.params.get("frameId").and_then(Value::as_str) == Some(&top_frame);
        let host = event
            .params
            .pointer("/request/url")
            .and_then(Value::as_str)
            .map(url_host)
            .unwrap_or_default();
        if top && !host.is_empty() && rules.refusal(&host).is_some() {
            // Recorded first, so a tool that runs once the page has failed already knows why.
            lock(&blocked).push(host);
            let _ = cdp
                .send(
                    Some(&page),
                    "Fetch.failRequest",
                    json!({ "requestId": request_id, "errorReason": "BlockedByClient" }),
                )
                .await;
        } else {
            let _ = cdp
                .send(
                    Some(&page),
                    "Fetch.continueRequest",
                    json!({ "requestId": request_id }),
                )
                .await;
        }
    }
}

fn auto_attach() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true })
}

fn with_clip(mut params: Value, x: f64, y: f64, width: f64, height: f64) -> Value {
    params["clip"] = json!({ "x": x, "y": y, "width": width, "height": height, "scale": 1 });
    params["captureBeyondViewport"] = json!(true);
    params
}

fn info_of(info: &Value) -> (String, String) {
    let text = |key: &str| {
        info.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    (text("url"), text("title"))
}

fn string_at(value: &Value, key: &str) -> Result<String, ToolError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ToolError::new(format!("the browser's answer had no {key}")))
}

/// `raw` as an http(s) URL; anything else (file, chrome, javascript, data) is refused.
fn http_url(raw: &str) -> Result<String, ToolError> {
    let url = url::Url::parse(raw.trim())
        .map_err(|err| ToolError::new(format!("{raw:?} is not a URL: {err}")))?;
    match url.scheme() {
        "http" | "https" => Ok(url.into()),
        other => Err(ToolError::new(format!(
            "only http and https URLs can be opened, not {other}:"
        ))),
    }
}

/// Keeps `frames` to the sessions of `page`'s out-of-process frames, attaching to each one's own
/// frames in turn. Ends with the connection or when the tab's watcher is aborted.
async fn watch_frames(
    cdp: Arc<Cdp>,
    mut events: broadcast::Receiver<cdp::Event>,
    page: String,
    frames: Arc<StdMutex<Vec<String>>>,
) {
    loop {
        let event = match events.recv().await {
            Ok(event) => event,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        match event.method.as_str() {
            "Target.attachedToTarget" => {
                let known = event.session_id.as_deref().is_some_and(|parent| {
                    parent == page || lock(&frames).iter().any(|session| session == parent)
                });
                let kind = event
                    .params
                    .pointer("/targetInfo/type")
                    .and_then(Value::as_str);
                let Some(session) = event.params.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                if !known || kind != Some("iframe") {
                    continue;
                }
                lock(&frames).push(session.to_owned());
                let _ = cdp
                    .send(Some(session), "Target.setAutoAttach", auto_attach())
                    .await;
            }
            "Target.detachedFromTarget" => {
                if let Some(session) = event.params.get("sessionId").and_then(Value::as_str) {
                    lock(&frames).retain(|known| known != session);
                }
            }
            _ => {}
        }
    }
}

/// Every frame id in a `Page.getFrameTree` reply's `frameTree`, the root first and then depth first.
fn frame_ids(tree: Option<&Value>) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack: Vec<&Value> = tree.into_iter().collect();
    while let Some(node) = stack.pop() {
        if let Some(id) = node.pointer("/frame/id").and_then(Value::as_str) {
            ids.push(id.to_owned());
        }
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            stack.extend(children.iter().rev());
        }
    }
    ids
}
