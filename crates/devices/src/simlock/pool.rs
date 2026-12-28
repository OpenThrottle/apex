//! One pool: what it can lease, and the leases that are held.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use futures_util::future::join_all;
use tokio::time::Instant;

use super::PoolAddress;
use super::gateway::{Capability, Catalog, Fault, Gateway, Lease, Platform, Status, Transport};
use super::lease::LeaseRunner;
use crate::device::{DeviceState, HostDevice, HostDeviceId, PoolDevice};
use crate::host::{DeviceHost, Error};
use crate::remote::Reached;

/// How long a pool may take to be listed. A client asks for the list again and again.
const LIST_LIMIT: Duration = Duration::from_secs(8);
/// How long what a pool can make is taken to be the same.
const CATALOG_FOR: Duration = Duration::from_secs(60);
/// Between two tries to renew a lease that did not work, or to follow a request.
const AGAIN: Duration = Duration::from_secs(5);
/// Simlock's own default, for a lease that does not say.
const DEFAULT_TTL: Duration = Duration::from_secs(15 * 60);
/// A lease may wait in the pool's queue, then for a first boot.
const LEASE_LIMIT: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(200);

/// How a pool stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoolStatus {
    /// As [`PoolAddress::name`] writes it, and as it is in a [`PoolDevice`].
    pub name: String,
    pub reached: Reached,
    /// What it will not do, in words for the user: its screens or its input are off.
    pub note: Option<String>,
    /// The names of the devices that are leased from it.
    pub leased: Vec<String>,
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

enum Held {
    /// Asked for. None until the pool has given the request an id.
    Asking {
        request: Option<String>,
        _following: Option<AbortOnDrop>,
    },
    Leased {
        id: String,
        host: Box<DeviceHost>,
        /// What `host` calls the device.
        device: HostDeviceId,
        _renewing: AbortOnDrop,
    },
}

#[derive(Default)]
struct State {
    reached: Reached,
    note: Option<String>,
    /// What can be leased, in the pool's order.
    catalog: Vec<PoolDevice>,
    catalog_read: Option<Instant>,
    held: HashMap<PoolDevice, Held>,
    /// Why the last lease of a device was not given, or ended.
    failures: HashMap<PoolDevice, String>,
    /// Leases that were given back, which a list from before may still have.
    returned: HashSet<String>,
}

/// A gateway and what is leased from it. The leases outlive it: dropping it only stops their renewal.
pub(crate) struct Pool {
    name: String,
    gateway: Gateway,
    state: Mutex<State>,
}

impl Pool {
    pub(crate) fn new(address: &PoolAddress, transport: Arc<dyn Transport>) -> Arc<Self> {
        Arc::new(Self {
            name: address.name().to_owned(),
            gateway: Gateway::new(transport),
            state: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Whether the gateway answers and takes the token.
    pub(crate) async fn check(&self) -> Result<(), String> {
        let status = self.gateway.status().await;
        status.map(|_| ()).map_err(|why| why.to_string())
    }

    pub(crate) fn status(&self) -> PoolStatus {
        let state = self.lock();
        let leased = state.held.iter().filter_map(|(device, held)| match held {
            Held::Leased { .. } => Some(device.model.clone()),
            Held::Asking { .. } => None,
        });
        let mut leased: Vec<String> = leased.collect();
        leased.sort();
        PoolStatus {
            name: self.name.clone(),
            reached: state.reached.clone(),
            note: state.note.clone(),
            leased,
        }
    }

    /// Ask the pool what it has and which leases this token holds.
    pub(crate) async fn refresh(self: &Arc<Self>) {
        let asked = tokio::time::timeout(LIST_LIMIT, self.ask()).await;
        let reached = match asked {
            Ok(Ok(())) => Reached::Yes,
            Ok(Err(why)) => Reached::No(why.to_string()),
            Err(_) => Reached::No("it did not answer in time".to_owned()),
        };
        self.lock().reached = reached;
    }

    async fn ask(self: &Arc<Self>) -> Result<(), Fault> {
        let fresh = self
            .lock()
            .catalog_read
            .is_some_and(|read| read.elapsed() < CATALOG_FOR);
        let catalog = async {
            if fresh {
                return Ok(());
            }
            let (catalog, status) =
                tokio::try_join!(self.gateway.catalog(), self.gateway.status())?;
            let mut state = self.lock();
            state.catalog = devices(&self.name, &catalog);
            state.note = note(&status);
            state.catalog_read = Some(Instant::now());
            Ok(())
        };
        tokio::try_join!(catalog, self.sync())?;
        Ok(())
    }

    /// Learn which leases there are: those of an otd that ran before this one are taken over, and those
    /// that ended are forgotten.
    async fn sync(self: &Arc<Self>) -> Result<(), Fault> {
        let before: HashSet<String> = self.lease_ids().into_iter().collect();
        let there = self.gateway.lease_ids().await?;
        let ended = before.iter().filter(|id| !there.contains(id));
        for id in ended {
            self.lost(id, "its lease ended");
        }
        let new = |id: &&String| !before.contains(*id) && !self.lock().returned.contains(*id);
        let found = there.iter().filter(new);
        let found = join_all(found.map(|id| self.gateway.lease(id))).await;
        for lease in found {
            match lease {
                Ok(lease) => {
                    let device = PoolDevice {
                        pool: self.name.clone(),
                        ios: lease.is_ios(),
                        os: lease.os.clone(),
                        model: lease.device.clone(),
                    };
                    // One that is being asked for is told by its request.
                    if !self.lock().held.contains_key(&device) {
                        self.hold(device, lease);
                    }
                }
                Err(why) if why.is_lease_gone() => {}
                Err(why) => return Err(why),
            }
        }
        Ok(())
    }

    fn lease_ids(&self) -> Vec<String> {
        let state = self.lock();
        let ids = state.held.values().filter_map(|held| match held {
            Held::Leased { id, .. } => Some(id.clone()),
            Held::Asking { .. } => None,
        });
        ids.collect()
    }

    fn lost(&self, id: &str, why: &str) {
        let mut state = self.lock();
        let device = state.held.iter().find_map(|(device, held)| match held {
            Held::Leased { id: held, .. } if held == id => Some(device.clone()),
            _ => None,
        });
        if let Some(device) = device {
            state.held.remove(&device);
            state.failures.insert(device, why.to_owned());
        }
    }

    /// Everything that can be leased, and what is leased besides.
    pub(crate) fn devices(&self) -> Vec<HostDevice> {
        let state = self.lock();
        let mut besides: Vec<&PoolDevice> = state
            .held
            .keys()
            .filter(|device| !state.catalog.contains(device))
            .collect();
        besides.sort_by(|a, b| (&a.model, &a.os).cmp(&(&b.model, &b.os)));
        let all = state.catalog.iter().chain(besides);
        all.map(|device| state.describe(device)).collect()
    }

    fn describe(&self, device: &PoolDevice) -> HostDevice {
        self.lock().describe(device)
    }

    /// Ask for a lease of `device`. Returns once the pool has taken the request, which it may refuse.
    pub(crate) async fn boot(self: &Arc<Self>, device: &PoolDevice) -> Result<HostDevice, Error> {
        {
            let mut state = self.lock();
            if state.held.contains_key(device) {
                return Ok(state.describe(device));
            }
            state.failures.remove(device);
            let asking = Held::Asking {
                request: None,
                _following: None,
            };
            state.held.insert(device.clone(), asking);
        }
        // Runs to its end even when the caller gives up, so that no lease is left unknown.
        let (pool, wanted) = (Arc::clone(self), device.clone());
        let asked = tokio::spawn(async move { pool.request(&wanted).await }).await;
        let asked = asked.unwrap_or_else(|err| Err(err.to_string()));
        asked.map_err(|why| Error::Boot(device.model.clone(), why))?;
        Ok(self.describe(device))
    }

    async fn request(self: &Arc<Self>, device: &PoolDevice) -> Result<(), String> {
        let platform = if device.ios { "ios" } else { "android" };
        let asked = self
            .gateway
            .request(platform, &device.model, &device.os)
            .await;
        let request = match asked {
            Ok(request) => request,
            Err(why) => {
                self.lock().held.remove(device);
                let why = self.refused(why).await;
                return Err(why);
            }
        };
        let id = request.id.clone();
        if let Some(outcome) = request.outcome() {
            self.settle(device, outcome);
            return Ok(());
        }
        let following = tokio::spawn({
            let (pool, device, id) = (Arc::downgrade(self), device.clone(), id.clone());
            async move { follow(&pool, &device, &id).await }
        });
        let following = AbortOnDrop(following.abort_handle());
        let called_off = match self.lock().held.get_mut(device) {
            Some(held @ Held::Asking { .. }) => {
                *held = Held::Asking {
                    request: Some(id.clone()),
                    _following: Some(following),
                };
                false
            }
            // Given already.
            Some(Held::Leased { .. }) => false,
            None => true,
        };
        if called_off {
            self.call_off(&id).await;
        }
        Ok(())
    }

    /// Why the pool gave nothing. An agent token has one lease unless the pool's owner allows more.
    async fn refused(self: &Arc<Self>, why: Fault) -> String {
        if why.code != "REQUESTER_ALREADY_LEASED" {
            return why.to_string();
        }
        let _ = self.sync().await;
        let has = self.status().leased.join(", ");
        if has.is_empty() {
            return format!("this token already has a device of the pool: {why}");
        }
        format!(
            "the pool gives this token one device at a time, and it has {has}: return that first"
        )
    }

    fn settle(self: &Arc<Self>, device: &PoolDevice, outcome: Result<Lease, Fault>) {
        match outcome {
            Ok(lease) => self.hold(device.clone(), lease),
            Err(why) => {
                let mut state = self.lock();
                state.held.remove(device);
                state.failures.insert(device.clone(), why.to_string());
            }
        }
    }

    /// Hold a lease, and renew it until it is returned.
    fn hold(self: &Arc<Self>, device: PoolDevice, lease: Lease) {
        let inner = if lease.is_ios() {
            HostDeviceId::Simulator(lease.udid.clone())
        } else {
            HostDeviceId::Adb(lease.address.clone().unwrap_or(lease.udid.clone()))
        };
        let described = HostDevice {
            id: inner.clone(),
            state: DeviceState::Booted,
            serial: (!lease.is_ios()).then(|| lease.address.clone().unwrap_or(lease.udid.clone())),
            ..plain(&device)
        };
        let (id, ttl) = (lease.id.clone(), Duration::from_millis(lease.ttl_ms));
        let runner = LeaseRunner::new(self.gateway.clone(), lease);
        let renewing = tokio::spawn({
            let (pool, id) = (Arc::downgrade(self), id.clone());
            async move { renew(&pool, &id, ttl).await }
        });
        let mut state = self.lock();
        state.failures.remove(&device);
        let held = Held::Leased {
            id,
            host: Box::new(DeviceHost::leased(described, Arc::new(runner))),
            device: inner,
            _renewing: AbortOnDrop(renewing.abort_handle()),
        };
        state.held.insert(device, held);
    }

    /// The device as it is, when it is leased or being leased.
    pub(crate) fn running(&self, device: &PoolDevice) -> Result<HostDevice, Error> {
        let described = self.describe(device);
        match (described.state, described.problem.clone()) {
            (DeviceState::Shutdown, Some(problem)) => Err(Error::Boot(described.name, problem)),
            (DeviceState::Shutdown, None) => Err(Error::NotLeased(described.name)),
            _ => Ok(described),
        }
    }

    /// Wait until the pool has given the device.
    pub(crate) async fn attach(&self, device: &PoolDevice) -> Result<HostDevice, Error> {
        let deadline = Instant::now() + LEASE_LIMIT;
        loop {
            let described = self.running(device)?;
            if described.state == DeviceState::Booted {
                return Ok(described);
            }
            if Instant::now() >= deadline {
                let why = format!(
                    "still waiting for it after {} min",
                    LEASE_LIMIT.as_secs() / 60
                );
                return Err(Error::Boot(described.name, why));
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// The leased device: its host, and what that calls it.
    pub(crate) fn leased(&self, device: &PoolDevice) -> Result<(DeviceHost, HostDeviceId), Error> {
        let running = self.running(device)?;
        match self.lock().held.get(device) {
            Some(Held::Leased { host, device, .. }) => Ok((host.as_ref().clone(), device.clone())),
            _ => Err(Error::Starting(running.name)),
        }
    }

    /// Give a device back, or call off the request for it. The pool wipes it.
    pub(crate) async fn give_back(&self, device: &PoolDevice) -> Result<(), Error> {
        let (lease, request) = {
            let mut state = self.lock();
            match state.held.get(device) {
                None => return Ok(()),
                Some(Held::Leased { id, .. }) => (Some(id.clone()), None),
                Some(Held::Asking { request, .. }) => {
                    let request = request.clone();
                    state.held.remove(device);
                    (None, request)
                }
            }
        };
        if let Some(request) = request {
            self.call_off(&request).await;
        }
        let Some(id) = lease else {
            return Ok(());
        };
        self.release(&id)
            .await
            .map_err(|why| Error::Return(device.model.clone(), why.to_string()))?;
        let mut state = self.lock();
        if matches!(state.held.get(device), Some(Held::Leased { id: held, .. }) if *held == id) {
            state.held.remove(device);
        }
        Ok(())
    }

    async fn release(&self, id: &str) -> Result<(), Fault> {
        match self.gateway.release(id).await {
            Err(why) if !why.is_lease_gone() => Err(why),
            _ => {
                self.lock().returned.insert(id.to_owned());
                Ok(())
            }
        }
    }

    /// Cancel a request; one that was granted a moment ago is a lease to give back.
    async fn call_off(&self, request: &str) {
        if self.gateway.cancel(request).await.is_ok() {
            return;
        }
        if let Ok(request) = self.gateway.follow(request).await
            && let Some(Ok(lease)) = request.outcome()
        {
            let _ = self.release(&lease.id).await;
        }
    }

    /// Give everything back, before the pool is forgotten.
    pub(crate) async fn give_all_back(&self) -> Result<(), Error> {
        let held: Vec<PoolDevice> = self.lock().held.keys().cloned().collect();
        let given = join_all(held.iter().map(|device| self.give_back(device))).await;
        given.into_iter().collect()
    }
}

impl State {
    fn describe(&self, device: &PoolDevice) -> HostDevice {
        let offline = match &self.reached {
            Reached::No(why) => Some(why.clone()),
            _ => None,
        };
        HostDevice {
            state: match self.held.get(device) {
                None => DeviceState::Shutdown,
                Some(Held::Asking { .. }) => DeviceState::Booting,
                Some(Held::Leased { .. }) => DeviceState::Booted,
            },
            offline: offline.is_some(),
            problem: offline.or_else(|| self.failures.get(device).cloned()),
            ..plain(device)
        }
    }
}

/// A device nobody holds.
fn plain(device: &PoolDevice) -> HostDevice {
    HostDevice {
        id: HostDeviceId::Pool(device.clone()),
        machine: None,
        offline: false,
        name: device.model.clone(),
        kind: device.kind(),
        os_version: Some(device.os.clone()),
        state: DeviceState::Shutdown,
        foldable: None,
        serial: None,
        problem: None,
    }
}

/// Wait for a request to be granted or refused.
async fn follow(pool: &Weak<Pool>, device: &PoolDevice, id: &str) {
    loop {
        let Some(gateway) = pool.upgrade().map(|pool| pool.gateway.clone()) else {
            return;
        };
        let asked = Instant::now();
        let outcome = match gateway.follow(id).await {
            Ok(request) => request.outcome(),
            Err(why) if why.code == "UNKNOWN_LEASE_REQUEST" => Some(Err(why)),
            // The line may come back.
            Err(_) => None,
        };
        let Some(pool) = pool.upgrade() else {
            return;
        };
        if let Some(outcome) = outcome {
            pool.settle(device, outcome);
            return;
        }
        drop(pool);
        // A change is told at once, but one stage may follow another quickly.
        let rest = if asked.elapsed() < Duration::from_secs(1) {
            Duration::from_secs(1)
        } else {
            Duration::ZERO
        };
        tokio::time::sleep(rest).await;
    }
}

/// Renew a lease each third of its time, as Simlock advises.
async fn renew(pool: &Weak<Pool>, id: &str, ttl: Duration) {
    let ttl = if ttl.is_zero() { DEFAULT_TTL } else { ttl };
    let mut wait = ttl / 3;
    loop {
        tokio::time::sleep(wait).await;
        let Some(pool) = pool.upgrade() else {
            return;
        };
        wait = match pool.gateway.renew(id).await {
            Ok(()) => ttl / 3,
            Err(why) if why.is_lease_gone() || why.code == "FORBIDDEN" => {
                pool.lost(id, "its lease ended");
                return;
            }
            Err(_) => AGAIN.min(ttl / 3),
        };
    }
}

/// What a pool can make for anyone: each model once, on the newest version it runs.
fn devices(pool: &str, catalog: &Catalog) -> Vec<PoolDevice> {
    let of = |platform: &Platform| {
        let ios = platform.platform == "ios";
        let known = ios || platform.platform == "android";
        let made = known && platform.virtual_devices != Some(false);
        let models = platform.models.iter().filter(|_| made).filter(|model| {
            let details = platform.model_details.get(*model);
            !details.is_some_and(|details| details.legacy)
        });
        let devices = models.filter_map(|model| {
            let runtimes = platform.model_runtimes.get(model);
            let tagged = platform.tag_only_runtimes.get(model);
            let runtimes = runtimes.unwrap_or(&platform.runtimes).iter();
            let runtimes = runtimes.filter(|os| !tagged.is_some_and(|tagged| tagged.contains(os)));
            Some(PoolDevice {
                pool: pool.to_owned(),
                ios,
                os: runtimes.max_by_key(|os| version(os))?.clone(),
                model: model.clone(),
            })
        });
        devices.collect::<Vec<_>>()
    };
    let (mut ios, android): (Vec<_>, Vec<_>) = catalog
        .platforms
        .iter()
        .flat_map(of)
        .partition(|device| device.ios);
    ios.extend(android);
    ios
}

fn version(os: &str) -> Vec<u32> {
    os.split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// What the pool will not do. A gateway's workers each have their own capabilities, and one that does
/// not say any is from before there were some.
fn note(status: &Status) -> Option<String> {
    let has = |capabilities: &[Capability], name: &str| {
        let mut all = capabilities.iter();
        all.any(|one| one.name == name && one.state == "available")
    };
    let has = |name: &str| {
        has(&status.capabilities, name)
            || status
                .workers
                .iter()
                .any(|worker| has(&worker.capabilities, name))
    };
    let mut said = status.workers.iter().map(|worker| &worker.capabilities);
    if status.capabilities.is_empty() && said.all(Vec::is_empty) {
        return Some(
            "It does not say whether screens and input are on: that takes Simlock 0.9.0 or later"
                .to_owned(),
        );
    }
    let off = match (has("stream"), has("input")) {
        (true, true) => return None,
        (false, false) => {
            "Screens and input are off there: set capabilities.stream.enabled and capabilities.input.enabled"
        }
        (false, true) => "Screens are off there: set capabilities.stream.enabled",
        (true, false) => "Input is off there: set capabilities.input.enabled",
    };
    Some(format!("{off} on its workers"))
}
