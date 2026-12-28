//! The devices of this machine and of the ones added over SSH, under one roof. Everything here takes a
//! [`DeviceId`] and hands it to the [`DeviceHost`] of its machine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use futures_util::future::join_all;
use ot_ssh::{Ssh, SshError, Target};
use sha2::{Digest as _, Sha256};

use crate::controls::{Change, Controls, Inspection};
use crate::device::{DeviceId, HostDevice, HostDeviceId};
use crate::discover::{Requirement, ToolState};
use crate::helpers::{Helper, HelperState, HelperStatus, MachineVersions};
use crate::host::{DeviceHost, Error, Listing};
use crate::remote::{Check, HelperSource, Reached, RemoteHost, hex};
use crate::run::{Runner, SystemRunner};
use crate::screen::Screen;
use crate::ssh::{SshRunner, system_ssh};

/// How long a machine may take to say its versions: a client gives up on an answer after 60 s.
const VERSIONS_LIMIT: Duration = Duration::from_secs(45);
/// The file in otd's data folder with the name it goes by on other machines.
const OWNER: &str = "device-helpers-id";

/// The name this otd marks its folders on other machines with. It is made once and kept.
fn owner(data_dir: &Path) -> String {
    let path = data_dir.join(OWNER);
    if let Ok(kept) = std::fs::read_to_string(&path) {
        let kept = kept.trim();
        if !kept.is_empty() && kept.chars().all(|c| c.is_ascii_alphanumeric()) {
            return kept.to_owned();
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seed = format!("{now:?} {} {}", std::process::id(), data_dir.display());
    let made: String = hex(&Sha256::digest(seed))[..12].to_owned();
    // Without the file the next start has another name, and leaves this one's folders behind.
    let _ = std::fs::write(&path, &made);
    made
}

/// How machines are reached: what runs `ssh`, and the `ssh` to run.
#[derive(Clone)]
pub(crate) struct Link {
    pub(crate) runner: Arc<dyn Runner>,
    pub(crate) ssh: Arc<dyn Fn() -> Result<Ssh, SshError> + Send + Sync>,
    pub(crate) source: HelperSource,
}

/// How a machine added over SSH stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    /// As [`Target::display`] writes it, and as it is in a [`DeviceId`].
    pub name: String,
    pub reached: Reached,
    /// Its devices as they were listed last, to be kept for [`DeviceHosts::add`].
    pub seen: Vec<HostDevice>,
    /// The helper that is being installed there now: "Updating the simulator helper on studio…".
    pub updating: Option<String>,
}

/// This machine's devices and those of the machines added over SSH. Cheap to clone; every clone has the
/// same machines.
#[derive(Clone)]
pub struct DeviceHosts {
    here: DeviceHost,
    /// In the order they were added.
    there: Arc<RwLock<Vec<Arc<RemoteHost>>>>,
    link: Link,
}

impl std::fmt::Debug for DeviceHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceHosts").finish_non_exhaustive()
    }
}

impl DeviceHosts {
    /// The real tools, here and there. `version` is otd's: it names the folder of the helpers on another
    /// machine, and the release they come from when this program does not run there. `data_dir` is
    /// otd's: a file in it tells this otd from another that uses the same machine, so that neither
    /// removes the other's helpers.
    #[must_use]
    pub fn system(version: &str, data_dir: Option<&Path>) -> Self {
        let owner = data_dir.map_or_else(|| "shared".to_owned(), owner);
        let source = HelperSource::new(version, std::env::current_exe().ok(), owner);
        Self::new(
            DeviceHost::system(),
            Link {
                runner: Arc::new(SystemRunner),
                ssh: Arc::new(system_ssh),
                source,
            },
        )
    }

    pub(crate) fn new(here: DeviceHost, link: Link) -> Self {
        Self {
            here,
            there: Arc::default(),
            link,
        }
    }

    fn machine(&self, name: &str) -> Option<Arc<RemoteHost>> {
        let there = self.there.read().unwrap_or_else(PoisonError::into_inner);
        there.iter().find(|host| host.name() == name).cloned()
    }

    fn all(&self) -> Vec<Arc<RemoteHost>> {
        let there = self.there.read().unwrap_or_else(PoisonError::into_inner);
        there.clone()
    }

    fn connect(&self, target: &Target, seen: Vec<HostDevice>) -> Result<Arc<RemoteHost>, SshError> {
        let ssh = (self.link.ssh)()?;
        let runner = SshRunner::new(Arc::clone(&self.link.runner), ssh, target.clone());
        let host = RemoteHost::new(runner, self.link.source.clone(), seen);
        Ok(Arc::new(host))
    }

    /// Use the devices of `target` too. Nothing is run yet. `seen` are the devices it had
    /// ([`Machine::seen`]), which are shown until it answers. One that is there already is left as it is.
    pub fn add(&self, target: &Target, seen: Vec<HostDevice>) -> Result<(), SshError> {
        let host = self.connect(target, seen)?;
        let mut there = self.there.write().unwrap_or_else(PoisonError::into_inner);
        if !there.iter().any(|known| known.name() == host.name()) {
            there.push(host);
        }
        Ok(())
    }

    /// Forget a machine. Its devices go on as they are, and what was put on it stays.
    pub fn remove(&self, name: &str) {
        let mut there = self.there.write().unwrap_or_else(PoisonError::into_inner);
        there.retain(|host| host.name() != name);
    }

    /// The machines, as they stood when they were asked last.
    #[must_use]
    pub fn machines(&self) -> Vec<Machine> {
        let machine = |host: &Arc<RemoteHost>| Machine {
            name: host.name().to_owned(),
            reached: host.reached(),
            seen: host.seen(),
            updating: host.preparing(),
        };
        self.all().iter().map(machine).collect()
    }

    /// Ask every machine for its devices, for a few seconds at most.
    pub async fn refresh(&self) {
        let there = self.all();
        join_all(there.iter().map(RemoteHost::refresh)).await;
    }

    /// Look at `target`, added or not, and say what is there and what is missing.
    pub async fn check(&self, target: &Target) -> Result<Vec<Check>, SshError> {
        Ok(self.connect(target, Vec::new())?.check().await)
    }

    /// What each machine has of the platform tools and of otd's helpers, this one first. It installs
    /// nothing.
    pub async fn versions(&self) -> Vec<MachineVersions> {
        let there = self.all();
        let there = there.iter().map(async |host| {
            let versions = tokio::time::timeout(VERSIONS_LIMIT, host.versions());
            versions.await.unwrap_or_else(|_| MachineVersions {
                machine: Some(host.name().to_owned()),
                tools: Vec::new(),
                helpers: Vec::new(),
                problem: Some("It did not answer in time".to_owned()),
            })
        });
        let (here, there) = tokio::join!(self.versions_here(), join_all(there));
        std::iter::once(here).chain(there).collect()
    }

    /// This machine's own copies of the helpers are inside otd, so they always fit.
    async fn versions_here(&self) -> MachineVersions {
        let (listing, tools, devices) = tokio::join!(
            self.here.list(),
            self.here.tool_versions(),
            self.here.device_helpers()
        );
        let has = |requirement| {
            let mut tools = listing.tools.iter();
            tools.any(|tool| tool.requirement == requirement && tool.state == ToolState::Ready)
        };
        let version = self.link.source.version();
        let own = [
            (Helper::Simulator, Requirement::Xcode),
            (Helper::AndroidServer, Requirement::PlatformTools),
        ];
        let own = own.into_iter().filter(|(_, needs)| has(*needs));
        let own = own.map(|(helper, _)| HelperStatus {
            helper,
            device: None,
            installed: Some(version.to_owned()),
            wanted: version.to_owned(),
            state: HelperState::Current,
        });
        MachineVersions {
            machine: None,
            tools,
            helpers: own.chain(devices).collect(),
            problem: None,
        }
    }

    /// Install the pinned version of a helper now: on `machine`, or on `device` there.
    pub async fn update_helper(
        &self,
        machine: Option<&str>,
        helper: Helper,
        device: Option<&HostDeviceId>,
    ) -> Result<(), Error> {
        let host = match machine {
            Some(name) => {
                let host = self.machine(name);
                let host = host.ok_or_else(|| Error::NoMachine(name.to_owned()))?;
                host.update_helpers(helper).await?;
                host.host_now().clone()
            }
            None => self.here.clone(),
        };
        match device {
            Some(device) => host.update_server(device).await,
            None => Ok(()),
        }
    }

    /// The helper that is being installed on the machine of a device, or on a device there.
    #[must_use]
    pub fn preparing(&self, id: &DeviceId) -> Option<String> {
        match &id.machine {
            None => self.here.preparing(),
            Some(name) => self.machine(name)?.preparing(),
        }
    }

    /// This machine's devices and tools alone.
    pub async fn list_here(&self) -> Listing {
        self.here.list().await
    }

    /// Every machine's devices, this one's first, and where this one's tools stand. A machine that
    /// cannot be reached has the devices it had, each [`HostDevice::offline`] with the reason.
    pub async fn list(&self) -> Listing {
        let (mut listing, ()) = tokio::join!(self.here.list(), self.refresh());
        for host in self.all() {
            listing.devices.extend(host.devices());
        }
        listing
    }

    /// The host of a device, once its machine answers. For its screen the helpers have to be there.
    async fn on(&self, id: &DeviceId, screen: bool) -> Result<DeviceHost, Error> {
        let Some(name) = &id.machine else {
            return Ok(self.here.clone());
        };
        let machine = self.machine(name);
        let machine = machine.ok_or_else(|| Error::NoMachine(name.clone()))?;
        let host = if screen {
            machine.host_with_helpers().await?
        } else {
            machine.host().await?
        };
        Ok(host.clone())
    }

    /// [`DeviceHost::boot`].
    pub async fn boot(&self, id: &DeviceId) -> Result<HostDevice, Error> {
        let booted = self.on(id, false).await?.boot(&id.device).await;
        booted.map(|device| placed(device, id))
    }

    /// [`DeviceHost::running`].
    pub async fn running(&self, id: &DeviceId) -> Result<HostDevice, Error> {
        let running = self.on(id, false).await?.running(&id.device).await;
        running.map(|device| placed(device, id))
    }

    /// [`DeviceHost::attach`].
    pub async fn attach(&self, id: &DeviceId) -> Result<HostDevice, Error> {
        let attached = self.on(id, false).await?.attach(&id.device).await;
        attached.map(|device| placed(device, id))
    }

    /// [`DeviceHost::shutdown`].
    pub async fn shutdown(&self, id: &DeviceId) -> Result<(), Error> {
        self.on(id, false).await?.shutdown(&id.device).await
    }

    /// [`DeviceHost::open`].
    pub async fn open(&self, id: &DeviceId) -> Result<Arc<Screen>, Error> {
        if let Some(screen) = self.opened(id) {
            return Ok(screen);
        }
        self.on(id, true).await?.open(&id.device).await
    }

    /// [`DeviceHost::opened`].
    #[must_use]
    pub fn opened(&self, id: &DeviceId) -> Option<Arc<Screen>> {
        match &id.machine {
            None => self.here.opened(&id.device),
            Some(name) => self.machine(name)?.host_now().opened(&id.device),
        }
    }

    /// [`DeviceHost::screenshot`].
    pub async fn screenshot(&self, id: &DeviceId) -> Result<Vec<u8>, Error> {
        self.on(id, false).await?.screenshot(&id.device).await
    }

    /// [`DeviceHost::fold`].
    pub async fn fold(&self, id: &DeviceId, folded: bool) -> Result<(), Error> {
        self.on(id, false).await?.fold(&id.device, folded).await
    }

    /// [`DeviceHost::controls`].
    pub async fn controls(&self, id: &DeviceId) -> Result<Controls, Error> {
        self.on(id, true).await?.controls(&id.device).await
    }

    /// [`DeviceHost::change`].
    pub async fn change(&self, id: &DeviceId, change: &Change) -> Result<(), Error> {
        self.on(id, false).await?.change(&id.device, change).await
    }

    /// [`DeviceHost::inspect`].
    pub async fn inspect(&self, id: &DeviceId) -> Result<Inspection, Error> {
        self.on(id, true).await?.inspect(&id.device).await
    }

    /// [`DeviceHost::install`]. `path` is on this machine, whichever the device is on.
    pub async fn install(&self, id: &DeviceId, path: &Path) -> Result<(), Error> {
        self.on(id, false).await?.install(&id.device, path).await
    }

    /// [`DeviceHost::launch`].
    pub async fn launch(&self, id: &DeviceId, app: &str) -> Result<(), Error> {
        self.on(id, false).await?.launch(&id.device, app).await
    }

    /// Made-up devices ([`DeviceHost::fake`]), here and on every machine that is added: see
    /// [`crate::fake`] for the names that behave in a way of their own.
    #[must_use]
    pub fn fake(log: Option<PathBuf>) -> Self {
        let link = crate::fake::link(log.clone());
        Self::new(DeviceHost::fake(log), link)
    }

    /// The same with no Android SDK on this machine.
    #[must_use]
    pub fn fake_without_android(log: Option<PathBuf>) -> Self {
        let link = crate::fake::link(log.clone());
        Self::new(DeviceHost::fake_without_android(log), link)
    }
}

/// A device of the machine `id` names.
fn placed(device: HostDevice, id: &DeviceId) -> HostDevice {
    HostDevice {
        machine: id.machine.clone(),
        ..device
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_otd_keeps_its_name_and_another_has_its_own() {
        let one = tempfile::tempdir().expect("a folder");
        let other = tempfile::tempdir().expect("a folder");
        let name = owner(one.path());
        assert_eq!(owner(one.path()), name);
        assert_ne!(owner(other.path()), name);
        std::fs::write(one.path().join(OWNER), "$(reboot)").expect("is written");
        assert!(owner(one.path()).chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
