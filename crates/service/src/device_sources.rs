//! `devices.sources.*` (plan 01a2a1bd): the machines whose devices are used over SSH. They are kept in
//! `device_sources` with the devices each had last, so an unreachable one still shows them after a
//! restart. Only a local client may add, remove or test one: it makes this machine open a connection
//! with the user's keys. Agents may call nothing here.

use ot_api::{ApiError, HostDeviceSource, HostDeviceSourceCheck, HostDeviceSourceState, RpcResult};
use ot_devices::{DeviceHosts, Machine, Reached, Target};
use ot_store::{Store, StoreError};

use crate::Service;
use crate::rpc::store_error;

/// Give `devices` the machines that were added before. Nothing is connected to yet.
pub(crate) async fn restore(store: &Store, devices: &DeviceHosts) -> Result<(), StoreError> {
    for row in store.device_sources().await? {
        // Devices another version wrote down differently are only gone until the machine answers.
        let seen = serde_json::from_str(&row.seen).unwrap_or_default();
        let added = match Target::parse(&row.target) {
            Ok(target) => devices.add(&target, seen).map_err(|err| err.to_string()),
            Err(err) => Err(err.to_string()),
        };
        if let Err(error) = added {
            tracing::warn!(target = row.target, error, "a device machine is left out");
        }
    }
    Ok(())
}

fn target(text: &str) -> RpcResult<Target> {
    Target::parse(text).map_err(|err| ApiError::Invalid(err.to_string()).into())
}

fn wire_source(machine: Machine) -> HostDeviceSource {
    let (state, problem) = match machine.reached {
        Reached::Unknown => (HostDeviceSourceState::Connecting, None),
        Reached::Yes => (HostDeviceSourceState::Connected, None),
        Reached::No(why) => (HostDeviceSourceState::Offline, Some(why)),
    };
    HostDeviceSource {
        target: machine.name,
        state,
        problem,
        devices: u32::try_from(machine.seen.len()).unwrap_or(u32::MAX),
        updating: machine.updating,
    }
}

impl Service {
    /// Write down what the machines have now, for the next start of `otd`.
    pub(crate) async fn keep_seen_devices(&self) {
        for machine in self.config.devices.machines() {
            if machine.reached != Reached::Yes {
                continue;
            }
            let kept = match serde_json::to_string(&machine.seen) {
                Ok(seen) => self.store.see_device_source(&machine.name, &seen).await,
                Err(_) => continue,
            };
            if let Err(error) = kept {
                tracing::warn!(%error, "the devices of a machine were not written down");
            }
        }
    }

    pub(crate) async fn device_sources_now(&self) -> Vec<HostDeviceSource> {
        self.config.devices.refresh().await;
        self.keep_seen_devices().await;
        let machines = self.config.devices.machines();
        machines.into_iter().map(wire_source).collect()
    }

    pub(crate) async fn device_source_add_now(&self, text: &str) -> RpcResult<HostDeviceSource> {
        self.local_only("add a machine with devices")?;
        let target = target(text)?;
        let name = target.display();
        let devices = &self.config.devices;
        // First, so that one `ssh` cannot be found for is not kept.
        devices
            .add(&target, Vec::new())
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        if let Err(err) = self.store.add_device_source(&name).await {
            devices.remove(&name);
            return Err(store_error(err));
        }
        let sources = self.device_sources_now().await;
        let added = sources.into_iter().find(|source| source.target == name);
        // Another client may have removed it by now.
        added.ok_or_else(|| ApiError::NotFound(format!("device machine {name}")).into())
    }

    pub(crate) async fn device_source_remove_now(&self, text: &str) -> RpcResult<()> {
        self.local_only("remove a machine with devices")?;
        // One that no longer parses can still be removed.
        let name = Target::parse(text).map_or_else(|_| text.to_owned(), |target| target.display());
        let removed = self.store.remove_device_source(&name).await;
        if !removed.map_err(store_error)? {
            return Err(ApiError::NotFound(format!("device machine {name}")).into());
        }
        self.config.devices.remove(&name);
        Ok(())
    }

    pub(crate) async fn device_source_test_now(
        &self,
        text: &str,
    ) -> RpcResult<Vec<HostDeviceSourceCheck>> {
        self.local_only("test a machine with devices")?;
        let checks = self.config.devices.check(&target(text)?).await;
        let checks = checks.map_err(|err| ApiError::Invalid(err.to_string()))?;
        let wire = |check: ot_devices::Check| HostDeviceSourceCheck {
            label: check.label.to_owned(),
            ok: check.ok,
            detail: check.detail,
            fix: check.fix,
        };
        Ok(checks.into_iter().map(wire).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    /// The devices `otd` wrote down show again after a restart, though their machine does not answer.
    #[tokio::test]
    async fn an_unreachable_machine_keeps_its_devices_over_a_restart() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("otd.db");
        let open = async || {
            let config = Config {
                model_dir: dir.path().join("no-model"),
                devices: DeviceHosts::fake(None),
                ..Config::default()
            };
            Service::open(&path, config).await
        };
        let service = open().await?;
        service.device_source_add_now("studio").await?;
        let kept = service.store.device_sources().await?;
        assert!(kept[0].seen.contains("FAKE-IPHONE-17"), "{}", kept[0].seen);
        // The same devices, of a machine that never answers.
        service.store.add_device_source("nowhere").await?;
        let seen = &kept[0].seen;
        service.store.see_device_source("nowhere", seen).await?;
        drop(service);

        let service = open().await?;
        let devices = service.devices_list_now().await;
        let of = |host: &str| -> Vec<_> {
            let of = |device: &&ot_api::HostDevice| device.host.as_deref() == Some(host);
            devices.iter().filter(of).cloned().collect()
        };
        let (here, away) = (of("studio"), of("nowhere"));
        assert_eq!((here.len(), away.len()), (3, 3));
        assert!(here.iter().all(|device| !device.offline));
        for device in &away {
            assert!(device.offline && device.problem.is_some(), "{device:?}");
        }
        // A list that failed does not forget them.
        let kept = service.store.device_sources().await?;
        assert_eq!(&kept[1].seen, seen);
        Ok(())
    }
}
