//! One type for every device, whichever tool runs it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// What a device is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceKind {
    IosSimulator,
    AndroidEmulator,
    AndroidPhysical,
}

impl fmt::Display for DeviceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IosSimulator => "an iOS Simulator",
            Self::AndroidEmulator => "an Android emulator",
            Self::AndroidPhysical => "an Android phone",
        })
    }
}

/// Whether a device runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceState {
    Shutdown,
    Booting,
    /// Running. `simctl` already says so while a simulator is still starting its home screen;
    /// [`crate::DeviceHost::attach`] waits for that too.
    Booted,
}

/// Names a device of one machine. It stays the same across boots, and reads back from its
/// [`fmt::Display`] form.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum HostDeviceId {
    /// A simulator's UDID: `ios:<udid>`.
    Simulator(String),
    /// An Android virtual device's name: `avd:<name>`.
    Avd(String),
    /// The `adb` serial of a phone, or of an emulator whose AVD is not known: `adb:<serial>`.
    Adb(String),
}

impl fmt::Display for HostDeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Simulator(udid) => write!(f, "ios:{udid}"),
            Self::Avd(name) => write!(f, "avd:{name}"),
            Self::Adb(serial) => write!(f, "adb:{serial}"),
        }
    }
}

/// The text is not a device id.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0:?} is not a device id")]
pub struct InvalidId(pub String);

impl FromStr for HostDeviceId {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, InvalidId> {
        match text.split_once(':') {
            Some((_, "")) | None => Err(InvalidId(text.to_owned())),
            Some(("ios", udid)) => Ok(Self::Simulator(udid.to_owned())),
            Some(("avd", name)) => Ok(Self::Avd(name.to_owned())),
            Some(("adb", serial)) => Ok(Self::Adb(serial.to_owned())),
            Some(_) => Err(InvalidId(text.to_owned())),
        }
    }
}

impl From<HostDeviceId> for String {
    fn from(id: HostDeviceId) -> Self {
        id.to_string()
    }
}

impl TryFrom<String> for HostDeviceId {
    type Error = InvalidId;

    fn try_from(text: String) -> Result<Self, InvalidId> {
        text.parse()
    }
}

/// Names a device of any machine: `ios:<udid>` on this one, `ssh://<machine>/ios:<udid>` on another.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeviceId {
    /// The machine as [`ot_ssh::Target::display`] writes it; none for this one.
    pub machine: Option<String>,
    pub device: HostDeviceId,
}

impl From<HostDeviceId> for DeviceId {
    fn from(device: HostDeviceId) -> Self {
        Self {
            machine: None,
            device,
        }
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(machine) = &self.machine {
            write!(f, "{}{machine}/", ot_ssh::SCHEME)?;
        }
        self.device.fmt(f)
    }
}

impl FromStr for DeviceId {
    type Err = InvalidId;

    fn from_str(text: &str) -> Result<Self, InvalidId> {
        let Some(rest) = text.strip_prefix(ot_ssh::SCHEME) else {
            return text.parse().map(|device: HostDeviceId| device.into());
        };
        let invalid = || InvalidId(text.to_owned());
        let (machine, device) = rest.split_once('/').ok_or_else(invalid)?;
        let machine = ot_ssh::Target::parse(machine).map_err(|_| invalid())?;
        Ok(Self {
            machine: Some(machine.display()),
            device: device.parse().map_err(|_| invalid())?,
        })
    }
}

/// A simulator, an emulator or a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDevice {
    pub id: HostDeviceId,
    /// The machine it is on; none for this one.
    pub machine: Option<String>,
    /// Its machine cannot be reached: this is how it was seen last, and `problem` says why.
    pub offline: bool,
    pub name: String,
    pub kind: DeviceKind,
    /// The version of iOS or Android, e.g. "27.3" or "16"; none when it is not known.
    pub os_version: Option<String>,
    pub state: DeviceState,
    /// Whether it folds; none when it is not known.
    pub foldable: Option<bool>,
    /// What `adb -s` takes, while an Android device is connected.
    pub serial: Option<String>,
    /// Why it cannot be used, or why its last start failed, in words for the user.
    pub problem: Option<String>,
}

impl HostDevice {
    /// Its name among the devices of every machine.
    #[must_use]
    pub fn full_id(&self) -> DeviceId {
        DeviceId {
            machine: self.machine.clone(),
            device: self.id.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_on_another_machine_names_it() {
        for text in [
            "ios:CA9E02AB",
            "ssh://studio/avd:Pixel_9",
            "ssh://me@build.example.com:2222/adb:192.168.1.20:5555",
        ] {
            let id: DeviceId = text.parse().expect("an id");
            assert_eq!(id.to_string(), text);
            assert_eq!(id.machine.is_some(), text.starts_with("ssh"));
        }
        for bad in [
            "ssh://studio",
            "ssh://studio/",
            "ssh:///ios:A",
            "ssh://-oProxyCommand=x/ios:A",
            "ssh://a b/ios:A",
        ] {
            assert!(bad.parse::<DeviceId>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_id_reads_back_from_its_text() {
        for id in [
            HostDeviceId::Simulator("CA9E02AB-8C52-4463-8481-9D644EE59071".to_owned()),
            HostDeviceId::Avd("Medium_Phone_API_36.0".to_owned()),
            HostDeviceId::Adb("192.168.1.20:5555".to_owned()),
        ] {
            assert_eq!(id.to_string().parse(), Ok(id));
        }
        for bad in ["", "ios:", "Pixel", "web:1"] {
            assert_eq!(bad.parse::<HostDeviceId>(), Err(InvalidId(bad.to_owned())));
        }
    }
}
