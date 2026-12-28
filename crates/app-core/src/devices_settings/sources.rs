//! Settings › Devices' other machines (plan 01a2a1bd): the Macs and Linux machines whose devices `otd`
//! uses over SSH. The list, the form that adds one, and the last connection test, a line for each
//! thing it looked at. Only a client on `otd`'s machine may change them; others see the list.

use ot_client::{HostDeviceSource, HostDeviceSourceCheck, HostDeviceSourceState};

use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

use super::READ_ONLY_REASON;

/// What the user can do about other machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceSourcesInput {
    /// The field of the form.
    TargetChanged { text: String },
    /// Test connection, in the form or on a row.
    Test { target: String },
    /// Add what the field says.
    Add,
    /// A row's Remove.
    Remove { target: String },
}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceSourcesEvent {
    Loaded(Vec<HostDeviceSource>),
    LoadFailed(ClientFailure),
    Tested {
        target: String,
        result: Result<Vec<HostDeviceSourceCheck>, ClientFailure>,
    },
    Added {
        result: Result<HostDeviceSource, ClientFailure>,
    },
    Removed {
        target: String,
        result: Result<(), ClientFailure>,
    },
}

/// A machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSourceRowView {
    /// What [`DeviceSourcesInput::Test`] and `Remove` take, and what the row is called.
    pub target: String,
    /// How many devices it has, or why it cannot be reached.
    pub description: String,
    /// "Connected", "Connecting…", "Offline".
    pub status_label: String,
    pub status_tone: Tone,
    /// It is being removed.
    pub busy: bool,
}

/// A line of a connection test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSourceCheckView {
    /// "SSH".
    pub label: String,
    pub ok: bool,
    pub detail: String,
    pub fix: Option<String>,
}

/// The last connection test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSourceTestView {
    pub target: String,
    /// "Testing the connection…", or why there was none to test.
    pub message: Option<String>,
    pub running: bool,
    pub lines: Vec<DeviceSourceCheckView>,
}

/// The section, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSourcesView {
    pub heading: String,
    pub description: String,
    pub rows: Vec<DeviceSourceRowView>,
    /// There are none, or they are still being read.
    pub empty_label: Option<String>,
    pub remove_label: String,
    pub add_heading: String,
    pub ssh_label: String,
    pub ssh_description: String,
    pub placeholder: String,
    /// What is in the field.
    pub target: String,
    /// The aliases in `otd`'s `~/.ssh/config`, to pick from.
    pub aliases: Vec<String>,
    pub test_label: String,
    pub add_label: String,
    /// The list can be changed and machines tested.
    pub can_manage: bool,
    /// The field says something and nothing is on its way.
    pub can_test: bool,
    pub can_add: bool,
    pub disabled_reason: Option<String>,
    pub test: Option<DeviceSourceTestView>,
    pub error: Option<String>,
}

#[derive(Debug)]
struct Test {
    target: String,
    /// None while it runs.
    result: Option<Result<Vec<HostDeviceSourceCheck>, String>>,
}

/// The section's model.
#[derive(Debug, Default)]
pub(super) struct DeviceSources {
    sources: Option<Vec<HostDeviceSource>>,
    loading: bool,
    draft: String,
    adding: bool,
    removing: Vec<String>,
    test: Option<Test>,
    error: Option<String>,
}

pub(super) fn message(failure: &ClientFailure) -> String {
    let said = failure.display();
    said.unwrap_or_else(|| "The daemon could not be reached.".to_owned())
}

impl DeviceSources {
    /// The connection went, and the answers to what was asked with it.
    pub(super) fn disconnected(&mut self) {
        self.loading = false;
        self.adding = false;
        self.removing.clear();
        self.test.take_if(|test| test.result.is_none());
    }

    pub(super) fn load(&mut self) -> Vec<Effect> {
        if std::mem::replace(&mut self.loading, true) {
            return Vec::new();
        }
        vec![Effect::LoadDeviceSources]
    }

    fn tests(&self) -> bool {
        self.test.as_ref().is_some_and(|test| test.result.is_none())
    }

    pub(super) fn input(&mut self, input: DeviceSourcesInput, can_manage: bool) -> Vec<Effect> {
        if let DeviceSourcesInput::TargetChanged { text } = input {
            self.draft = text;
            return Vec::new();
        }
        if !can_manage {
            return Vec::new();
        }
        match input {
            DeviceSourcesInput::TargetChanged { .. } => Vec::new(),
            DeviceSourcesInput::Test { target } => {
                let target = target.trim().to_owned();
                if target.is_empty() || self.tests() {
                    return Vec::new();
                }
                self.test = Some(Test {
                    target: target.clone(),
                    result: None,
                });
                vec![Effect::TestDeviceSource { target }]
            }
            DeviceSourcesInput::Add => {
                let target = self.draft.trim().to_owned();
                if target.is_empty() || std::mem::replace(&mut self.adding, true) {
                    return Vec::new();
                }
                self.error = None;
                vec![Effect::AddDeviceSource { target }]
            }
            DeviceSourcesInput::Remove { target } => {
                if self.removing.contains(&target) {
                    return Vec::new();
                }
                self.error = None;
                self.removing.push(target.clone());
                vec![Effect::RemoveDeviceSource { target }]
            }
        }
    }

    pub(super) fn update(&mut self, event: DeviceSourcesEvent) -> Vec<Effect> {
        match event {
            DeviceSourcesEvent::Loaded(sources) => {
                self.loading = false;
                let connecting = sources
                    .iter()
                    .any(|source| source.state == HostDeviceSourceState::Connecting);
                self.sources = Some(sources);
                // The daemon waits a few seconds for a machine before it answers that it is still
                // connecting, and gives up on its own.
                if connecting { self.load() } else { Vec::new() }
            }
            DeviceSourcesEvent::LoadFailed(failure) => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            DeviceSourcesEvent::Tested { target, result } => {
                if let Some(test) = self.test.as_mut().filter(|test| test.target == target) {
                    test.result = Some(result.map_err(|failure| message(&failure)));
                }
                Vec::new()
            }
            DeviceSourcesEvent::Added { result } => {
                self.adding = false;
                match result {
                    Ok(added) => {
                        self.draft.clear();
                        let connecting = added.state == HostDeviceSourceState::Connecting;
                        let sources = self.sources.get_or_insert_default();
                        sources.retain(|source| source.target != added.target);
                        sources.push(added);
                        if connecting { self.load() } else { Vec::new() }
                    }
                    Err(failure) => {
                        self.error = Some(message(&failure));
                        Vec::new()
                    }
                }
            }
            DeviceSourcesEvent::Removed { target, result } => {
                self.removing.retain(|removing| *removing != target);
                match result {
                    Ok(()) => {
                        if let Some(sources) = &mut self.sources {
                            sources.retain(|source| source.target != target);
                        }
                        Vec::new()
                    }
                    Err(failure) => {
                        self.error = Some(message(&failure));
                        // It may be gone already, removed by another client.
                        self.load()
                    }
                }
            }
        }
    }

    fn row(&self, source: &HostDeviceSource) -> DeviceSourceRowView {
        let count = match source.devices {
            1 => "1 device".to_owned(),
            count => format!("{count} devices"),
        };
        // otd's helpers are put there after the first list, and after an update of otd.
        let busy = source.updating.clone();
        let (status_label, status_tone, description) = match source.state {
            HostDeviceSourceState::Connecting => ("Connecting…", Tone::Active, String::new()),
            HostDeviceSourceState::Connected => ("Connected", Tone::Success, busy.unwrap_or(count)),
            HostDeviceSourceState::Offline => (
                "Offline",
                Tone::Danger,
                source.problem.clone().unwrap_or_default(),
            ),
        };
        DeviceSourceRowView {
            target: source.target.clone(),
            description,
            status_label: status_label.to_owned(),
            status_tone,
            busy: self.removing.contains(&source.target),
        }
    }

    pub(super) fn view(&self, online: bool, read_only: bool) -> DeviceSourcesView {
        let disabled_reason = if read_only {
            Some(READ_ONLY_REASON)
        } else if online {
            None
        } else {
            Some(OFFLINE_REASON)
        };
        let can_manage = disabled_reason.is_none();
        let written = !self.draft.trim().is_empty();
        let none = self.sources.as_ref().is_none_or(Vec::is_empty);
        let empty = if self.sources.is_none() && self.loading {
            "Loading…"
        } else {
            "No other machines yet"
        };
        DeviceSourcesView {
            heading: "Other machines".to_owned(),
            description: "Simulators and emulators on another Mac or Linux machine, used over SSH. \
                On those devices localhost is their own machine: forward a port to open a dev \
                server that runs here, for example with ssh -R 3000:localhost:3000 <host>."
                .to_owned(),
            rows: self.sources.iter().flatten().map(|s| self.row(s)).collect(),
            empty_label: none.then(|| empty.to_owned()),
            remove_label: "Remove".to_owned(),
            add_heading: "Add source".to_owned(),
            ssh_label: "Machine over SSH".to_owned(),
            ssh_description: "An alias from your ~/.ssh/config, or user@host[:port]. Your SSH config \
                and keys are used, and a password is never asked for. OpenThrottle puts its helpers \
                in ~/.openthrottle/devices there."
                .to_owned(),
            placeholder: "studio or me@build.example.com:22".to_owned(),
            target: self.draft.clone(),
            aliases: Vec::new(),
            test_label: "Test connection".to_owned(),
            add_label: if self.adding { "Adding…" } else { "Add" }.to_owned(),
            can_manage,
            can_test: can_manage && written && !self.tests(),
            can_add: can_manage && written && !self.adding,
            disabled_reason: disabled_reason.map(str::to_owned),
            test: self.test.as_ref().map(test_view),
            error: self.error.clone(),
        }
    }
}

fn test_view(test: &Test) -> DeviceSourceTestView {
    let (message, lines) = match &test.result {
        None => (Some("Testing the connection…".to_owned()), &[][..]),
        Some(Ok(lines)) => (None, &lines[..]),
        Some(Err(why)) => (Some(why.clone()), &[][..]),
    };
    let line = |check: &HostDeviceSourceCheck| DeviceSourceCheckView {
        label: check.label.clone(),
        ok: check.ok,
        detail: check.detail.clone(),
        fix: check.fix.clone(),
    };
    DeviceSourceTestView {
        target: test.target.clone(),
        message,
        running: test.result.is_none(),
        lines: lines.iter().map(line).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn source(target: &str, state: HostDeviceSourceState) -> HostDeviceSource {
        HostDeviceSource {
            target: target.to_owned(),
            state,
            problem: (state == HostDeviceSourceState::Offline).then(|| "timed out".to_owned()),
            devices: 1,
            updating: None,
        }
    }

    fn write(model: &mut DeviceSources, text: &str) {
        let text = text.to_owned();
        model.input(DeviceSourcesInput::TargetChanged { text }, true);
    }

    #[test]
    fn a_machine_is_added_from_the_field_and_removed_from_its_row() {
        let mut model = DeviceSources::default();
        assert_eq!(model.load(), [Effect::LoadDeviceSources]);
        assert!(model.load().is_empty(), "one at a time");
        model.update(DeviceSourcesEvent::Loaded(Vec::new()));
        let view = model.view(true, false);
        assert_eq!(view.empty_label.as_deref(), Some("No other machines yet"));
        assert!(!view.can_add && !view.can_test);

        write(&mut model, " studio ");
        let add = [Effect::AddDeviceSource {
            target: "studio".to_owned(),
        }];
        assert!(model.input(DeviceSourcesInput::Add, false).is_empty());
        assert_eq!(model.input(DeviceSourcesInput::Add, true), add);
        assert!(model.input(DeviceSourcesInput::Add, true).is_empty());

        // A refusal keeps what was written.
        let result = Err(ClientFailure::new(FailureKind::Invalid, "no such host"));
        model.update(DeviceSourcesEvent::Added { result });
        let view = model.view(true, false);
        assert_eq!(view.error.as_deref(), Some("no such host"));
        assert_eq!(view.target, " studio ");

        assert_eq!(model.input(DeviceSourcesInput::Add, true), add);
        let result = Ok(source("studio", HostDeviceSourceState::Connecting));
        let effects = model.update(DeviceSourcesEvent::Added { result });
        assert_eq!(effects, [Effect::LoadDeviceSources], "to see it connect");
        let offline = source("studio", HostDeviceSourceState::Offline);
        assert!(
            model
                .update(DeviceSourcesEvent::Loaded(vec![offline]))
                .is_empty()
        );
        let view = model.view(true, false);
        assert_eq!((view.error, view.target.as_str()), (None, ""));
        assert_eq!(view.rows[0].status_label, "Offline");
        assert_eq!(view.rows[0].description, "timed out");

        let target = || "studio".to_owned();
        let remove = || DeviceSourcesInput::Remove { target: target() };
        assert_eq!(
            model.input(remove(), true),
            [Effect::RemoveDeviceSource { target: target() }]
        );
        assert!(model.view(true, false).rows[0].busy);
        model.update(DeviceSourcesEvent::Removed {
            target: target(),
            result: Ok(()),
        });
        assert!(model.view(true, false).rows.is_empty());
    }

    #[test]
    fn a_test_shows_its_lines_and_what_to_do() {
        let mut model = DeviceSources::default();
        let test = |target: &str| DeviceSourcesInput::Test {
            target: target.to_owned(),
        };
        assert!(model.input(test(" "), true).is_empty());
        assert!(model.input(test("studio"), false).is_empty());
        assert_eq!(
            model.input(test("studio"), true),
            [Effect::TestDeviceSource {
                target: "studio".to_owned()
            }]
        );
        assert!(model.input(test("rack"), true).is_empty(), "one at a time");
        assert!(
            model
                .view(true, false)
                .test
                .is_some_and(|test| test.running)
        );

        let check = HostDeviceSourceCheck {
            label: "adb".to_owned(),
            ok: false,
            detail: "Not found".to_owned(),
            fix: Some("Install it".to_owned()),
        };
        model.update(DeviceSourcesEvent::Tested {
            target: "studio".to_owned(),
            result: Ok(vec![check]),
        });
        let shown = model.view(true, false).test.expect("a test");
        assert!(!shown.running && shown.message.is_none());
        assert_eq!(shown.lines[0].fix.as_deref(), Some("Install it"));

        // One that was running when the connection went is not waited for.
        model.input(test("rack"), true);
        model.disconnected();
        assert!(model.view(true, false).test.is_none());
    }

    #[test]
    fn a_client_elsewhere_sees_the_machines_only() {
        let mut model = DeviceSources::default();
        let connected = source("studio", HostDeviceSourceState::Connected);
        model.update(DeviceSourcesEvent::Loaded(vec![connected]));
        write(&mut model, "rack");
        let view = model.view(true, true);
        assert_eq!(view.rows[0].description, "1 device");
        assert!(!view.can_manage && !view.can_add && !view.can_test);
        assert!(view.disabled_reason.is_some());
    }
}
