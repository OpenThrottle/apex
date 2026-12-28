//! Settings › Devices' versions (plan 01a2a1bd): the platform tools and otd's own helpers on this
//! computer and on each machine used over SSH, read when Check versions is pressed. A helper that is
//! not the version `otd` wants has Update now; without it, it is updated before its next use.

use std::collections::BTreeSet;

use ot_client::{
    HostDeviceHelper, HostDeviceHelperState, HostDeviceHelperStatus, HostDeviceToolVersion,
    HostDeviceVersions,
};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

use super::READ_ONLY_REASON;

/// What the user can do about versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceVersionsInput {
    /// "Check versions".
    Check,
    /// "Update now" on a helper's row.
    Update { id: String },
}

/// Which helper to update, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceHelperPlace {
    pub host: Option<String>,
    pub helper: HostDeviceHelper,
    pub device_id: Option<String>,
}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceVersionsEvent {
    Checked(Result<Vec<HostDeviceVersions>, ClientFailure>),
    /// `false` while it still goes on.
    Updated {
        place: DeviceHelperPlace,
        result: Result<bool, ClientFailure>,
    },
}

/// A platform tool on a machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceToolVersionView {
    pub name: String,
    /// "27.3 (27C47)", "Not installed", or why it is not known.
    pub version: String,
}

/// One of otd's helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceHelperVersionView {
    /// What [`DeviceVersionsInput::Update`] takes.
    pub id: String,
    pub label: String,
    /// The installed and the wanted version, and what went wrong.
    pub description: String,
    /// "Up to date", "Out of date", "Not installed", "Updating…", "Failed".
    pub status_label: String,
    pub status_tone: Tone,
    /// "Update now"; none when there is nothing to update.
    pub update_label: Option<String>,
    pub can_update: bool,
}

/// What a machine has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceMachineVersionsView {
    /// "This computer", or the machine's name.
    pub name: String,
    /// Why it could not be asked.
    pub problem: Option<String>,
    pub tools: Vec<DeviceToolVersionView>,
    pub helpers: Vec<DeviceHelperVersionView>,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceVersionsView {
    pub heading: String,
    pub description: String,
    /// "Check versions", or "Checking…".
    pub check_label: String,
    pub can_check: bool,
    pub machines: Vec<DeviceMachineVersionsView>,
    /// Nothing was checked yet.
    pub empty_label: Option<String>,
    /// Why Update now cannot be used.
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The section's model.
#[derive(Debug, Default)]
pub(super) struct DeviceVersions {
    machines: Option<Vec<HostDeviceVersions>>,
    checking: bool,
    /// The rows whose update is on its way.
    updating: BTreeSet<String>,
    error: Option<String>,
}

fn place(host: Option<&String>, helper: &HostDeviceHelperStatus) -> DeviceHelperPlace {
    DeviceHelperPlace {
        host: host.cloned(),
        helper: helper.helper,
        device_id: helper.device_id.clone(),
    }
}

/// Names a row.
fn row_id(place: &DeviceHelperPlace) -> String {
    let helper = match place.helper {
        HostDeviceHelper::Simulator => "simulator",
        HostDeviceHelper::AndroidServer => "android",
    };
    let at = place.device_id.as_ref().or(place.host.as_ref());
    format!("{helper}@{}", at.map_or("here", String::as_str))
}

impl DeviceVersions {
    /// The connection went, and the answers to what was asked with it.
    pub(super) fn disconnected(&mut self) {
        self.checking = false;
        self.updating.clear();
    }

    fn check(&mut self) -> Vec<Effect> {
        if std::mem::replace(&mut self.checking, true) {
            return Vec::new();
        }
        vec![Effect::CheckDeviceVersions]
    }

    pub(super) fn input(
        &mut self,
        input: DeviceVersionsInput,
        online: bool,
        read_only: bool,
    ) -> Vec<Effect> {
        if !online {
            return Vec::new();
        }
        self.error = None;
        match input {
            DeviceVersionsInput::Check => self.check(),
            DeviceVersionsInput::Update { id } => {
                let machines = self.machines.iter().flatten();
                let mut places = machines.flat_map(|machine| {
                    let helpers = machine.helpers.iter();
                    helpers.map(|helper| place(machine.host.as_ref(), helper))
                });
                let Some(place) = places.find(|place| row_id(place) == id) else {
                    return Vec::new();
                };
                if read_only || !self.updating.insert(id) {
                    return Vec::new();
                }
                vec![Effect::UpdateDeviceHelper { place }]
            }
        }
    }

    pub(super) fn update(&mut self, event: DeviceVersionsEvent) -> Vec<Effect> {
        match event {
            DeviceVersionsEvent::Checked(result) => {
                self.checking = false;
                match result {
                    Ok(machines) => self.machines = Some(machines),
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            // The daemon waited as long as it may; ask it to wait on.
            DeviceVersionsEvent::Updated {
                place,
                result: Ok(false),
            } if self.updating.contains(&row_id(&place)) => {
                vec![Effect::UpdateDeviceHelper { place }]
            }
            DeviceVersionsEvent::Updated { place, result } => {
                self.updating.remove(&row_id(&place));
                if let Err(failure) = result {
                    self.error = failure.display();
                }
                self.check()
            }
        }
    }

    fn helper(
        &self,
        host: Option<&String>,
        helper: &HostDeviceHelperStatus,
        can_manage: bool,
    ) -> DeviceHelperVersionView {
        let id = row_id(&place(host, helper));
        let name = match helper.helper {
            HostDeviceHelper::Simulator => "Simulator helper",
            HostDeviceHelper::AndroidServer => "Android helper",
        };
        let on = helper.device_name.as_ref();
        let installed = helper.installed.as_deref().unwrap_or("none");
        let mut description = format!("Installed {installed} · Wanted {}", helper.wanted);
        let updating = self.updating.contains(&id);
        let state = if updating {
            HostDeviceHelperState::Updating
        } else {
            helper.state
        };
        if state == helper.state
            && let Some(detail) = &helper.detail
        {
            description = format!("{description}. {detail}");
        }
        let (status_label, status_tone) = match state {
            HostDeviceHelperState::Current => ("Up to date", Tone::Success),
            HostDeviceHelperState::Stale => ("Out of date", Tone::Warning),
            HostDeviceHelperState::Missing => ("Not installed", Tone::Neutral),
            HostDeviceHelperState::Updating => ("Updating…", Tone::Active),
            HostDeviceHelperState::Failed => ("Failed", Tone::Danger),
        };
        let label = match state {
            HostDeviceHelperState::Current => None,
            HostDeviceHelperState::Missing => Some("Install now"),
            _ => Some("Update now"),
        };
        DeviceHelperVersionView {
            id,
            label: on.map_or_else(|| name.to_owned(), |device| format!("{name} on {device}")),
            description,
            status_label: status_label.to_owned(),
            status_tone,
            update_label: label.map(str::to_owned),
            can_update: can_manage && state != HostDeviceHelperState::Updating,
        }
    }

    pub(super) fn view(&self, online: bool, read_only: bool) -> DeviceVersionsView {
        let disabled_reason = if read_only {
            Some(READ_ONLY_REASON)
        } else if online {
            None
        } else {
            Some(OFFLINE_REASON)
        };
        let can_manage = disabled_reason.is_none();
        let machine = |versions: &HostDeviceVersions| {
            let host = versions.host.as_ref();
            let helpers = versions.helpers.iter();
            DeviceMachineVersionsView {
                name: host.map_or("This computer", String::as_str).to_owned(),
                problem: versions.problem.clone(),
                tools: versions.tools.iter().map(tool).collect(),
                helpers: helpers
                    .map(|helper| self.helper(host, helper, can_manage))
                    .collect(),
            }
        };
        let none = self.machines.is_none();
        DeviceVersionsView {
            heading: "Versions".to_owned(),
            description: "The device tools and OpenThrottle's own helpers, here and on your other \
                machines. A helper that is out of date is updated before it is next used."
                .to_owned(),
            check_label: if self.checking {
                "Checking…"
            } else {
                "Check versions"
            }
            .to_owned(),
            can_check: online && !self.checking,
            machines: self.machines.iter().flatten().map(machine).collect(),
            empty_label: none.then(|| {
                if self.checking {
                    "Asking each machine…"
                } else {
                    "Not checked yet"
                }
                .to_owned()
            }),
            disabled_reason: disabled_reason.map(str::to_owned),
            error: self.error.clone(),
        }
    }
}

fn tool(tool: &HostDeviceToolVersion) -> DeviceToolVersionView {
    let known = tool.version.clone().or_else(|| tool.problem.clone());
    DeviceToolVersionView {
        name: tool.name.clone(),
        version: known.unwrap_or_else(|| "Not installed".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn machine(host: Option<&str>, state: HostDeviceHelperState) -> HostDeviceVersions {
        HostDeviceVersions {
            host: host.map(str::to_owned),
            tools: vec![
                HostDeviceToolVersion {
                    name: "Xcode".to_owned(),
                    version: Some("27.3".to_owned()),
                    problem: None,
                },
                HostDeviceToolVersion {
                    name: "simctl".to_owned(),
                    version: None,
                    problem: None,
                },
            ],
            helpers: vec![HostDeviceHelperStatus {
                helper: HostDeviceHelper::Simulator,
                device_id: None,
                device_name: None,
                installed: Some("1.0".to_owned()),
                wanted: "1.1".to_owned(),
                state,
                detail: None,
            }],
            problem: None,
        }
    }

    fn checked(state: HostDeviceHelperState) -> DeviceVersions {
        let mut model = DeviceVersions::default();
        assert_eq!(
            model.input(DeviceVersionsInput::Check, true, false),
            [Effect::CheckDeviceVersions]
        );
        assert!(
            model
                .input(DeviceVersionsInput::Check, true, false)
                .is_empty(),
            "one at a time"
        );
        let here = machine(None, HostDeviceHelperState::Current);
        let machines = vec![here, machine(Some("studio"), state)];
        model.update(DeviceVersionsEvent::Checked(Ok(machines)));
        model
    }

    #[test]
    fn each_machine_has_its_tools_and_helpers() {
        assert_eq!(
            DeviceVersions::default()
                .view(true, false)
                .empty_label
                .as_deref(),
            Some("Not checked yet")
        );
        let view = checked(HostDeviceHelperState::Stale).view(true, false);
        assert_eq!(view.empty_label, None);
        let [here, studio] = view.machines.as_slice() else {
            panic!("two machines: {view:?}");
        };
        assert_eq!(
            (here.name.as_str(), studio.name.as_str()),
            ("This computer", "studio")
        );
        let tools: Vec<_> = here
            .tools
            .iter()
            .map(|tool| tool.version.as_str())
            .collect();
        assert_eq!(tools, ["27.3", "Not installed"]);
        assert_eq!(here.helpers[0].update_label, None);
        let stale = &studio.helpers[0];
        assert_eq!(stale.description, "Installed 1.0 · Wanted 1.1");
        assert_eq!(stale.status_label, "Out of date");
        assert_eq!(stale.update_label.as_deref(), Some("Update now"));
        assert!(stale.can_update);
    }

    #[test]
    fn update_now_waits_until_it_is_done_and_checks_again() {
        let mut model = checked(HostDeviceHelperState::Stale);
        let id = model.view(true, false).machines[1].helpers[0].id.clone();
        let press = || DeviceVersionsInput::Update { id: id.clone() };
        assert!(
            model.input(press(), true, true).is_empty(),
            "only on otd's machine"
        );
        let place = DeviceHelperPlace {
            host: Some("studio".to_owned()),
            helper: HostDeviceHelper::Simulator,
            device_id: None,
        };
        let update = [Effect::UpdateDeviceHelper {
            place: place.clone(),
        }];
        assert_eq!(model.input(press(), true, false), update);
        assert!(model.input(press(), true, false).is_empty());
        let row = &model.view(true, false).machines[1].helpers[0];
        assert!(row.status_label == "Updating…" && !row.can_update);

        let answer = |result| DeviceVersionsEvent::Updated {
            place: place.clone(),
            result,
        };
        assert_eq!(model.update(answer(Ok(false))), update, "waits on");
        let no = ClientFailure::new(FailureKind::Invalid, "no space");
        assert_eq!(model.update(answer(Err(no))), [Effect::CheckDeviceVersions]);
        let view = model.view(true, false);
        assert_eq!(view.error.as_deref(), Some("no space"));
        assert!(!view.can_check);
    }
}
