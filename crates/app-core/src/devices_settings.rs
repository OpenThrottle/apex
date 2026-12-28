//! Settings › Devices (plan 01a2a1bd): whether iOS Simulators, Android emulators and Android devices
//! can be used on `otd`'s machine, what to install when they cannot, how to connect a physical one,
//! and the switch that lets agents use them (`devices.agentsAllowed`, global, off by default). Not
//! the phones paired with `otd`: those are Settings › Paired devices.
//!
//! A Devices pane uses the same model for its first-time setup: it sends
//! [`DevicesSettingsInput::PaneShown`], which runs the check when none has run, and draws
//! [`DevicesSettingsView::setup`], the question whether agents may use devices. Either answer writes
//! the setting, and a setting that was ever written is not asked about again, on any client.
//!
//! The machines whose devices are used over SSH are [`sources`], the versions of the tools and helpers on
//! all of them [`versions`], and the Simlock pools whose devices are leased [`pools`].

pub(crate) mod pools;
mod sources;
mod versions;

use ot_client::domain::SettingKey;
use ot_client::{
    HostDeviceKind, HostDeviceKindStatus, HostDeviceToolState, HostDevicesStatus, SettingEntry,
};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

use pools::DevicePools;
pub use pools::{
    DevicePoolRowView, DevicePoolToken, DevicePoolsEvent, DevicePoolsInput, DevicePoolsView,
};
use sources::DeviceSources;
pub use sources::{
    DeviceSourceCheckView, DeviceSourceRowView, DeviceSourceTestView, DeviceSourcesEvent,
    DeviceSourcesInput, DeviceSourcesView,
};
use versions::DeviceVersions;
pub use versions::{
    DeviceHelperPlace, DeviceHelperVersionView, DeviceMachineVersionsView, DeviceToolVersionView,
    DeviceVersionsEvent, DeviceVersionsInput, DeviceVersionsView,
};

/// The key behind "Agents can use devices".
pub(crate) const KEY: SettingKey = SettingKey::DevicesAgentsAllowed;
const READ_ONLY_REASON: &str = "This can only be changed on the computer the devices are on";

/// The kinds, in the order they are listed.
const KINDS: [HostDeviceKind; 3] = [
    HostDeviceKind::IosSimulator,
    HostDeviceKind::AndroidEmulator,
    HostDeviceKind::AndroidPhysical,
];

/// What the user can do on the page, or by opening a Devices pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevicesSettingsInput {
    /// The page was shown: check the tools and read the setting.
    Open,
    /// "Check again".
    CheckAgain,
    /// A Devices pane was shown: the same as `Open`, if nothing has been checked yet, and the
    /// setup question may be asked.
    PaneShown,
    /// The "Agents can use devices" switch, or an answer to the setup question.
    AgentsAllowedChanged { on: bool },
    /// Something done about the machines used over SSH.
    Sources { input: DeviceSourcesInput },
    /// Something done about the versions.
    Versions { input: DeviceVersionsInput },
    /// Something done about the Simlock pools.
    Pools { input: DevicePoolsInput },
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(DevicesSettingsInput),
    StatusLoaded(HostDevicesStatus),
    StatusFailed(ClientFailure),
    /// The setting was read, or written and read back.
    AllowedLoaded(SettingEntry),
    AllowedLoadFailed(ClientFailure),
    AllowedWriteFailed(ClientFailure),
    Sources(DeviceSourcesEvent),
    Versions(DeviceVersionsEvent),
    Pools(DevicePoolsEvent),
}

/// A kind of device and whether it can be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceKindRowView {
    pub id: String,
    /// "iOS Simulators".
    pub label: String,
    /// What to do about what is missing, or what was found.
    pub description: String,
    /// "Ready", "Not set up", "Not working", "Not available", "Checking…", "Unknown".
    pub status_label: String,
    pub status_tone: Tone,
}

/// The question a Devices pane asks once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicesSetupView {
    pub heading: String,
    pub message: String,
    /// Sends `AgentsAllowedChanged { on: true }`.
    pub allow_label: String,
    /// Sends `AgentsAllowedChanged { on: false }`.
    pub deny_label: String,
}

/// The page, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicesSettingsView {
    pub tools_heading: String,
    pub kinds: Vec<DeviceKindRowView>,
    /// "Check again", or "Checking…".
    pub check_label: String,
    pub can_check: bool,
    pub agents_heading: String,
    pub agents_label: String,
    pub agents_description: String,
    pub agents_allowed: bool,
    /// The switch can be used: online, read, not a paired device and no write in flight.
    pub agents_enabled: bool,
    pub disabled_reason: Option<String>,
    pub connect_heading: String,
    pub usb_label: String,
    pub usb_description: String,
    pub wireless_label: String,
    pub wireless_description: String,
    pub sources: DeviceSourcesView,
    pub versions: DeviceVersionsView,
    pub pools: DevicePoolsView,
    /// What a Devices pane asks, until it is answered once.
    pub setup: Option<DevicesSetupView>,
    pub error: Option<String>,
}

/// The page's model.
#[derive(Debug, Default)]
pub struct DevicesSettings {
    online: bool,
    read_only: bool,
    /// The last check's answer.
    status: Option<HostDevicesStatus>,
    checking: bool,
    /// The setting as last read.
    allowed: Option<SettingEntry>,
    /// The value being written, shown at once.
    writing: Option<bool>,
    pane_shown: bool,
    sources: DeviceSources,
    versions: DeviceVersions,
    pools: DevicePools,
    status_error: Option<String>,
    setting_error: Option<String>,
}

impl DevicesSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.checking = false;
            self.writing = None;
            self.sources.disconnected();
            self.versions.disconnected();
            self.pools.disconnected();
        }
    }

    pub(crate) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    fn check(&mut self) -> Vec<Effect> {
        if !self.online || self.checking {
            return Vec::new();
        }
        self.checking = true;
        vec![Effect::LoadDevicesStatus]
    }

    fn open(&mut self) -> Vec<Effect> {
        let mut effects = self.check();
        if self.online && self.writing.is_none() {
            effects.push(Effect::LoadAgentsUseDevices);
        }
        effects
    }

    fn can_write(&self) -> bool {
        self.online && !self.read_only && self.allowed.is_some() && self.writing.is_none()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Input(DevicesSettingsInput::Open) => {
                let mut effects = self.open();
                if self.online {
                    effects.extend(self.sources.load());
                    effects.extend(self.pools.load());
                    // To pick from when adding a machine, which only this machine's client does.
                    if !self.read_only {
                        effects.push(Effect::LoadSshAliases);
                    }
                }
                effects
            }
            Event::Input(DevicesSettingsInput::CheckAgain) => {
                let mut effects = self.check();
                if self.online {
                    effects.extend(self.sources.load());
                    effects.extend(self.pools.load());
                }
                effects
            }
            Event::Input(DevicesSettingsInput::Sources { input }) => {
                self.sources.input(input, self.online && !self.read_only)
            }
            Event::Sources(event) => self.sources.update(event),
            Event::Input(DevicesSettingsInput::Versions { input }) => {
                self.versions.input(input, self.online, self.read_only)
            }
            Event::Versions(event) => self.versions.update(event),
            Event::Input(DevicesSettingsInput::Pools { input }) => {
                self.pools.input(input, self.online && !self.read_only)
            }
            Event::Pools(event) => self.pools.update(event),
            Event::Input(DevicesSettingsInput::PaneShown) => {
                self.pane_shown = true;
                if self.status.is_none() || self.allowed.is_none() {
                    self.open()
                } else {
                    Vec::new()
                }
            }
            Event::Input(DevicesSettingsInput::AgentsAllowedChanged { on }) => {
                // "No" to the setup question is written too, though off is the default.
                let same = self
                    .allowed
                    .as_ref()
                    .is_some_and(|entry| entry.is_set && entry.value == on);
                if same || !self.can_write() {
                    return Vec::new();
                }
                self.writing = Some(on);
                self.setting_error = None;
                vec![Effect::WriteAgentsUseDevices { on }]
            }
            Event::StatusLoaded(status) => {
                self.checking = false;
                self.status_error = None;
                self.status = Some(status);
                Vec::new()
            }
            Event::StatusFailed(failure) => {
                self.checking = false;
                self.status_error = failure.display();
                Vec::new()
            }
            Event::AllowedLoaded(entry) => {
                self.writing = None;
                self.setting_error = None;
                self.allowed = Some(entry);
                Vec::new()
            }
            Event::AllowedLoadFailed(failure) => {
                self.setting_error = failure.display();
                Vec::new()
            }
            Event::AllowedWriteFailed(failure) => {
                self.writing = None;
                self.setting_error = failure.display();
                Vec::new()
            }
        }
    }

    fn kind_row(&self, kind: HostDeviceKind) -> DeviceKindRowView {
        let status = self
            .status
            .as_ref()
            .and_then(|status| status.kinds.iter().find(|status| status.kind == kind));
        let (status_label, status_tone, description) = match status {
            Some(status) => standing(status),
            None if self.checking => ("Checking…", Tone::Neutral, String::new()),
            None => ("Unknown", Tone::Neutral, String::new()),
        };
        let (id, label) = match kind {
            HostDeviceKind::IosSimulator => ("devices-ios-simulators", "iOS Simulators"),
            HostDeviceKind::AndroidEmulator => ("devices-android-emulators", "Android emulators"),
            HostDeviceKind::AndroidPhysical => ("devices-android-devices", "Android devices"),
        };
        DeviceKindRowView {
            id: id.to_owned(),
            label: label.to_owned(),
            description,
            status_label: status_label.to_owned(),
            status_tone,
        }
    }

    /// Only a client on `otd`'s machine may start devices or change the setting.
    pub(crate) const fn read_only(&self) -> bool {
        self.read_only
    }

    /// Whether agents may use devices; `None` until the setting was read.
    pub(crate) fn agents_allowed(&self) -> Option<bool> {
        self.writing.or_else(|| {
            let entry = self.allowed.as_ref()?;
            Some(entry.value.as_bool().unwrap_or(false))
        })
    }

    /// The kinds that cannot be used, with what to do about it, for a Devices pane. One this
    /// machine can never have is left out: there is nothing to do.
    pub(crate) fn to_fix(&self) -> Vec<DeviceKindRowView> {
        let kinds = self.status.iter().flat_map(|status| &status.kinds);
        let unsupported =
            |tool: &ot_client::HostDeviceTool| tool.state == HostDeviceToolState::Unsupported;
        let fixable = kinds.filter(|kind| !kind.ready && !kind.tools.iter().any(unsupported));
        fixable.map(|kind| self.kind_row(kind.kind)).collect()
    }

    #[must_use]
    pub fn view(&self) -> DevicesSettingsView {
        let disabled_reason = if self.read_only {
            Some(READ_ONLY_REASON.to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            None
        };
        let unanswered = self.allowed.as_ref().is_some_and(|entry| !entry.is_set);
        DevicesSettingsView {
            tools_heading: "Device tools".to_owned(),
            kinds: KINDS.into_iter().map(|kind| self.kind_row(kind)).collect(),
            check_label: if self.checking {
                "Checking…"
            } else {
                "Check again"
            }
            .to_owned(),
            can_check: self.online && !self.checking,
            agents_heading: "Agents".to_owned(),
            agents_label: "Agents can use devices".to_owned(),
            agents_description: "Let agents see and control the simulators, emulators and phones \
                on this page. Running agent sessions pick this up on their next turn."
                .to_owned(),
            agents_allowed: self.agents_allowed().unwrap_or(false),
            agents_enabled: self.can_write(),
            disabled_reason,
            connect_heading: "Connect an Android device".to_owned(),
            usb_label: "Over USB".to_owned(),
            usb_description:
                "On the device, open Settings › About phone and tap Build number seven \
                times. In Developer options, turn on USB debugging. Plug the device in and accept \
                the prompt it shows."
                    .to_owned(),
            wireless_label: "Over Wi-Fi".to_owned(),
            wireless_description: "Needs Android 11 or later on the same network. In Developer \
                options, turn on Wireless debugging and tap Pair device with pairing code. Run \
                `adb pair <address>:<port>` with the address shown there, enter the code, then run \
                `adb connect <address>:<port>` with the address on the Wireless debugging screen."
                .to_owned(),
            sources: self.sources.view(self.online, self.read_only),
            versions: self.versions.view(self.online, self.read_only),
            pools: self.pools.view(self.online, self.read_only),
            setup: (self.pane_shown && unanswered && self.can_write()).then(|| DevicesSetupView {
                heading: "Let agents use devices?".to_owned(),
                message:
                    "Agents could see and control the simulators, emulators and phones on this \
                    computer. You can change this in Settings › Devices."
                        .to_owned(),
                allow_label: "Allow".to_owned(),
                deny_label: "Not now".to_owned(),
            }),
            error: self
                .status_error
                .clone()
                .or_else(|| self.setting_error.clone()),
        }
    }
}

/// How a checked kind stands: its pill, and what was found or what to do.
fn standing(status: &HostDeviceKindStatus) -> (&'static str, Tone, String) {
    if status.ready {
        let found = match status.kind {
            HostDeviceKind::IosSimulator => "Xcode and a simulator are installed.",
            HostDeviceKind::AndroidEmulator => {
                "The Android SDK, the emulator and a virtual device are installed."
            }
            HostDeviceKind::AndroidPhysical => "adb is installed. Connect a device as shown below.",
        };
        return ("Ready", Tone::Success, found.to_owned());
    }
    let has = |state| status.tools.iter().any(|tool| tool.state == state);
    let (label, tone) = if has(HostDeviceToolState::Unsupported) {
        ("Not available", Tone::Neutral)
    } else if has(HostDeviceToolState::Failed) {
        ("Not working", Tone::Danger)
    } else {
        ("Not set up", Tone::Warning)
    };
    let mut todo = Vec::new();
    for tool in &status.tools {
        let line = match (&tool.fix, &tool.detail) {
            (Some(fix), Some(detail)) => format!("{fix} ({}).", detail.trim()),
            (Some(fix), None) => format!("{fix}."),
            (None, Some(detail)) => detail.trim().to_owned(),
            (None, None) => continue,
        };
        todo.push(line);
    }
    (label, tone, todo.join(" "))
}

#[cfg(test)]
mod tests {
    use ot_client::domain::SettingsScope;
    use ot_client::{HostDeviceRequirement, HostDeviceTool};
    use serde_json::json;

    use super::*;
    use crate::client::FailureKind;

    fn entry(is_set: bool, on: bool) -> Event {
        Event::AllowedLoaded(SettingEntry {
            scope: SettingsScope::Global,
            key: KEY,
            is_set,
            value: json!(on),
        })
    }

    fn tool(
        requirement: HostDeviceRequirement,
        state: HostDeviceToolState,
        fix: Option<&str>,
        detail: Option<&str>,
    ) -> HostDeviceTool {
        HostDeviceTool {
            requirement,
            state,
            fix: fix.map(str::to_owned),
            detail: detail.map(str::to_owned),
        }
    }

    fn online() -> DevicesSettings {
        let mut page = DevicesSettings::new();
        page.set_online(true);
        page
    }

    fn allow(on: bool) -> Event {
        Event::Input(DevicesSettingsInput::AgentsAllowedChanged { on })
    }

    #[test]
    fn each_kind_says_what_to_do_about_what_is_missing() {
        let mut page = online();
        let effects = page.update(Event::Input(DevicesSettingsInput::Open));
        assert_eq!(
            effects,
            [
                Effect::LoadDevicesStatus,
                Effect::LoadAgentsUseDevices,
                Effect::LoadDeviceSources,
                Effect::LoadDevicePools,
                Effect::LoadSshAliases,
            ]
        );
        page.update(Event::Sources(DeviceSourcesEvent::Loaded(Vec::new())));
        page.update(Event::Pools(DevicePoolsEvent::Loaded {
            on: false,
            pools: Vec::new(),
        }));
        assert!(
            page.view()
                .kinds
                .iter()
                .all(|row| row.status_label == "Checking…")
        );
        assert!(!page.view().can_check);

        page.update(Event::StatusLoaded(HostDevicesStatus {
            kinds: vec![
                HostDeviceKindStatus {
                    kind: HostDeviceKind::IosSimulator,
                    ready: false,
                    tools: vec![tool(
                        HostDeviceRequirement::Xcode,
                        HostDeviceToolState::Failed,
                        Some("Open Xcode once to finish installing it"),
                        Some("no license\n"),
                    )],
                },
                HostDeviceKindStatus {
                    kind: HostDeviceKind::AndroidEmulator,
                    ready: false,
                    tools: vec![
                        tool(
                            HostDeviceRequirement::PlatformTools,
                            HostDeviceToolState::Missing,
                            Some("Install Android SDK Platform-Tools"),
                            None,
                        ),
                        tool(
                            HostDeviceRequirement::Emulator,
                            HostDeviceToolState::Missing,
                            Some("Install the Android Emulator"),
                            None,
                        ),
                    ],
                },
                HostDeviceKindStatus {
                    kind: HostDeviceKind::AndroidPhysical,
                    ready: true,
                    tools: Vec::new(),
                },
            ],
        }));
        let rows = page.view().kinds;
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.status_label.as_str(), row.description.as_str()))
            .collect();
        assert_eq!(
            shown[..2],
            [
                (
                    "Not working",
                    "Open Xcode once to finish installing it (no license)."
                ),
                (
                    "Not set up",
                    "Install Android SDK Platform-Tools. Install the Android Emulator."
                ),
            ]
        );
        assert_eq!(shown[2].0, "Ready");
        assert_eq!(page.to_fix(), rows[..2], "what a Devices pane repeats");
        assert_eq!(
            page.update(Event::Input(DevicesSettingsInput::CheckAgain)),
            [
                Effect::LoadDevicesStatus,
                Effect::LoadDeviceSources,
                Effect::LoadDevicePools
            ]
        );
    }

    #[test]
    fn the_switch_is_off_until_turned_on_and_a_refusal_puts_it_back() {
        let mut page = online();
        assert!(page.update(allow(true)).is_empty(), "not read yet");
        page.update(entry(false, false));
        assert!(page.view().agents_enabled && !page.view().agents_allowed);
        assert_eq!(
            page.update(allow(true)),
            [Effect::WriteAgentsUseDevices { on: true }]
        );
        assert!(page.view().agents_allowed && !page.view().agents_enabled);
        page.update(Event::AllowedWriteFailed(ClientFailure::new(
            FailureKind::Invalid,
            "no",
        )));
        assert!(!page.view().agents_allowed);
        assert_eq!(page.view().error.as_deref(), Some("no"));

        page.set_read_only(true);
        assert!(page.update(allow(true)).is_empty());
        assert!(page.view().disabled_reason.is_some());
    }

    #[test]
    fn a_pane_checks_once_and_asks_until_either_answer() {
        let shown = || Event::Input(DevicesSettingsInput::PaneShown);
        for answer in [true, false] {
            let mut page = online();
            assert_eq!(
                page.update(shown()),
                [Effect::LoadDevicesStatus, Effect::LoadAgentsUseDevices]
            );
            assert_eq!(page.view().setup, None, "nothing is known yet");
            page.update(Event::StatusLoaded(HostDevicesStatus::default()));
            page.update(entry(false, false));
            assert!(page.view().setup.is_some());

            assert_eq!(
                page.update(allow(answer)),
                [Effect::WriteAgentsUseDevices { on: answer }]
            );
            page.update(entry(true, answer));
            assert_eq!(page.view().setup, None);
            assert!(page.update(shown()).is_empty(), "already checked");
        }

        // The settings page alone does not ask.
        let mut page = online();
        page.update(Event::Input(DevicesSettingsInput::Open));
        page.update(entry(false, false));
        assert_eq!(page.view().setup, None);
    }
}
