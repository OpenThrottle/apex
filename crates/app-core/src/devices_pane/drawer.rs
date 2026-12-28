//! The Tools drawer of the Devices pane: what is on the device's screen, its settings, location,
//! permissions and network (plan 01a2a1bd).
//!
//! It is about the selected tab's device and stays open from one tab to the next. A device is asked what
//! it has (`devices.controls`) once its screen shows and after each change. A change shows at once;
//! changes go to the device one after another, so that a switch pressed twice ends where the user left it.
//!
//! **Inspect app** reads the accessibility tree once (`devices.inspect`). The element under the pointer, or
//! else the one picked, is outlined on the screen. Touching the device takes the outline away, since what is
//! there may have moved.

use std::collections::VecDeque;

use ot_client::{
    HostDeviceAccess, HostDeviceChange, HostDeviceControl, HostDeviceControls,
    HostDeviceInspection, HostDeviceSetting,
};

use super::DevicesPaneCommand;

/// Places to pretend to be, by name.
const PLACES: [(&str, &str, &str); 5] = [
    ("Apple Park", "37.3349", "-122.0090"),
    ("New York", "40.7580", "-73.9855"),
    ("London", "51.5074", "-0.1278"),
    ("Tokyo", "35.6812", "139.7671"),
    ("Sydney", "-33.8568", "151.2153"),
];

const PAYLOAD: &str = r#"{
  "aps": {
    "alert": {
      "title": "Test push",
      "body": "Sent from OpenThrottle"
    },
    "sound": "default"
  }
}"#;

/// What the user can do in the drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceDrawerInput {
    /// Ask the device again how it stands and which app is in front.
    Reload,
    /// Read the app in front's accessibility tree.
    Inspect,
    /// The pointer is over a row of the tree, by its place in it, or has left.
    Hover {
        index: Option<u32>,
    },
    /// Pick a row, or let it go when it is the one picked.
    Select {
        index: u32,
    },
    Switch {
        setting: HostDeviceSetting,
        on: bool,
    },
    /// `choice` is a [`DeviceOptionView::id`].
    Choose {
        setting: HostDeviceSetting,
        choice: String,
    },
    /// The text of the field. Both numbers pasted into it, as maps copy them, fill both fields.
    EditLatitude {
        text: String,
    },
    EditLongitude {
        text: String,
    },
    /// One of [`DeviceLocationView::places`]: fills the fields and goes there.
    PickPlace {
        index: u32,
    },
    SetLocation,
    ClearLocation,
    /// `id` is a [`DevicePermissionView::id`].
    Permission {
        id: String,
        access: HostDeviceAccess,
    },
    EditPayload {
        text: String,
    },
    SendPush,
    DismissError,
}

/// One value a setting can have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceOptionView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// A setting: a switch, or a list when it has options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceControlView {
    pub setting: HostDeviceSetting,
    /// Its name in the page and in a script: `darkMode`.
    pub name: String,
    pub label: String,
    pub on: bool,
    pub options: Vec<DeviceOptionView>,
    pub enabled: bool,
    /// Why it is disabled, or what there is to know about it.
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceControlGroupView {
    /// "Appearance".
    pub label: String,
    pub controls: Vec<DeviceControlView>,
}

/// A row of the accessibility tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceElementView {
    pub depth: u32,
    /// "Button".
    pub role: String,
    /// What it says; empty when it says nothing.
    pub label: String,
    /// "48 × 48 at 34, 792".
    pub frame: String,
    pub selected: bool,
}

/// Inspect app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInspectView {
    /// "Inspect app", "Inspect again" or "Inspecting…".
    pub action_label: String,
    pub enabled: bool,
    /// What to do with the rows, or that there are none.
    pub note: String,
    pub elements: Vec<DeviceElementView>,
}

/// Mock location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLocationView {
    pub latitude: String,
    pub longitude: String,
    /// The names of places to go to at once.
    pub places: Vec<String>,
    pub enabled: bool,
    /// The fields hold a place.
    pub can_set: bool,
    /// It can go back to no location of ours: simulators only.
    pub can_clear: bool,
    /// Why it is disabled, or what is wrong with the fields.
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePermissionView {
    pub id: String,
    pub label: String,
    /// "Allowed", "Not allowed", or none when the device does not say.
    pub state_label: Option<String>,
    pub allowed: bool,
    pub enabled: bool,
    /// Why it is disabled.
    pub note: Option<String>,
}

/// The permissions of the app in front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePermissionsView {
    pub rows: Vec<DevicePermissionView>,
    /// Why there are none, or what there is to know about them.
    pub note: Option<String>,
}

/// Test push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePushView {
    /// Apple's JSON for a notification.
    pub payload: String,
    pub enabled: bool,
    pub note: Option<String>,
}

/// The drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceDrawerView {
    /// The bundle id or package of the app in front.
    pub app: Option<String>,
    /// In place of everything below: what the drawer is waiting for.
    pub message: Option<String>,
    pub can_reload: bool,
    pub error: Option<String>,
    /// The last change that nothing else shows: "Notification sent".
    pub done: Option<String>,
    pub inspect: DeviceInspectView,
    pub groups: Vec<DeviceControlGroupView>,
    pub location: Option<DeviceLocationView>,
    pub permissions: Option<DevicePermissionsView>,
    /// Only a simulator's.
    pub push: Option<DevicePushView>,
}

/// Where an element is on the screen, in points from the screen's top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceOutlineView {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

const GROUPS: [(&str, &[HostDeviceSetting]); 3] = [
    (
        "Appearance",
        &[HostDeviceSetting::DarkMode, HostDeviceSetting::TextSize],
    ),
    (
        "Accessibility",
        &[
            HostDeviceSetting::VoiceOver,
            HostDeviceSetting::IncreaseContrast,
            HostDeviceSetting::LayoutBounds,
            HostDeviceSetting::ShowTouches,
        ],
    ),
    (
        "Orientation and network",
        &[
            HostDeviceSetting::Orientation,
            HostDeviceSetting::Wifi,
            HostDeviceSetting::MobileData,
            HostDeviceSetting::AirplaneMode,
        ],
    ),
];

/// A setting's name in the page and in a script, and its label.
const fn names(setting: HostDeviceSetting) -> (&'static str, &'static str) {
    match setting {
        HostDeviceSetting::DarkMode => ("darkMode", "Dark mode"),
        HostDeviceSetting::TextSize => ("textSize", "Text size"),
        HostDeviceSetting::IncreaseContrast => ("increaseContrast", "Increase contrast"),
        HostDeviceSetting::LayoutBounds => ("layoutBounds", "Show layout bounds"),
        HostDeviceSetting::ShowTouches => ("showTouches", "Show touches"),
        HostDeviceSetting::VoiceOver => ("voiceOver", "VoiceOver"),
        HostDeviceSetting::Location => ("location", "Mock location"),
        HostDeviceSetting::Permissions => ("permissions", "App permissions"),
        HostDeviceSetting::Push => ("push", "Test push"),
        HostDeviceSetting::Orientation => ("orientation", "Orientation"),
        HostDeviceSetting::Wifi => ("wifi", "Wi-Fi"),
        HostDeviceSetting::MobileData => ("mobileData", "Mobile data"),
        HostDeviceSetting::AirplaneMode => ("airplaneMode", "Airplane mode"),
    }
}

/// What a change that no control shows did.
fn done(change: &HostDeviceChange) -> Option<String> {
    match change {
        HostDeviceChange::Location {
            latitude,
            longitude,
        } => Some(format!("Location set to {latitude}, {longitude}")),
        HostDeviceChange::ClearLocation => Some("Location cleared".to_owned()),
        HostDeviceChange::Push { app, .. } => Some(format!("Notification sent to {app}")),
        HostDeviceChange::Permission {
            app,
            permission,
            access,
        } => {
            let name = permission.rsplit('.').next().unwrap_or(permission);
            Some(match access {
                HostDeviceAccess::Grant => format!("{name} granted to {app}"),
                HostDeviceAccess::Revoke => format!("{name} revoked from {app}"),
                HostDeviceAccess::Reset => format!("{name} reset for {app}: it has to ask again"),
            })
        }
        HostDeviceChange::Switch { .. } | HostDeviceChange::Choose { .. } => None,
    }
}

/// The part of the pane's model the drawer has. All of it but `open` is about `device`.
#[derive(Debug, Default)]
pub(super) struct Drawer {
    pub(super) open: bool,
    device: Option<String>,
    controls: Option<HostDeviceControls>,
    /// The stream the controls were read in: a new one may show another state.
    read_in: Option<u64>,
    reading: bool,
    /// Something changed while they were being read.
    read_again: bool,
    /// The first is on its way, the others wait for it.
    changes: VecDeque<HostDeviceChange>,
    inspection: Option<HostDeviceInspection>,
    inspecting: bool,
    hovered: Option<u32>,
    selected: Option<u32>,
    latitude: String,
    longitude: String,
    /// None until it is edited.
    payload: Option<String>,
    done: Option<String>,
    error: Option<String>,
}

impl Drawer {
    /// The connection is gone, and its answers with it.
    pub(super) fn disconnect(&mut self) {
        self.reading = false;
        self.read_again = false;
        self.read_in = None;
        self.changes.clear();
        self.inspecting = false;
    }

    /// The device of the selected tab, and the stream that shows its screen, if one does.
    pub(super) fn sync(
        &mut self,
        device: Option<&str>,
        stream: Option<u64>,
    ) -> Vec<DevicesPaneCommand> {
        let mut commands = Vec::new();
        if self.device.as_deref() != device {
            // What was asked of the one before still goes to it.
            let old = self.device.take();
            for change in self.changes.drain(..).skip(1) {
                commands.extend(
                    old.clone()
                        .map(|device_id| DevicesPaneCommand::Change { device_id, change }),
                );
            }
            *self = Self {
                open: self.open,
                device: device.map(str::to_owned),
                payload: self.payload.take(),
                ..Self::default()
            };
        }
        if self.open && stream.is_some() && self.read_in != stream {
            self.read_in = stream;
            commands.extend(self.read());
        }
        commands
    }

    fn read(&mut self) -> Vec<DevicesPaneCommand> {
        let Some(device_id) = self.device.clone() else {
            return Vec::new();
        };
        if self.reading {
            self.read_again = true;
            return Vec::new();
        }
        self.reading = true;
        vec![DevicesPaneCommand::Controls { device_id }]
    }

    fn is_about(&self, device_id: &str) -> bool {
        self.device.as_deref() == Some(device_id)
    }

    pub(super) fn controls_read(
        &mut self,
        device_id: &str,
        read: Result<HostDeviceControls, String>,
    ) -> Vec<DevicesPaneCommand> {
        if !self.is_about(device_id) {
            return Vec::new();
        }
        self.reading = false;
        match read {
            Ok(controls) => self.controls = Some(controls),
            Err(message) => self.error = Some(message),
        }
        if std::mem::take(&mut self.read_again) {
            return self.read();
        }
        Vec::new()
    }

    pub(super) fn inspected(
        &mut self,
        device_id: &str,
        seen: Result<HostDeviceInspection, String>,
    ) -> Vec<DevicesPaneCommand> {
        if !self.is_about(device_id) {
            return Vec::new();
        }
        self.inspecting = false;
        self.hovered = None;
        self.selected = None;
        match seen {
            Ok(seen) => {
                let shown = self.controls.as_ref().and_then(|c| c.app.as_ref());
                // Another app came in front since its permissions were read.
                let moved = seen.app.is_some() && seen.app.as_ref() != shown;
                self.inspection = Some(seen);
                if moved { self.read() } else { Vec::new() }
            }
            Err(message) => {
                self.inspection = None;
                self.error = Some(message);
                Vec::new()
            }
        }
    }

    pub(super) fn changed(
        &mut self,
        device_id: &str,
        result: Result<(), String>,
    ) -> Vec<DevicesPaneCommand> {
        if !self.is_about(device_id) {
            return Vec::new();
        }
        let Some(change) = self.changes.pop_front() else {
            return Vec::new();
        };
        match result {
            Ok(()) => {
                self.keep(&change);
                self.done = done(&change);
            }
            Err(message) => self.error = Some(message),
        }
        if let Some(change) = self.changes.front().cloned() {
            return vec![DevicesPaneCommand::Change {
                device_id: device_id.to_owned(),
                change,
            }];
        }
        self.read()
    }

    /// Take a change that was made into what is known, until the device says it itself.
    fn keep(&mut self, change: &HostDeviceChange) {
        let Some(known) = &mut self.controls else {
            return;
        };
        match change {
            HostDeviceChange::Permission {
                app,
                permission,
                access,
            } if known.app.as_ref() == Some(app) => {
                let mut permissions = known.permissions.iter_mut();
                let changed = permissions.find(|known| known.id == *permission);
                // A simulator does not say how they stand, and it is not made up here.
                if let Some(granted) = changed.and_then(|known| known.granted.as_mut()) {
                    *granted = *access == HostDeviceAccess::Grant;
                }
            }
            _ => {
                for control in &mut known.controls {
                    apply(control, change);
                }
            }
        }
    }

    fn change(&mut self, change: HostDeviceChange) -> Vec<DevicesPaneCommand> {
        let Some(device_id) = self.device.clone() else {
            return Vec::new();
        };
        self.error = None;
        self.done = None;
        self.changes.push_back(change.clone());
        if self.changes.len() > 1 {
            return Vec::new();
        }
        vec![DevicesPaneCommand::Change { device_id, change }]
    }

    fn control(&self, setting: HostDeviceSetting) -> Option<&HostDeviceControl> {
        let mut controls = self.controls.as_ref()?.controls.iter();
        controls.find(|control| control.setting == setting)
    }

    fn has(&self, setting: HostDeviceSetting) -> bool {
        self.control(setting)
            .is_some_and(|control| control.unavailable.is_none())
    }

    /// `live` while the device's screen shows: without it, nothing goes to the device.
    pub(super) fn input(
        &mut self,
        input: DeviceDrawerInput,
        live: bool,
    ) -> Vec<DevicesPaneCommand> {
        match input {
            DeviceDrawerInput::Hover { index } => self.hovered = index,
            DeviceDrawerInput::Select { index } => {
                self.selected = (self.selected != Some(index)).then_some(index);
            }
            DeviceDrawerInput::EditLatitude { text } => match text.split_once(',') {
                Some((latitude, longitude)) if !longitude.trim().is_empty() => {
                    self.latitude = latitude.trim().to_owned();
                    self.longitude = longitude.trim().to_owned();
                }
                _ => self.latitude = text,
            },
            DeviceDrawerInput::EditLongitude { text } => self.longitude = text,
            DeviceDrawerInput::EditPayload { text } => self.payload = Some(text),
            DeviceDrawerInput::DismissError => self.error = None,
            _ if !live => {}
            DeviceDrawerInput::Reload => {
                self.error = None;
                return self.read();
            }
            DeviceDrawerInput::Inspect => {
                if let Some(device_id) = self.device.clone().filter(|_| !self.inspecting) {
                    self.error = None;
                    self.inspecting = true;
                    return vec![DevicesPaneCommand::Inspect { device_id }];
                }
            }
            DeviceDrawerInput::Switch { setting, on } if self.has(setting) => {
                return self.change(HostDeviceChange::Switch { setting, on });
            }
            DeviceDrawerInput::Choose { setting, choice } if self.has(setting) => {
                return self.change(HostDeviceChange::Choose { setting, choice });
            }
            DeviceDrawerInput::PickPlace { index } => {
                if let Some((_, latitude, longitude)) = PLACES.get(index as usize) {
                    self.latitude = (*latitude).to_owned();
                    self.longitude = (*longitude).to_owned();
                    return self.go();
                }
            }
            DeviceDrawerInput::SetLocation => return self.go(),
            DeviceDrawerInput::ClearLocation if self.has(HostDeviceSetting::Location) => {
                return self.change(HostDeviceChange::ClearLocation);
            }
            DeviceDrawerInput::Permission { id, access } => {
                let controls = self.controls.as_ref();
                let app = controls.and_then(|controls| {
                    let mut permissions = controls.permissions.iter();
                    permissions.find(|known| known.id == id && !known.fixed)?;
                    controls.app.clone()
                });
                if let Some(app) = app {
                    return self.change(HostDeviceChange::Permission {
                        app,
                        permission: id,
                        access,
                    });
                }
            }
            DeviceDrawerInput::SendPush if self.has(HostDeviceSetting::Push) => {
                let app = self.controls.as_ref().and_then(|c| c.app.clone());
                if let Some(app) = app {
                    let payload = self.payload().to_owned();
                    return self.change(HostDeviceChange::Push { app, payload });
                }
            }
            DeviceDrawerInput::Switch { .. }
            | DeviceDrawerInput::Choose { .. }
            | DeviceDrawerInput::ClearLocation
            | DeviceDrawerInput::SendPush => {}
        }
        Vec::new()
    }

    fn go(&mut self) -> Vec<DevicesPaneCommand> {
        match self.place() {
            Some((latitude, longitude)) if self.has(HostDeviceSetting::Location) => {
                self.change(HostDeviceChange::Location {
                    latitude,
                    longitude,
                })
            }
            _ => Vec::new(),
        }
    }

    /// The fields as a place on the globe.
    fn place(&self) -> Option<(f64, f64)> {
        let within = |text: &str, most: f64| {
            let degrees = text.trim().parse::<f64>().ok()?;
            (-most..=most).contains(&degrees).then_some(degrees)
        };
        Some((
            within(&self.latitude, 90.0)?,
            within(&self.longitude, 180.0)?,
        ))
    }

    fn payload(&self) -> &str {
        self.payload.as_deref().unwrap_or(PAYLOAD)
    }

    /// The device was touched: what is outlined may not be there any more.
    pub(super) fn touched(&mut self) {
        self.hovered = None;
        self.selected = None;
    }

    /// The outline on a screen drawn `width` × `height` points large.
    pub(super) fn outline(&self, width: f64, height: f64) -> Option<DeviceOutlineView> {
        if !self.open {
            return None;
        }
        let seen = self.inspection.as_ref()?;
        let element = seen
            .elements
            .get(self.hovered.or(self.selected)? as usize)?;
        // Turned since it was inspected: the frames are the other way round.
        if (seen.width > seen.height) != (width > height) || seen.width <= 0.0 || seen.height <= 0.0
        {
            return None;
        }
        let (across, down) = (width / seen.width, height / seen.height);
        // What is off the screen has no outline there.
        let (left, top) = (element.x.max(0.0), element.y.max(0.0));
        let right = (element.x + element.width).min(seen.width);
        let bottom = (element.y + element.height).min(seen.height);
        (right > left && bottom > top).then_some(DeviceOutlineView {
            x: left * across,
            y: top * down,
            width: (right - left) * across,
            height: (bottom - top) * down,
        })
    }

    /// A control with the changes under way made.
    fn control_view(&self, control: &HostDeviceControl) -> DeviceControlView {
        let mut control = control.clone();
        for change in &self.changes {
            apply(&mut control, change);
        }
        let (name, label) = names(control.setting);
        let choice = control.choice.as_deref();
        let mut options: Vec<_> = control
            .choices
            .iter()
            .map(|option| DeviceOptionView {
                id: option.id.clone(),
                label: option.label.clone(),
                selected: choice == Some(option.id.as_str()),
            })
            .collect();
        if control.unavailable.is_none()
            && !options.is_empty()
            && !options.iter().any(|option| option.selected)
        {
            // Set to something else on the device itself.
            let id = control.choice.clone().unwrap_or_default();
            let label = if id.is_empty() { "Not known" } else { &id }.to_owned();
            options.insert(
                0,
                DeviceOptionView {
                    id,
                    label,
                    selected: true,
                },
            );
        }
        let unknown = control.on.is_none() && options.is_empty() && control.unavailable.is_none();
        DeviceControlView {
            setting: control.setting,
            name: name.to_owned(),
            label: label.to_owned(),
            on: control.on == Some(true),
            options,
            enabled: control.unavailable.is_none(),
            note: control
                .unavailable
                .or_else(|| unknown.then(|| "The device does not say how it stands".to_owned())),
        }
    }

    fn inspect_view(&self) -> DeviceInspectView {
        let elements = self.inspection.iter().flat_map(|seen| &seen.elements);
        let elements: Vec<_> = (0..)
            .zip(elements)
            .map(|(index, element)| DeviceElementView {
                depth: element.depth,
                role: element.role.clone(),
                label: element.label.clone(),
                frame: format!(
                    "{:.0} × {:.0} at {:.0}, {:.0}",
                    element.width, element.height, element.x, element.y
                ),
                selected: self.selected == Some(index),
            })
            .collect();
        let note = match &self.inspection {
            None => "Lists what is on the screen, as assistive technology sees it",
            Some(_) if elements.is_empty() => "The app says nothing about what is on its screen",
            Some(_) => "Point at an element to outline it on the screen, or click it to keep it",
        };
        DeviceInspectView {
            action_label: if self.inspecting {
                "Inspecting…"
            } else if self.inspection.is_some() {
                "Inspect again"
            } else {
                "Inspect app"
            }
            .to_owned(),
            enabled: !self.inspecting,
            note: note.to_owned(),
            elements,
        }
    }

    fn location_view(&self) -> Option<DeviceLocationView> {
        let control = self.control(HostDeviceSetting::Location)?;
        let enabled = control.unavailable.is_none();
        let empty = self.latitude.trim().is_empty() || self.longitude.trim().is_empty();
        let place = self.place().is_some();
        let wrong = "A latitude is between -90 and 90, a longitude between -180 and 180";
        Some(DeviceLocationView {
            latitude: self.latitude.clone(),
            longitude: self.longitude.clone(),
            places: PLACES.iter().map(|(name, ..)| (*name).to_owned()).collect(),
            enabled,
            can_set: enabled && place,
            // Only a simulator has pushes, and only a simulator goes back.
            can_clear: enabled && self.control(HostDeviceSetting::Push).is_some(),
            note: control
                .unavailable
                .clone()
                .or_else(|| (enabled && !empty && !place).then(|| wrong.to_owned())),
        })
    }

    fn permissions_view(&self) -> Option<DevicePermissionsView> {
        let control = self.control(HostDeviceSetting::Permissions)?;
        let permissions = &self.controls.as_ref()?.permissions;
        let rows: Vec<_> = permissions
            .iter()
            .map(|permission| DevicePermissionView {
                id: permission.id.clone(),
                label: permission.label.clone(),
                state_label: permission
                    .granted
                    .map(|granted| if granted { "Allowed" } else { "Not allowed" }.to_owned()),
                allowed: permission.granted == Some(true),
                enabled: !permission.fixed,
                note: permission
                    .fixed
                    .then(|| "The system decides it for this app".to_owned()),
            })
            .collect();
        let silent = permissions.iter().all(|known| known.granted.is_none());
        let note = if rows.is_empty() {
            Some("The app asks for no permissions")
        } else if silent {
            Some("A simulator does not say which are granted. A change can close the app.")
        } else {
            None
        };
        let unavailable = control.unavailable.clone();
        Some(DevicePermissionsView {
            rows,
            note: unavailable.or_else(|| note.map(str::to_owned)),
        })
    }

    /// `waiting` says why nothing can be done on the device now.
    pub(super) fn view(&self, waiting: Option<String>) -> Option<DeviceDrawerView> {
        if !self.open {
            return None;
        }
        let live = waiting.is_none();
        let message = waiting.or_else(|| {
            let message = if self.reading {
                "Asking the device…"
            } else {
                "The device did not say what it has"
            };
            (self.controls.is_none()).then(|| message.to_owned())
        });
        let known = self.controls.as_ref().filter(|_| message.is_none());
        let mut groups = Vec::new();
        if known.is_some() {
            for (label, settings) in GROUPS {
                let controls = settings.iter().filter_map(|setting| self.control(*setting));
                let controls: Vec<_> = controls.map(|c| self.control_view(c)).collect();
                if !controls.is_empty() {
                    groups.push(DeviceControlGroupView {
                        label: label.to_owned(),
                        controls,
                    });
                }
            }
        }
        let push = self.control(HostDeviceSetting::Push);
        Some(DeviceDrawerView {
            app: known.and_then(|known| known.app.clone()),
            can_reload: live && !self.reading,
            error: self.error.clone(),
            done: self.done.clone().filter(|_| message.is_none()),
            inspect: self.inspect_view(),
            groups,
            location: known.and_then(|_| self.location_view()),
            permissions: known.and_then(|_| self.permissions_view()),
            push: push.filter(|_| known.is_some()).map(|push| DevicePushView {
                payload: self.payload().to_owned(),
                enabled: push.unavailable.is_none(),
                note: push.unavailable.clone(),
            }),
            message,
        })
    }
}

/// What a change makes of a control.
fn apply(control: &mut HostDeviceControl, change: &HostDeviceChange) {
    match change {
        HostDeviceChange::Switch { setting, on } if *setting == control.setting => {
            control.on = Some(*on);
        }
        HostDeviceChange::Choose { setting, choice } if *setting == control.setting => {
            control.choice = Some(choice.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
