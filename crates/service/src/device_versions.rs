//! `devices.versions.*` (plan 01a2a1bd): the versions of the platform tools and of otd's own helpers on
//! this machine and on those added over SSH. A helper is updated before it is used anyway
//! (`ot_devices`' `helpers.rs`); a local client may ask for it sooner. Agents may call nothing here.

use std::time::Duration;

use ot_api::{
    ApiError, HostDeviceHelper, HostDeviceHelperState, HostDeviceHelperStatus,
    HostDeviceToolVersion, HostDeviceVersions, RpcResult,
};
use ot_devices::{DeviceId, Helper, HelperState, HelperStatus, MachineVersions, ToolVersion};

use crate::Service;
use crate::devices::{device_error, device_id};

/// How long an update is waited for: a client gives up on an answer after 60 s.
const UPDATE_WAIT: Duration = Duration::from_secs(45);

fn wire_helper(machine: Option<&String>, status: HelperStatus) -> HostDeviceHelperStatus {
    let (state, detail) = match status.state {
        HelperState::Current => (HostDeviceHelperState::Current, None),
        HelperState::Stale => (HostDeviceHelperState::Stale, None),
        HelperState::Missing => (HostDeviceHelperState::Missing, None),
        HelperState::Updating(step) => (HostDeviceHelperState::Updating, Some(step)),
        HelperState::Failed(why) => (HostDeviceHelperState::Failed, Some(why)),
    };
    let (device_id, device_name) = status.device.unzip();
    let full_id = |device| DeviceId {
        machine: machine.cloned(),
        device,
    };
    HostDeviceHelperStatus {
        helper: match status.helper {
            Helper::Simulator => HostDeviceHelper::Simulator,
            Helper::AndroidServer => HostDeviceHelper::AndroidServer,
        },
        device_id: device_id.map(|device| full_id(device).to_string()),
        device_name,
        installed: status.installed,
        wanted: status.wanted,
        state,
        detail,
    }
}

fn wire_versions(versions: MachineVersions) -> HostDeviceVersions {
    let tool = |tool: ToolVersion| HostDeviceToolVersion {
        name: tool.name.to_owned(),
        version: tool.version,
        problem: tool.problem,
    };
    let helpers = versions.helpers.into_iter();
    let helpers = helpers.map(|status| wire_helper(versions.machine.as_ref(), status));
    HostDeviceVersions {
        helpers: helpers.collect(),
        tools: versions.tools.into_iter().map(tool).collect(),
        problem: versions.problem,
        host: versions.machine,
    }
}

impl Service {
    pub(crate) async fn device_versions_now(&self) -> Vec<HostDeviceVersions> {
        let versions = self.config.devices.versions().await;
        versions.into_iter().map(wire_versions).collect()
    }

    pub(crate) async fn device_helper_update_now(
        &self,
        host: Option<String>,
        helper: HostDeviceHelper,
        device: Option<String>,
    ) -> RpcResult<bool> {
        self.local_only("update a device helper")?;
        let device = device.map(|id| device_id(&id)).transpose()?;
        if device.as_ref().is_some_and(|id| id.machine != host) {
            let said = "the device is not on that machine".to_owned();
            return Err(ApiError::Invalid(said).into());
        }
        let helper = match helper {
            HostDeviceHelper::Simulator => Helper::Simulator,
            HostDeviceHelper::AndroidServer => Helper::AndroidServer,
        };
        let devices = self.config.devices.clone();
        // Goes on when nobody waits any more: a copy to another machine may take minutes.
        let update = tokio::spawn(async move {
            let device = device.map(|id| id.device);
            let updated = devices.update_helper(host.as_deref(), helper, device.as_ref());
            updated.await
        });
        match tokio::time::timeout(UPDATE_WAIT, update).await {
            Err(_) => Ok(false),
            Ok(Ok(updated)) => updated.map(|()| true).map_err(device_error),
            Ok(Err(err)) => Err(ApiError::Internal(err.to_string()).into()),
        }
    }
}
