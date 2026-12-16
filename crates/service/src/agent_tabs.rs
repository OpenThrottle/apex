//! `browser.agentTabs.*` (plan 01a27bad): the tabs each agent's `ot-mcp --browser` has open, which
//! it reports to `otd` under the chat or loop run its grant names.
//!
//! A browser server is present while its `browser.agentTabs.attach` subscription is open: the
//! process exiting (or losing its connection) ends it, and so does its grant ending (the turn or
//! run is over). Either way its tabs leave the list. Nothing is stored: a restarted `otd` has
//! issued no grants, so it knows no agent tabs.
//!
//! The owner always comes from the grant, never from the process, so a process can only report
//! under its own chat or run, and a run's process only pages on the run's sites. The app lists a
//! chat's (or run's) agent tabs and watches one through `otd`'s own DevTools connection, as a
//! viewer: the page keeps the agent's layout and no input reaches it.
//!
//! **Take control.** The user may take control of an agent tab (`browser.agentTabs.takeControl`):
//! a lock on the tab, kept here with the process's tabs, so it goes with them. The process is told
//! (`held` on its presence) and refuses the agent's input tools in that tab; the user's input
//! reaches it through `browser.agentTabs.input`, only while held. **Hand back** releases it and
//! tells the process (`handedBack`, with the page's address now), which puts a note in the agent's
//! next tool result. Archiving the thread hands its tabs back; the agent closing the tab, the
//! process exiting or the grant ending (the turn or run is over) drop the tab and its lock.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use jsonrpsee::PendingSubscriptionSink;
use jsonrpsee::core::SubscriptionResult;
use ot_api::domain::{McpInstanceId, site_allowed};
use ot_api::{
    ApiError, BrowserAgentOwner, BrowserAgentPresence, BrowserAgentTab, BrowserAgentTabReport,
    BrowserAgentTabs, BrowserInput, BrowserViewport, RpcResult,
};
use ot_browser::tabs::{TabError, Viewport, http_url};
use tokio::sync::{broadcast, mpsc};

use crate::Service;
use crate::browser_tabs::{relay, send_input, tab_error, viewport};

/// How often an attached process's grant is checked: one that ended takes its tabs with it.
#[cfg(not(test))]
const GRANT_POLL: Duration = Duration::from_secs(2);
#[cfg(test)]
const GRANT_POLL: Duration = Duration::from_millis(20);
/// The most tabs one process is listed with; a report past it is refused.
const MAX_TABS: usize = 64;
/// The longest target id, address and title kept.
const MAX_TARGET_ID: usize = 128;
const MAX_URL: usize = 8 * 1024;
const MAX_TITLE: usize = 1024;

/// The attached browser servers and their tabs, and who follows them.
#[derive(Debug)]
pub(crate) struct AgentTabs {
    /// By key, which grows: oldest first.
    processes: Mutex<BTreeMap<u64, Process>>,
    next_process: AtomicU64,
    next_viewer: AtomicU64,
    /// An owner whose agent tabs changed.
    changed: broadcast::Sender<BrowserAgentOwner>,
    /// Each open stream's resize channel, by the `viewer` its `attached` named.
    viewers: Mutex<HashMap<u64, mpsc::UnboundedSender<Viewport>>>,
    /// What an attached process is told (its key, then the item): the user took or handed back
    /// one of its tabs.
    told: broadcast::Sender<(u64, BrowserAgentPresence)>,
}

impl Default for AgentTabs {
    fn default() -> Self {
        Self {
            processes: Mutex::default(),
            next_process: AtomicU64::new(1),
            next_viewer: AtomicU64::new(1),
            changed: broadcast::channel(64).0,
            viewers: Mutex::default(),
            told: broadcast::channel(64).0,
        }
    }
}

#[derive(Debug)]
struct Process {
    /// The grant's instance: a report must come with the same grant.
    instance: McpInstanceId,
    owner: BrowserAgentOwner,
    tabs: Vec<BrowserAgentTab>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn invalid(why: &str) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(why.to_owned()).into()
}

const NOT_LIVE: &str = "this browser server's grant has ended";

fn no_agent_tab() -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::NotFound("agent browser tab".to_owned()).into()
}

/// The host of an http or https `url`, lower-cased, without user info or port.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.to_ascii_lowercase()
}

fn clipped(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

impl AgentTabs {
    fn tabs_of(
        &self,
        owner: BrowserAgentOwner,
        live: impl Fn(McpInstanceId) -> bool,
    ) -> Vec<BrowserAgentTab> {
        lock(&self.processes)
            .iter()
            .filter(|(_, process)| process.owner == owner && live(process.instance))
            .flat_map(|(_, process)| process.tabs.iter().cloned())
            .collect()
    }

    /// Set whether `owner`'s live tab `target_id` is held, as `held` says: the process it is
    /// in, and whether it changed. `None` when `owner` has no such tab.
    fn set_held(
        &self,
        owner: BrowserAgentOwner,
        target_id: &str,
        held: bool,
        live: impl Fn(McpInstanceId) -> bool,
    ) -> Option<(u64, BrowserAgentTab, bool)> {
        let mut processes = lock(&self.processes);
        processes
            .iter_mut()
            .filter(|(_, process)| process.owner == owner && live(process.instance))
            .find_map(|(key, process)| {
                let tab = process
                    .tabs
                    .iter_mut()
                    .find(|tab| tab.target_id == target_id)?;
                let changed = tab.held != held;
                tab.held = held;
                Some((*key, tab.clone(), changed))
            })
    }

    fn drop_process(&self, key: u64) {
        let gone = lock(&self.processes).remove(&key);
        if let Some(process) = gone
            && !process.tabs.is_empty()
        {
            let _ = self.changed.send(process.owner);
        }
    }
}

impl Service {
    /// `owner`'s agent tabs, oldest process first, each in the order it opened them. A process
    /// whose grant has ended is left out even before its presence notices.
    fn agent_tabs_of(&self, owner: BrowserAgentOwner) -> BrowserAgentTabs {
        let grants = self.browser_grants();
        let tabs = self
            .agent_tabs
            .tabs_of(owner, |instance| grants.is_live(instance));
        BrowserAgentTabs { owner, tabs }
    }

    pub(crate) async fn browser_agent_tabs_attach_now(
        &self,
        pending: PendingSubscriptionSink,
        grant: &str,
    ) -> SubscriptionResult {
        let grants = self.browser_grants();
        let Some(view) = grants.lookup(grant) else {
            pending.reject(invalid(NOT_LIVE)).await;
            return Ok(());
        };
        let key = self.agent_tabs.next_process.fetch_add(1, Ordering::SeqCst);
        lock(&self.agent_tabs.processes).insert(
            key,
            Process {
                instance: view.instance,
                owner: view.owner,
                tabs: Vec::new(),
            },
        );
        let _present = Present {
            tabs: Arc::clone(&self.agent_tabs),
            key,
        };
        // Listening before `attached`, so a take that follows the first report is never missed.
        let mut told = self.agent_tabs.told.subscribe();
        let sink = pending.accept().await?;
        sink.send(serde_json::value::to_raw_value(
            &BrowserAgentPresence::Attached { process: key },
        )?)
        .await?;
        let mut poll = tokio::time::interval(GRANT_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                got = told.recv() => match got {
                    Ok((to, item)) if to == key => {
                        sink.send(serde_json::value::to_raw_value(&item)?).await?;
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
                _ = poll.tick() => {
                    if !grants.is_live(view.instance) {
                        return Ok(());
                    }
                }
            }
        }
    }

    pub(crate) fn browser_agent_tabs_report_now(
        &self,
        grant: &str,
        process: u64,
        report: BrowserAgentTabReport,
    ) -> RpcResult<()> {
        let view = self
            .browser_grants()
            .lookup(grant)
            .ok_or_else(|| invalid(NOT_LIVE))?;
        let target = match &report {
            BrowserAgentTabReport::Opened { target_id, .. }
            | BrowserAgentTabReport::Closed { target_id } => target_id,
        };
        if target.is_empty() || target.len() > MAX_TARGET_ID {
            return Err(invalid("a tab's target id must be 1 to 128 characters"));
        }
        let owner = {
            let mut processes = lock(&self.agent_tabs.processes);
            let mine = processes
                .get_mut(&process)
                .filter(|attached| attached.instance == view.instance)
                .ok_or_else(|| {
                    invalid("this browser server is not attached: call browser.agentTabs.attach")
                })?;
            match report {
                BrowserAgentTabReport::Opened {
                    target_id,
                    url,
                    title,
                } => {
                    let url = http_url(&url).map_err(tab_error)?;
                    if url.len() > MAX_URL {
                        return Err(invalid("the tab's address is too long"));
                    }
                    // A run's browser opens only its sites, so it reports only those.
                    if let Some(sites) = &view.sites
                        && (sites.is_empty() || !site_allowed(sites, &host_of(&url)))
                    {
                        return Err(invalid("that page is not on this run's browser sites"));
                    }
                    let held = mine
                        .tabs
                        .iter()
                        .any(|kept| kept.target_id == target_id && kept.held);
                    let tab = BrowserAgentTab {
                        target_id,
                        url,
                        title: clipped(&title, MAX_TITLE),
                        held,
                    };
                    let full = mine.tabs.len() >= MAX_TABS;
                    match mine
                        .tabs
                        .iter_mut()
                        .find(|kept| kept.target_id == tab.target_id)
                    {
                        Some(kept) if *kept == tab => return Ok(()),
                        Some(kept) => *kept = tab,
                        None if full => {
                            return Err(invalid("this browser server reported too many tabs"));
                        }
                        None => mine.tabs.push(tab),
                    }
                }
                BrowserAgentTabReport::Closed { target_id } => {
                    let before = mine.tabs.len();
                    mine.tabs.retain(|kept| kept.target_id != target_id);
                    if mine.tabs.len() == before {
                        return Ok(());
                    }
                }
            }
            mine.owner
        };
        let _ = self.agent_tabs.changed.send(owner);
        Ok(())
    }

    pub(crate) fn browser_agent_tabs_list_now(&self, owner: BrowserAgentOwner) -> BrowserAgentTabs {
        self.agent_tabs_of(owner)
    }

    pub(crate) async fn browser_agent_tabs_subscribe_now(
        &self,
        pending: PendingSubscriptionSink,
        owner: BrowserAgentOwner,
    ) -> SubscriptionResult {
        // Listening before the first list, so no change in between is missed.
        let mut changed = self.agent_tabs.changed.subscribe();
        let sink = pending.accept().await?;
        let mut last = self.agent_tabs_of(owner);
        sink.send(serde_json::value::to_raw_value(&last)?).await?;
        let mut poll = tokio::time::interval(GRANT_POLL);
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = sink.closed() => return Ok(()),
                got = changed.recv() => match got {
                    Ok(other) if other != owner => continue,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
                },
                // A grant that ended drops its tabs before its presence notices.
                _ = poll.tick() => {}
            }
            let now = self.agent_tabs_of(owner);
            if now != last {
                sink.send(serde_json::value::to_raw_value(&now)?).await?;
                last = now;
            }
        }
    }

    /// Whether `target_id` is one of `owner`'s agent tabs now.
    fn agent_tab_is(&self, owner: BrowserAgentOwner, target_id: &str) -> bool {
        self.agent_tabs_of(owner)
            .tabs
            .iter()
            .any(|tab| tab.target_id == target_id)
    }

    pub(crate) async fn browser_agent_tabs_stream_now(
        &self,
        pending: PendingSubscriptionSink,
        owner: BrowserAgentOwner,
        target_id: String,
        shown: BrowserViewport,
    ) -> SubscriptionResult {
        let started = async {
            let shown = viewport(shown)?;
            if !self.agent_tab_is(owner, &target_id) {
                return Err(ApiError::NotFound("agent browser tab".to_owned()).into());
            }
            let profile = self.owner_browser_profile(owner).await?;
            let session = self.browser_tabs(profile).await?;
            session.watch(&target_id).await.map_err(|err| match err {
                TabError::NoTab(_) => ApiError::NotFound("agent browser tab".to_owned()).into(),
                err => tab_error(err),
            })?;
            let state = session.state(&target_id).map_err(tab_error)?;
            let viewer = session.subscribe(&target_id, shown).map_err(tab_error)?;
            RpcResult::Ok((session, state, viewer))
        };
        let (session, mut state, mut viewer) = match started.await {
            Ok(started) => started,
            Err(err) => {
                pending.reject(err).await;
                return Ok(());
            }
        };
        let key = self.agent_tabs.next_viewer.fetch_add(1, Ordering::SeqCst);
        let (resize, mut resized) = mpsc::unbounded_channel();
        lock(&self.agent_tabs.viewers).insert(key, resize);
        let ended = async {
            let sink = pending.accept().await?;
            // The stream ends once the tab is no longer this owner's: closed, or its process gone.
            let mut changed = self.agent_tabs.changed.subscribe();
            let gone = async {
                let mut poll = tokio::time::interval(GRANT_POLL);
                loop {
                    tokio::select! {
                        got = changed.recv() => {
                            if matches!(got, Err(broadcast::error::RecvError::Closed)) {
                                return;
                            }
                        }
                        _ = poll.tick() => {}
                    }
                    if !self.agent_tab_is(owner, &target_id) {
                        return;
                    }
                }
            };
            relay(&sink, key, &mut state, &mut viewer, &mut resized, gone).await
        }
        .await;
        lock(&self.agent_tabs.viewers).remove(&key);
        drop(viewer);
        // The last viewer gone: otd's session leaves the agent's tab alone.
        session.release(&target_id).await;
        ended
    }

    pub(crate) fn browser_agent_tabs_resize_now(
        &self,
        viewer: u64,
        shown: BrowserViewport,
    ) -> RpcResult<()> {
        let shown = viewport(shown)?;
        match lock(&self.agent_tabs.viewers).get(&viewer) {
            Some(resize) if resize.send(shown).is_ok() => Ok(()),
            _ => Err(ApiError::NotFound("agent browser tab stream".to_owned()).into()),
        }
    }
}

impl Service {
    pub(crate) fn browser_agent_tabs_take_control_now(
        &self,
        owner: BrowserAgentOwner,
        target_id: &str,
    ) -> RpcResult<()> {
        let grants = self.browser_grants();
        let (process, _, changed) = self
            .agent_tabs
            .set_held(owner, target_id, true, |instance| grants.is_live(instance))
            .ok_or_else(no_agent_tab)?;
        if changed {
            let _ = self.agent_tabs.told.send((
                process,
                BrowserAgentPresence::Held {
                    target_id: target_id.to_owned(),
                },
            ));
            let _ = self.agent_tabs.changed.send(owner);
        }
        Ok(())
    }

    pub(crate) async fn browser_agent_tabs_hand_back_now(
        &self,
        owner: BrowserAgentOwner,
        target_id: &str,
    ) -> RpcResult<()> {
        let grants = self.browser_grants();
        let (process, tab, changed) = self
            .agent_tabs
            .set_held(owner, target_id, false, |instance| grants.is_live(instance))
            .ok_or_else(no_agent_tab)?;
        if changed {
            let url = self.agent_tab_url(owner, &tab).await;
            let _ = self.agent_tabs.told.send((
                process,
                BrowserAgentPresence::HandedBack {
                    target_id: target_id.to_owned(),
                    url,
                },
            ));
            let _ = self.agent_tabs.changed.send(owner);
        }
        Ok(())
    }

    /// Hand back every tab of `owner`'s the user holds: its thread was archived.
    pub(crate) async fn hand_back_agent_tabs(&self, owner: BrowserAgentOwner) {
        let held: Vec<String> = self
            .agent_tabs_of(owner)
            .tabs
            .into_iter()
            .filter(|tab| tab.held)
            .map(|tab| tab.target_id)
            .collect();
        for target_id in held {
            let _ = self
                .browser_agent_tabs_hand_back_now(owner, &target_id)
                .await;
        }
    }

    /// Where `tab`'s page is now: as `otd`'s own connection last saw it while the user watched,
    /// else as the agent last reported it.
    async fn agent_tab_url(&self, owner: BrowserAgentOwner, tab: &BrowserAgentTab) -> String {
        let profile = self.owner_browser_profile(owner).await.ok().flatten();
        let session = self.browser_tabs_if_open(profile).await;
        session
            .and_then(|session| session.state(&tab.target_id).ok())
            .map(|state| state.borrow().url.clone())
            .filter(|url| http_url(url).is_ok())
            .unwrap_or_else(|| tab.url.clone())
    }

    pub(crate) async fn browser_agent_tabs_input_now(
        &self,
        owner: BrowserAgentOwner,
        target_id: &str,
        shown: BrowserViewport,
        input: BrowserInput,
    ) -> RpcResult<()> {
        let shown = viewport(shown)?;
        let tab = self
            .agent_tabs_of(owner)
            .tabs
            .into_iter()
            .find(|tab| tab.target_id == target_id)
            .ok_or_else(no_agent_tab)?;
        if !tab.held {
            return Err(invalid(
                "take control of the agent's tab before sending it input",
            ));
        }
        let profile = self.owner_browser_profile(owner).await?;
        let session = self.browser_tabs(profile).await?;
        send_input(&session, target_id, shown, input)
            .await
            .map_err(tab_error)
    }
}

/// Drops an attached process, and its tabs, when its presence ends.
struct Present {
    tabs: Arc<AgentTabs>,
    key: u64,
}

impl Drop for Present {
    fn drop(&mut self) {
        self.tabs.drop_process(self.key);
    }
}

#[cfg(test)]
mod tests;
