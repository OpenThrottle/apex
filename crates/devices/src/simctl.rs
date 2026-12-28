//! `xcrun simctl`: reading its device list.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::device::{DeviceKind, DeviceState, HostDevice, HostDeviceId};
use crate::run::Invocation;

/// The simulators that fold. `simctl` does not say; the device type's two built-in screens do.
const FOLDABLES: [&str; 1] = ["com.apple.CoreSimulator.SimDeviceType.iPhone-Duo"];

/// `xcrun simctl <args>` with the Xcode at `developer_dir`, even when `xcode-select` names another.
pub(crate) fn invocation(developer_dir: &Path, args: &[&str]) -> Invocation {
    let mut invocation = Invocation::new(Path::new("/usr/bin/xcrun"), &["simctl"]);
    invocation
        .args
        .extend(args.iter().map(|&arg| arg.to_owned()));
    invocation.env.push((
        "DEVELOPER_DIR".to_owned(),
        developer_dir.display().to_string(),
    ));
    invocation
}

/// Starts the simulator helper ([`crate::simulator_helper`]) in `program` for one simulator.
pub(crate) fn helper(program: &Path, developer_dir: &Path, udid: &str) -> Invocation {
    let mut invocation = Invocation::new(program, &[crate::SIMULATOR_HELPER_ARG, udid]);
    invocation.env.push((
        "DEVELOPER_DIR".to_owned(),
        developer_dir.display().to_string(),
    ));
    invocation
}

/// Saves a simulator's screen as a PNG in `file`.
pub(crate) fn screenshot(developer_dir: &Path, udid: &str, file: &str) -> Invocation {
    invocation(
        developer_dir,
        &["io", udid, "screenshot", "--type=png", file],
    )
}

#[derive(Deserialize)]
struct List {
    /// By runtime identifier.
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Simulator {
    udid: String,
    name: String,
    state: String,
    #[serde(default)]
    is_available: bool,
    device_type_identifier: Option<String>,
}

/// The iOS Simulators in what `simctl list -j devices` printed, newest iOS first. Leaves out those whose
/// iOS version is not installed any more, and Apple's other platforms.
pub(crate) fn parse_list(json: &str) -> Result<Vec<HostDevice>, serde_json::Error> {
    let list: List = serde_json::from_str(json)?;
    let mut found: Vec<(Vec<u32>, HostDevice)> = Vec::new();
    for (runtime, simulators) in list.devices {
        let Some(version) = ios_version(&runtime) else {
            continue;
        };
        for simulator in simulators.into_iter().filter(|sim| sim.is_available) {
            let folds = simulator
                .device_type_identifier
                .is_some_and(|kind| FOLDABLES.contains(&kind.as_str()));
            found.push((
                version.clone(),
                HostDevice {
                    id: HostDeviceId::Simulator(simulator.udid),
                    machine: None,
                    offline: false,
                    name: simulator.name,
                    kind: DeviceKind::IosSimulator,
                    os_version: Some(
                        version
                            .iter()
                            .map(u32::to_string)
                            .collect::<Vec<_>>()
                            .join("."),
                    ),
                    state: match simulator.state.as_str() {
                        "Booted" => DeviceState::Booted,
                        "Booting" => DeviceState::Booting,
                        // Also "Creating" and "Shutting Down".
                        _ => DeviceState::Shutdown,
                    },
                    foldable: folds.then_some(true),
                    serial: None,
                    problem: None,
                },
            ));
        }
    }
    // Stable, so simulators of one version keep simctl's order.
    found.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(found.into_iter().map(|(_, device)| device).collect())
}

/// The version in a runtime identifier such as `com.apple.CoreSimulator.SimRuntime.iOS-27-2`. A runtime for
/// one model has it after the version (`iOS-27-2-iPhone19-4`).
fn ios_version(runtime: &str) -> Option<Vec<u32>> {
    let version: Vec<u32> = runtime
        .rsplit('.')
        .next()?
        .strip_prefix("iOS-")?
        .split('-')
        .map_while(|part| part.parse().ok())
        .collect();
    (!version.is_empty()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorded_list_becomes_devices() {
        let devices = parse_list(include_str!("fixtures/simctl_devices.json")).expect("parses");
        let seen: Vec<_> = devices
            .iter()
            .map(|d| {
                (
                    d.name.as_str(),
                    d.os_version.as_deref().unwrap_or_default(),
                    d.state,
                    d.foldable,
                )
            })
            .collect();
        // The watch and the iOS 18.6 simulator, whose runtime is gone, are left out.
        assert_eq!(
            seen,
            [
                ("iPhone 18 Pro", "27.3", DeviceState::Shutdown, None),
                ("iPhone Duo", "27.3", DeviceState::Shutdown, Some(true)),
                ("iPhone 17", "27.3", DeviceState::Booted, None),
                ("iPhone Duo", "27.2", DeviceState::Shutdown, Some(true)),
                ("iPhone 16 Pro", "18.1", DeviceState::Shutdown, None),
            ]
        );
        assert_eq!(
            devices[2].id,
            HostDeviceId::Simulator("CA9E02AB-8C52-4463-8481-9D644EE59071".to_owned())
        );
        assert!(devices.iter().all(|d| d.kind == DeviceKind::IosSimulator));
    }

    #[test]
    fn a_runtime_that_is_not_ios_has_no_version() {
        assert_eq!(
            ios_version("com.apple.CoreSimulator.SimRuntime.tvOS-15-4"),
            None
        );
        assert_eq!(ios_version("com.apple.CoreSimulator.SimRuntime.iOS-"), None);
    }
}
