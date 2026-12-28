//! What the Tools drawer does to a device: its settings, the app in front and that app's accessibility
//! tree (docs/devices.md). The types both platforms share; how each platform says them is in `ios` and
//! `android`, and [`crate::DeviceHost::controls`], `change` and `inspect` run it.

pub(crate) mod android;
pub(crate) mod ios;

use crate::device::DeviceKind;
use crate::host::Error;

/// The most elements an inspection has. A list with thousands of rows is no use to look through.
const MOST_ELEMENTS: usize = 1500;
/// The most characters of an element's label: some hold a whole document.
const LONGEST_LABEL: usize = 300;
/// The largest payload Apple takes for a push, in bytes.
const LARGEST_PUSH: usize = 4096;

/// Something about a device that can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    DarkMode,
    TextSize,
    IncreaseContrast,
    /// The outlines of every view.
    LayoutBounds,
    /// A dot where a finger is.
    ShowTouches,
    VoiceOver,
    /// Where the device thinks it is.
    Location,
    /// What the app in front may use.
    Permissions,
    /// Sending the app in front a push notification.
    Push,
    /// Whether the screen turns by itself, or which way it is held.
    Orientation,
    Wifi,
    MobileData,
    AirplaneMode,
}

const IOS: &[Setting] = &[
    Setting::DarkMode,
    Setting::TextSize,
    Setting::IncreaseContrast,
    Setting::LayoutBounds,
    Setting::ShowTouches,
    Setting::VoiceOver,
    Setting::Location,
    Setting::Permissions,
    Setting::Push,
];
const ANDROID: &[Setting] = &[
    Setting::DarkMode,
    Setting::TextSize,
    Setting::LayoutBounds,
    Setting::ShowTouches,
    Setting::Location,
    Setting::Permissions,
    Setting::Orientation,
    Setting::Wifi,
    Setting::MobileData,
    Setting::AirplaneMode,
];

impl Setting {
    /// The ones a kind of device is offered, those it turns out not to have included.
    pub(crate) const fn of(kind: DeviceKind) -> &'static [Self] {
        match kind {
            DeviceKind::IosSimulator => IOS,
            DeviceKind::AndroidEmulator | DeviceKind::AndroidPhysical => ANDROID,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::DarkMode => "dark mode",
            Self::TextSize => "text size",
            Self::IncreaseContrast => "increased contrast",
            Self::LayoutBounds => "layout bounds",
            Self::ShowTouches => "touches",
            Self::VoiceOver => "VoiceOver",
            Self::Location => "location",
            Self::Permissions => "permissions",
            Self::Push => "push notifications",
            Self::Orientation => "orientation",
            Self::Wifi => "Wi-Fi",
            Self::MobileData => "mobile data",
            Self::AirplaneMode => "airplane mode",
        }
    }

    /// The values it can have, smallest first; none for a switch.
    pub(crate) const fn choices(self, kind: DeviceKind) -> &'static [Choice] {
        match (self, kind) {
            (Self::TextSize, DeviceKind::IosSimulator) => ios::TEXT_SIZES,
            (Self::TextSize, _) => android::TEXT_SIZES,
            (Self::Orientation, _) => android::ORIENTATIONS,
            _ => &[],
        }
    }
}

/// One of a setting's values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: &'static str,
    pub label: &'static str,
}

const fn choice(id: &'static str, label: &'static str) -> Choice {
    Choice { id, label }
}

/// How a setting stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    On(bool),
    /// A [`Choice::id`], or a value none of them has.
    Choice(String),
    /// It can be set, and the device does not say what it is.
    Unknown,
}

/// A setting of one device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub setting: Setting,
    /// The error is why this device does not have it, in words for the user.
    pub value: Result<Value, String>,
    pub choices: &'static [Choice],
}

/// Something the app in front may be allowed to use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permission {
    /// `photos` on iOS, `android.permission.CAMERA` on Android.
    pub id: String,
    /// "Photos".
    pub label: String,
    /// None when the device does not say.
    pub granted: Option<bool>,
    /// The system decides it: it cannot be changed.
    pub fixed: bool,
}

/// What can be changed about a device now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controls {
    /// The bundle id or package of the app in front, when there is one.
    pub app: Option<String>,
    pub controls: Vec<Control>,
    /// Those of `app`.
    pub permissions: Vec<Permission>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Grant,
    Revoke,
    /// The app has to ask again.
    Reset,
}

/// A change to a device.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Switch {
        setting: Setting,
        on: bool,
    },
    /// `choice` is a [`Choice::id`].
    Choose {
        setting: Setting,
        choice: String,
    },
    /// In degrees.
    Location {
        latitude: f64,
        longitude: f64,
    },
    /// Stop pretending to be somewhere. iOS only.
    ClearLocation,
    /// `app` and `permission` are from [`Controls`].
    Permission {
        app: String,
        permission: String,
        access: Access,
    },
    /// Send `app` a push notification. `payload` is Apple's JSON for one.
    Push {
        app: String,
        payload: String,
    },
}

/// An element of an app's screen, as assistive technology sees it. Its frame is in the units of
/// [`Inspection::width`].
#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    /// How far down the tree: 0 is the app itself.
    pub depth: u32,
    /// "Button", "TextView".
    pub role: String,
    /// What it says; empty when it says nothing.
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The app in front and what is on its screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Inspection {
    pub app: Option<String>,
    /// The size of the screen as it is turned: in points on iOS, in pixels on Android.
    pub width: f64,
    pub height: f64,
    /// In the order of the tree, each parent before its children.
    pub elements: Vec<Element>,
}

impl Element {
    fn new(depth: usize, role: &str, label: &str, frame: [f64; 4]) -> Self {
        let mut words = label.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Some((end, _)) = words.char_indices().nth(LONGEST_LABEL) {
            words.truncate(end);
            words.push('…');
        }
        let [x, y, width, height] = frame;
        Self {
            depth: u32::try_from(depth).unwrap_or(u32::MAX),
            role: role.to_owned(),
            label: words,
            x,
            y,
            width,
            height,
        }
    }
}

/// The id of an app or a permission. They end up in a command line, and on Android in a shell's, so
/// nothing else gets through.
pub(crate) fn id(text: &str) -> Result<&str, Error> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    if text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(plain) {
        Ok(text)
    } else {
        Err(Error::Refused(format!(
            "{text:?} is not the id of an app or a permission"
        )))
    }
}

/// `choice` as the constant it names.
fn known(setting: Setting, kind: DeviceKind, choice: &str) -> Result<&'static str, Error> {
    let mut choices = setting.choices(kind).iter();
    choices
        .find(|known| known.id == choice)
        .map(|known| known.id)
        .ok_or_else(|| Error::Refused(format!("{choice:?} is no {} {kind} has", setting.name())))
}

fn cannot(setting: Setting, kind: DeviceKind) -> Error {
    Error::Refused(format!(
        "{kind} has no {} to change from here",
        setting.name()
    ))
}

fn place(latitude: f64, longitude: f64) -> Result<(), Error> {
    if (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude) {
        Ok(())
    } else {
        Err(Error::Refused(
            "a latitude is between -90 and 90 and a longitude between -180 and 180".to_owned(),
        ))
    }
}

/// Fails unless `payload` is one Apple's servers would take.
fn push_payload(payload: &str) -> Result<(), Error> {
    let refused = |why: String| Err(Error::Refused(why));
    if payload.len() > LARGEST_PUSH {
        return refused(format!("a push payload has at most {LARGEST_PUSH} bytes"));
    }
    match serde_json::from_str::<serde_json::Value>(payload) {
        Ok(value) if value.get("aps").is_some_and(serde_json::Value::is_object) => Ok(()),
        Ok(_) => refused("a push payload is a JSON object with an \"aps\" object in it".to_owned()),
        Err(err) => refused(format!("the push payload is not JSON: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ids_reach_a_command_line() {
        for good in ["com.apple.mobilesafari", "contacts-limited", "a_b.C1"] {
            assert_eq!(id(good), Ok(good));
        }
        for bad in ["", "-s", "a b", "a;reboot", "$(id)", "a'", "é"] {
            assert!(id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_push_needs_an_aps_object() {
        assert!(push_payload(r#"{"aps":{"alert":"Hi"}}"#).is_ok());
        for bad in ["", "[]", "{}", r#"{"aps":1}"#] {
            assert!(push_payload(bad).is_err(), "{bad:?}");
        }
        let long = format!(r#"{{"aps":{{"alert":"{}"}}}}"#, "x".repeat(LARGEST_PUSH));
        assert!(push_payload(&long).is_err());
    }

    #[test]
    fn a_place_is_on_the_globe() {
        assert!(place(-90.0, 180.0).is_ok());
        for (latitude, longitude) in [(90.1, 0.0), (0.0, -181.0), (f64::NAN, 0.0)] {
            assert!(place(latitude, longitude).is_err());
        }
    }

    #[test]
    fn a_label_is_one_line_of_a_sane_length() {
        let element = Element::new(1, "Button", " Sign\n in ", [0.0; 4]);
        assert_eq!(element.label, "Sign in");
        let long = Element::new(1, "Text", &"é".repeat(400), [0.0; 4]);
        assert_eq!(long.label.chars().count(), LONGEST_LABEL + 1);
    }
}
