//! The versions of a machine's tools, and the server on its Android devices ([`crate::helpers`]).

use std::path::Path;
use std::sync::Arc;

use futures_util::future::join_all;

use super::{CHANGE_LIMIT, DEVICE_LIMIT, DeviceHost, Error, READ_LIMIT, lock};
use crate::device::{DeviceState, HostDevice, HostDeviceId};
use crate::discover::Os;
use crate::helpers::{Helper, HelperState, HelperStatus, Place, ToolVersion, standing};
use crate::run::Invocation;
use crate::{server, simctl};

/// What a step calls the server.
const SERVER: &str = "the helper on the device";

/// An Android device's folder for the server.
struct OnDevice<'a> {
    host: &'a DeviceHost,
    adb: &'a Path,
    serial: &'a str,
    /// The server's file on the machine `adb` runs on, when that is another one.
    there: Option<&'a Path>,
}

impl Place for OnDevice<'_> {
    async fn installed(&self) -> Result<Vec<String>, String> {
        let list = server::list(self.adb, self.serial);
        // It fails when there is none, so the exit code says nothing.
        let output = self.host.runner.run(&list, READ_LIMIT).await;
        let output = output.map_err(|err| err.to_string())?;
        Ok(server::parse_list(&output.stdout))
    }

    async fn install(&self) -> Result<(), String> {
        let made;
        let file = match self.there {
            Some(file) => file.display().to_string(),
            None => {
                let runner = &self.host.runner;
                made = runner.file(server::file_name(), server::SERVER).await;
                made.as_ref().map_err(ToString::to_string)?.path.clone()
            }
        };
        let push = server::push(self.adb, self.serial, &file);
        self.host.checked(&push, CHANGE_LIMIT).await?;
        let install = server::install(self.adb, self.serial);
        self.host.checked(&install, READ_LIMIT).await?;
        Ok(())
    }

    async fn remove_others(&self) -> Result<(), String> {
        let remove = server::remove_others(self.adb, self.serial);
        self.host.checked(&remove, READ_LIMIT).await.map(|_| ())
    }
}

impl DeviceHost {
    /// Have this version of the server on the device. `there` is its file on the machine `adb` runs
    /// on, when that is another one.
    pub(super) async fn push_server(
        &self,
        adb: &Path,
        serial: &str,
        there: Option<&Path>,
    ) -> Result<(), String> {
        let slot = {
            let mut pushing = lock(&self.pushing);
            pushing.retain(|_, slot| Arc::strong_count(slot) > 1);
            Arc::clone(pushing.entry(serial.to_owned()).or_default())
        };
        let _one = slot.lock().await;
        let place = OnDevice {
            host: self,
            adb,
            serial,
            there,
        };
        let pin = server::pin();
        self.servers
            .keep_current(serial.to_owned(), SERVER, &place, pin)
            .await
    }

    /// What is being put on a device now.
    pub(crate) fn preparing(&self) -> Option<String> {
        self.servers.running()
    }

    /// Update the server on a running Android device.
    pub(crate) async fn update_server(&self, id: &HostDeviceId) -> Result<(), Error> {
        let tools = self.finder.tools();
        let device = self.running(id).await?;
        let (Some(adb), Some(serial), DeviceState::Booted) =
            (&tools.adb, &device.serial, device.state)
        else {
            return Err(Error::Starting(device.name));
        };
        let there = tools.helpers.as_ref().map(|there| there.server.as_path());
        let pushed = self.push_server(adb, serial, there).await;
        pushed.map_err(|why| Error::Helper(device.name, why))
    }

    /// The server on each Android device that runs.
    pub(crate) async fn device_helpers(&self) -> Vec<HelperStatus> {
        let tools = self.finder.tools();
        let Some(adb) = &tools.adb else {
            return Vec::new();
        };
        let (devices, _) = self.connected(&tools).await;
        let ready =
            |device: &HostDevice| device.state == DeviceState::Booted && device.problem.is_none();
        let status = async |device: HostDevice| {
            let serial = device.serial?;
            let list = server::list(adb, &serial);
            let (installed, state) = match self.runner.run(&list, DEVICE_LIMIT).await {
                Ok(output) => {
                    let installed = server::parse_list(&output.stdout);
                    standing(&installed, server::pin(), self.servers.of(&serial))
                }
                Err(err) => (None, HelperState::Failed(err.to_string())),
            };
            Some(HelperStatus {
                helper: Helper::AndroidServer,
                device: Some((device.id, device.name)),
                installed: installed.map(|version| server::short(&version).to_owned()),
                wanted: server::short(server::pin()).to_owned(),
                state,
            })
        };
        let devices = devices.into_iter().filter(ready).map(status);
        join_all(devices).await.into_iter().flatten().collect()
    }

    /// The platform tools: those this machine can have, installed or not.
    pub(crate) async fn tool_versions(&self) -> Vec<ToolVersion> {
        let tools = self.finder.tools();
        let xcode = tools.xcode.as_deref();
        let xcodebuild = xcode.map(|dir| {
            let mut ask = Invocation::new(&dir.join("usr/bin/xcodebuild"), &["-version"]);
            let dir = dir.display().to_string();
            ask.env.push(("DEVELOPER_DIR".to_owned(), dir));
            ask
        });
        let ask = |tool: &Option<std::path::PathBuf>, arg| {
            tool.as_ref().map(|tool| Invocation::new(tool, &[arg]))
        };
        type Parse = fn(&str) -> Option<String>;
        let apple: [(_, _, Parse); 2] = [
            ("Xcode", xcodebuild, xcode_version),
            (
                "simctl",
                xcode.map(|dir| simctl::invocation(dir, &["--version"])),
                |said| Some(said.split_once("CoreSimulator-")?.1.trim().to_owned()),
            ),
        ];
        let android: [(_, _, Parse); 2] = [
            (
                "Android platform-tools",
                ask(&tools.adb, "version"),
                |said| {
                    let version = said.lines().find_map(|line| line.strip_prefix("Version "));
                    Some(version?.trim().to_owned())
                },
            ),
            (
                "Android Emulator",
                ask(&tools.emulator, "-version"),
                |said| {
                    let (_, version) = said.split_once("emulator version ")?;
                    version.split_whitespace().next().map(str::to_owned)
                },
            ),
        ];
        let apple = apple.into_iter().filter(|_| tools.os == Os::MacOs);
        let version = async |(name, ask, parse): (&'static str, Option<Invocation>, Parse)| {
            let said = match &ask {
                Some(ask) => self.checked(ask, READ_LIMIT).await.map(Some),
                None => Ok(None),
            };
            let (version, problem) = match said {
                Ok(None) => (None, None),
                Ok(Some(said)) => match parse(&said) {
                    Some(version) => (Some(version), None),
                    None => (None, Some("It did not say its version".to_owned())),
                },
                Err(why) => (None, Some(why)),
            };
            ToolVersion {
                name,
                version,
                problem,
            }
        };
        join_all(apple.chain(android).map(version)).await
    }
}

/// `Xcode 27.3` and `Build version 27C47`.
fn xcode_version(said: &str) -> Option<String> {
    let mut lines = said.lines();
    let version = lines.next()?.strip_prefix("Xcode ")?.trim();
    let build = lines
        .next()
        .and_then(|line| line.strip_prefix("Build version "));
    Some(build.map_or_else(
        || version.to_owned(),
        |build| format!("{version} ({})", build.trim()),
    ))
}
