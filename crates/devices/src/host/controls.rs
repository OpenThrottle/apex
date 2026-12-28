//! The Tools drawer's side of [`DeviceHost`]: reading a device's controls, changing them and inspecting
//! the app in front. What is run and how its answers are read is in [`crate::controls`].

use std::path::PathBuf;

use super::{CHANGE_LIMIT, DeviceHost, Error, READ_LIMIT};
use crate::controls::{Change, Controls, Inspection, android, ios};
use crate::device::{DeviceKind, DeviceState, HostDevice, HostDeviceId};
use crate::discover::Tools;
use crate::run::Invocation;

/// How to talk to a device that runs.
pub(super) enum Reach {
    Simulator { tools: Tools, udid: String },
    Android { adb: PathBuf, serial: String },
}

impl Reach {
    pub(super) fn shell(adb: &std::path::Path, serial: &str, script: &str) -> Invocation {
        Invocation::new(adb, &["-s", serial, "shell", script])
    }
}

impl DeviceHost {
    /// What can be changed about a running device, how it stands, and which app is in front. One it
    /// does not have says why.
    pub async fn controls(&self, id: &HostDeviceId) -> Result<Controls, Error> {
        let (device, reach) = self.reach(id).await?;
        let failed = |why| Error::Controls(device.name.clone(), why);
        match reach {
            Reach::Simulator { tools, udid } => {
                let ask = |option| {
                    let (tools, udid) = (&tools, &udid);
                    async move { self.said(tools, &ios::ask(udid, option)).await }
                };
                let [appearance, size, contrast] = ios::ASKED;
                let processes = ios::processes(&udid);
                let (appearance, size, contrast, processes, pid) = tokio::join!(
                    ask(appearance),
                    ask(size),
                    ask(contrast),
                    self.said(&tools, &processes),
                    self.app_in_front(id),
                );
                let app = processes.as_ref().ok().zip(pid);
                let app = app.and_then(|(processes, pid)| ios::app_of(processes, pid));
                Ok(Controls {
                    controls: ios::controls(
                        [appearance, size, contrast],
                        &processes,
                        app.as_deref(),
                    ),
                    permissions: if app.is_some() {
                        ios::permissions()
                    } else {
                        Vec::new()
                    },
                    app,
                })
            }
            Reach::Android { adb, serial } => {
                let read = Reach::shell(&adb, &serial, android::READ);
                let text = self.checked(&read, READ_LIMIT).await.map_err(failed)?;
                let state = android::State::parse(&text);
                let permissions = match &state.app {
                    Some(app) => {
                        let describe = Reach::shell(&adb, &serial, &android::describe(app));
                        let dump = self.checked(&describe, READ_LIMIT).await;
                        dump.map(|dump| android::permissions(&dump))
                            .unwrap_or_default()
                    }
                    None => Vec::new(),
                };
                // `adb connect`, or a phone found over Wi-Fi.
                let wireless = serial.contains(':') || serial.contains("._adb-tls");
                Ok(Controls {
                    controls: state.controls(device.kind, wireless),
                    permissions,
                    app: state.app,
                })
            }
        }
    }

    /// Change a running device. One of what [`Self::controls`] says it cannot do is
    /// [`Error::Refused`] or [`Error::Change`].
    pub async fn change(&self, id: &HostDeviceId, change: &Change) -> Result<(), Error> {
        let (device, reach) = self.reach(id).await?;
        let failed = |why| Error::Change(device.name.clone(), why);
        match reach {
            Reach::Simulator { tools, udid } => {
                // `simctl` reads a push from a file.
                let payload = match change {
                    Change::Push { payload, .. } => {
                        let file = self.runner.file("push.apns", payload.as_bytes()).await;
                        Some(file.map_err(|err| failed(err.to_string()))?)
                    }
                    _ => None,
                };
                let path = payload.as_ref().map(|file| file.path.clone());
                let commands = ios::change(&udid, change, &path.unwrap_or_default())?;
                for args in commands {
                    let args: Vec<&str> = args.iter().map(String::as_str).collect();
                    let done = self.simctl(&tools, &args, CHANGE_LIMIT).await?;
                    done.map_err(|said| failed(ios::complaint(said)))?;
                }
                Ok(())
            }
            Reach::Android { adb, serial } => {
                let args = android::change(device.kind, change)?;
                let mut run = Invocation::new(&adb, &["-s", &serial]);
                run.args.extend(args);
                let emulator = run.args.get(2).is_some_and(|arg| arg == "emu");
                let output = self
                    .runner
                    .run(&run, READ_LIMIT)
                    .await
                    .map_err(|err| failed(err.to_string()))?;
                if !output.success {
                    let said = android::complaint(&output.stderr)
                        .or_else(|| android::complaint(&output.stdout));
                    return Err(failed(said.unwrap_or_else(|| super::complaint(&output))));
                }
                if emulator {
                    crate::android::console_answer(&output.stdout).map_err(failed)?;
                }
                Ok(())
            }
        }
    }

    /// The app in front and its accessibility tree. It takes up to a few seconds.
    pub async fn inspect(&self, id: &HostDeviceId) -> Result<Inspection, Error> {
        let (device, reach) = self.reach(id).await?;
        let failed = |why| Error::Inspect(device.name.clone(), why);
        match reach {
            Reach::Simulator { tools, udid } => {
                let screen = self.open(id).await?;
                let tree = screen.ask("tree").await?;
                let processes = self.said(&tools, &ios::processes(&udid)).await;
                ios::inspection(&tree, &processes.unwrap_or_default()).map_err(failed)
            }
            Reach::Android { adb, serial } => {
                let inspect = Reach::shell(&adb, &serial, android::INSPECT);
                let text = self.checked(&inspect, READ_LIMIT).await.map_err(failed)?;
                android::inspection(&text).map_err(failed)
            }
        }
    }

    /// The process of the simulator's app in front; none when its helper cannot tell.
    async fn app_in_front(&self, id: &HostDeviceId) -> Option<i32> {
        let screen = self.open(id).await.ok()?;
        screen.ask("app").await.ok()?.parse().ok()
    }

    /// What a `simctl` command that only reads printed, or why it failed.
    async fn said(&self, tools: &Tools, args: &[&str]) -> Result<String, String> {
        let xcode = tools.xcode.as_ref().ok_or("Install Xcode")?;
        let read = crate::simctl::invocation(xcode, args);
        self.checked(&read, READ_LIMIT).await
    }

    pub(super) async fn reach(&self, id: &HostDeviceId) -> Result<(HostDevice, Reach), Error> {
        let device = self.running(id).await?;
        if device.state == DeviceState::Booting {
            return Err(Error::Starting(device.name));
        }
        let tools = self.finder.tools();
        let reach = match (id, &device.serial, &tools.adb) {
            (HostDeviceId::Simulator(udid), ..) => Reach::Simulator {
                udid: udid.clone(),
                tools,
            },
            (_, Some(serial), Some(adb)) => Reach::Android {
                adb: adb.clone(),
                serial: serial.clone(),
            },
            _ => return Err(Error::NotRunning(device.name)),
        };
        debug_assert_eq!(
            matches!(reach, Reach::Simulator { .. }),
            device.kind == DeviceKind::IosSimulator
        );
        Ok((device, reach))
    }
}

#[cfg(test)]
mod tests;
