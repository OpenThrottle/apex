//! An Android device's controls: `adb shell`, and `adb emu` for what only an emulator does.

use super::{
    Access, Change, Choice, Control, Element, Inspection, Permission, Setting, Value, cannot,
    choice, id, known, place,
};
use crate::device::DeviceKind;
use crate::host::Error;

pub(super) const TEXT_SIZES: &[Choice] = &[
    choice("0.85", "Small"),
    choice("1.0", "Default"),
    choice("1.15", "Large"),
    choice("1.3", "Larger"),
    choice("1.5", "150%"),
    choice("1.8", "180%"),
    choice("2.0", "200%"),
];

/// Which way up a device is by nature differs, so these say how it is held, not "portrait".
pub(super) const ORIENTATIONS: &[Choice] = &[
    choice("auto", "Auto-rotate"),
    choice("0", "Locked upright"),
    choice("1", "Locked, turned left"),
    choice("2", "Locked upside down"),
    choice("3", "Locked, turned right"),
];

/// Prints what [`State::parse`] reads: an answer each, with a line of `@` after it.
pub(crate) const READ: &str = "cmd uimode night 2>/dev/null; echo @; \
    settings get system font_scale; echo @; \
    getprop debug.layout; echo @; \
    settings get system show_touches; echo @; \
    settings get system accelerometer_rotation; echo @; \
    settings get system user_rotation; echo @; \
    settings get global wifi_on; echo @; \
    settings get global mobile_data; echo @; \
    pm has-feature android.hardware.telephony; echo @; \
    cmd connectivity airplane-mode 2>/dev/null; echo @; \
    dumpsys activity activities 2>/dev/null | grep -E 'topResumedActivity|mResumedActivity'; echo @";

/// What [`READ`] printed.
#[derive(Debug, Default)]
pub(crate) struct State {
    night: String,
    font_scale: String,
    layout: String,
    touches: String,
    auto_rotate: String,
    rotation: String,
    wifi: String,
    mobile_data: String,
    telephony: String,
    airplane: String,
    /// The package of the app in front.
    pub app: Option<String>,
}

impl State {
    pub(crate) fn parse(text: &str) -> Self {
        let mut answers = text
            .replace('\r', "")
            .split("@\n")
            .map(|answer| answer.trim().to_owned())
            .collect::<Vec<_>>()
            .into_iter();
        let mut next = || answers.next().unwrap_or_default();
        Self {
            night: next(),
            font_scale: next(),
            layout: next(),
            touches: next(),
            auto_rotate: next(),
            rotation: next(),
            wifi: next(),
            mobile_data: next(),
            telephony: next(),
            airplane: next(),
            app: package(&next()),
        }
    }

    /// `wireless` is a device whose `adb` connection its own network carries.
    pub(crate) fn controls(&self, kind: DeviceKind, wireless: bool) -> Vec<Control> {
        let network = |value: Result<Value, String>| {
            if wireless {
                let why = "It is connected over Wi-Fi: changing its network would cut it off";
                return Err(why.to_owned());
            }
            value
        };
        let too_old = || Err("This Android version cannot change it from here".to_owned());
        let one = |setting| {
            let value = match setting {
                Setting::DarkMode => match self.night.rsplit(": ").next() {
                    Some("yes") => Ok(Value::On(true)),
                    Some("no") => Ok(Value::On(false)),
                    // By the time of day.
                    Some("auto" | "custom_schedule" | "custom_bedtime") => Ok(Value::Unknown),
                    _ => too_old(),
                },
                Setting::TextSize => Ok(Value::Choice(self.text_size())),
                Setting::LayoutBounds => Ok(Value::On(self.layout == "true")),
                Setting::ShowTouches => Ok(Value::On(self.touches == "1")),
                Setting::Location if kind == DeviceKind::AndroidEmulator => Ok(Value::Unknown),
                Setting::Location => {
                    Err("Only an emulator's location can be set, not a phone's".to_owned())
                }
                Setting::Permissions => match self.app {
                    Some(_) => Ok(Value::Unknown),
                    None => Err("No app is in front".to_owned()),
                },
                Setting::Orientation => Ok(Value::Choice(if self.auto_rotate == "1" {
                    "auto".to_owned()
                } else {
                    match self.rotation.as_str() {
                        "" | "null" => "0".to_owned(),
                        turned => turned.to_owned(),
                    }
                })),
                // 2 is Wi-Fi switched on again in airplane mode.
                Setting::Wifi => network(Ok(Value::On(matches!(self.wifi.as_str(), "1" | "2")))),
                Setting::MobileData if self.telephony == "false" => {
                    Err("The device has no mobile network".to_owned())
                }
                Setting::MobileData => network(Ok(Value::On(self.mobile_data == "1"))),
                Setting::AirplaneMode => network(match self.airplane.as_str() {
                    "enabled" => Ok(Value::On(true)),
                    "disabled" => Ok(Value::On(false)),
                    _ => too_old(),
                }),
                Setting::IncreaseContrast | Setting::VoiceOver | Setting::Push => {
                    Err("Only a simulator has it".to_owned())
                }
            };
            Control {
                setting,
                value,
                choices: setting.choices(kind),
            }
        };
        Setting::of(kind).iter().copied().map(one).collect()
    }

    /// The choice the font scale is, or the scale itself when it is none of them.
    fn text_size(&self) -> String {
        // `null` until it is set for the first time.
        let scale = self.font_scale.parse::<f64>().unwrap_or(1.0);
        let same = |choice: &&Choice| {
            let known = choice.id.parse::<f64>();
            known.is_ok_and(|known| (known - scale).abs() < 0.005)
        };
        let known = TEXT_SIZES.iter().find(same);
        known.map_or_else(|| self.font_scale.clone(), |choice| choice.id.to_owned())
    }
}

/// The package in a line such as
/// `topResumedActivity=ActivityRecord{31020195 u0 com.android.settings/.Settings t13}`.
fn package(activities: &str) -> Option<String> {
    let mut words = activities.split_whitespace();
    let package = words.find_map(|word| Some(word.split_once('/')?.0))?;
    id(package).ok().map(str::to_owned)
}

/// Prints what [`permissions`] reads. `app` is from [`State::app`].
pub(crate) fn describe(app: &str) -> String {
    format!("dumpsys package {app}")
}

/// The permissions the app has to ask the user for, from its `dumpsys package`.
pub(crate) fn permissions(dump: &str) -> Vec<Permission> {
    let mut permissions = Vec::new();
    let lines = dump
        .lines()
        .skip_while(|line| line.trim() != "runtime permissions:")
        .skip(1);
    // Another user's list may follow, or another package's.
    for line in lines.take_while(|line| line.contains(": granted=")) {
        let Some((name, state)) = line.trim().split_once(": granted=") else {
            continue;
        };
        if id(name).is_err() {
            continue;
        }
        permissions.push(Permission {
            id: name.to_owned(),
            label: words(name.rsplit('.').next().unwrap_or(name)),
            granted: Some(state.starts_with("true")),
            fixed: state.contains("SYSTEM_FIXED") || state.contains("POLICY_FIXED"),
        });
    }
    permissions.sort_by(|a, b| a.label.cmp(&b.label));
    permissions
}

/// "Read media images" for `READ_MEDIA_IMAGES`.
fn words(name: &str) -> String {
    let lower = name.to_lowercase().replace('_', " ");
    let mut letters = lower.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// The arguments of `adb -s <serial>` that make a change.
pub(crate) fn change(kind: DeviceKind, change: &Change) -> Result<Vec<String>, Error> {
    let shell = |script: String| Ok(vec!["shell".to_owned(), script]);
    match change {
        Change::Switch { setting, on } => {
            let (digit, word) = if *on { (1, "enable") } else { (0, "disable") };
            shell(match setting {
                Setting::DarkMode => {
                    format!("cmd uimode night {}", if *on { "yes" } else { "no" })
                }
                // Apps read it when they are told that a property changed: `SYSPROPS_TRANSACTION`.
                Setting::LayoutBounds => format!(
                    "setprop debug.layout {on} && service call activity 1599295570 >/dev/null"
                ),
                Setting::ShowTouches => format!("settings put system show_touches {digit}"),
                Setting::Wifi => format!("svc wifi {word}"),
                Setting::MobileData => format!("svc data {word}"),
                Setting::AirplaneMode => format!("cmd connectivity airplane-mode {word}"),
                _ => return Err(cannot(*setting, kind)),
            })
        }
        Change::Choose { setting, choice } => {
            let choice = known(*setting, kind, choice)?;
            shell(match (setting, choice) {
                (Setting::TextSize, scale) => format!("settings put system font_scale {scale}"),
                (Setting::Orientation, "auto") => {
                    "settings put system accelerometer_rotation 1".to_owned()
                }
                (Setting::Orientation, turned) => format!(
                    "settings put system accelerometer_rotation 0 && \
                     settings put system user_rotation {turned}"
                ),
                _ => return Err(cannot(*setting, kind)),
            })
        }
        Change::Location {
            latitude,
            longitude,
        } if kind == DeviceKind::AndroidEmulator => {
            place(*latitude, *longitude)?;
            // The console takes the longitude first.
            let place = [longitude.to_string(), latitude.to_string()];
            let mut words = ["emu", "geo", "fix"].map(str::to_owned).to_vec();
            words.extend(place);
            Ok(words)
        }
        Change::Location { .. } | Change::ClearLocation => Err(cannot(Setting::Location, kind)),
        Change::Permission {
            app,
            permission,
            access,
        } => {
            let (app, permission) = (id(app)?, id(permission)?);
            shell(match access {
                Access::Grant => format!("pm grant {app} {permission}"),
                Access::Revoke => format!("pm revoke {app} {permission}"),
                // Without the flags the app may ask again.
                Access::Reset => format!(
                    "pm revoke {app} {permission} && \
                     pm clear-permission-flags {app} {permission} user-set user-fixed"
                ),
            })
        }
        Change::Push { .. } => Err(cannot(Setting::Push, kind)),
    }
}

/// What `adb shell` said when a change failed: the exception's message, not its stack.
pub(crate) fn complaint(said: &str) -> Option<String> {
    let thrown = said.lines().find(|line| line.contains("Exception: "))?;
    let (_, message) = thrown.split_once("Exception: ")?;
    Some(message.trim().to_owned())
}

/// Prints what [`inspection`] reads: the size of the screen, then the tree or why there is none.
pub(crate) const INSPECT: &str = "wm size; f=/data/local/tmp/ot-window-$$.xml; \
    said=$(uiautomator dump $f 2>&1); cat $f 2>/dev/null || echo \"$said\"; rm -f $f";

/// Read what [`INSPECT`] printed.
pub(crate) fn inspection(text: &str) -> Result<Inspection, String> {
    let (before, tree) = text
        .split_once("<hierarchy")
        .ok_or_else(|| crate::run::last_lines(text, 1))?;
    // "Physical size: 1080x2400", then perhaps "Override size: …".
    let size = before
        .lines()
        .filter_map(|line| line.split_once("size: ")?.1.trim().split_once('x'))
        .filter_map(|(w, h)| Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?)))
        .next_back()
        .ok_or("Android did not say how large its screen is")?;
    let mut tags = tree.split('<');
    // `wm` gives the size of the screen when it is not turned.
    let turned = tags
        .next()
        .and_then(|root| attribute(root, "rotation"))
        .is_some_and(|rotation| matches!(rotation.as_str(), "1" | "3"));
    let (width, height) = if turned { (size.1, size.0) } else { size };
    let (mut elements, mut depth, mut app) = (Vec::new(), 0_usize, None);
    for tag in tags {
        if tag.starts_with("/node") {
            depth = depth.saturating_sub(1);
            continue;
        }
        let Some(node) = tag.strip_prefix("node ") else {
            continue;
        };
        let get = |name| attribute(node, name).unwrap_or_default();
        if app.is_none() {
            app = id(&get("package")).ok().map(str::to_owned);
        }
        if let Some(frame) = bounds(&get("bounds"))
            && elements.len() < super::MOST_ELEMENTS
        {
            let class = get("class");
            let resource = get("resource-id");
            let label = [get("text"), get("content-desc")]
                .into_iter()
                .find(|label| !label.trim().is_empty())
                .unwrap_or_else(|| resource.rsplit('/').next().unwrap_or_default().to_owned());
            let role = class.rsplit('.').next().unwrap_or(&class);
            elements.push(Element::new(depth, role, &label, frame));
        }
        if !node.trim_end().ends_with("/>") {
            depth += 1;
        }
    }
    Ok(Inspection {
        app,
        width,
        height,
        elements,
    })
}

/// The value of an attribute in a tag. `uiautomator` writes them all as `name="value"`, with `<`, `"` and `&`
/// in a value escaped.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = format!(" {name}=\"");
    let value = &tag[tag.find(&start).or_else(|| {
        // The first one, whose space was cut off with the tag's name.
        tag.starts_with(&start[1..]).then_some(0)
    })?..];
    let value = value.split('"').nth(1)?;
    Some(unescape(value))
}

fn unescape(text: &str) -> String {
    let mut parts = text.split('&');
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let Some((entity, rest)) = part.split_once(';') else {
            plain.push('&');
            plain.push_str(part);
            continue;
        };
        let number = || match entity.strip_prefix("#x") {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => entity.strip_prefix('#')?.parse().ok(),
        };
        let letter = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => number().and_then(char::from_u32),
        };
        plain.extend(letter);
        plain.push_str(rest);
    }
    plain
}

/// The frame in `[0,136][1080,2400]`: the left top corner, then the right bottom one.
fn bounds(text: &str) -> Option<[f64; 4]> {
    let numbers: Vec<f64> = text
        .split(['[', ']', ','])
        .filter(|part| !part.is_empty())
        .map_while(|part| part.parse().ok())
        .collect();
    let [left, top, right, bottom] = numbers[..] else {
        return None;
    };
    Some([left, top, right - left, bottom - top])
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMULATOR: DeviceKind = DeviceKind::AndroidEmulator;
    const PHONE: DeviceKind = DeviceKind::AndroidPhysical;

    /// Recorded from an Android 16 emulator.
    const STATE: &str = "Night mode: no\n@\n1.3\n@\n\n@\nnull\n@\n1\n@\n0\n@\n1\n@\n1\n@\ntrue\n@\ndisabled\n@\n    \
        topResumedActivity=ActivityRecord{31020195 u0 com.google.android.settings.intelligence/.modules.search.SearchActivity t13}\n@\n";

    fn value(
        state: &State,
        kind: DeviceKind,
        wireless: bool,
        setting: Setting,
    ) -> Result<Value, String> {
        let controls = state.controls(kind, wireless).into_iter();
        let mut found = controls.filter(|control| control.setting == setting);
        found.next().expect("offered").value
    }

    #[test]
    fn a_recorded_state_becomes_controls() {
        let state = State::parse(STATE);
        assert_eq!(
            state.app.as_deref(),
            Some("com.google.android.settings.intelligence")
        );
        let of = |setting| value(&state, EMULATOR, false, setting);
        assert_eq!(of(Setting::DarkMode), Ok(Value::On(false)));
        assert_eq!(of(Setting::TextSize), Ok(Value::Choice("1.3".to_owned())));
        assert_eq!(of(Setting::LayoutBounds), Ok(Value::On(false)));
        assert_eq!(of(Setting::ShowTouches), Ok(Value::On(false)));
        assert_eq!(
            of(Setting::Orientation),
            Ok(Value::Choice("auto".to_owned()))
        );
        assert_eq!(of(Setting::Wifi), Ok(Value::On(true)));
        assert_eq!(of(Setting::MobileData), Ok(Value::On(true)));
        assert_eq!(of(Setting::AirplaneMode), Ok(Value::On(false)));
        assert_eq!(of(Setting::Location), Ok(Value::Unknown));
        assert_eq!(of(Setting::Permissions), Ok(Value::Unknown));
    }

    #[test]
    fn what_a_device_cannot_do_has_a_reason() {
        let state = State::parse(STATE);
        assert!(value(&state, PHONE, false, Setting::Location).is_err());
        for setting in [Setting::Wifi, Setting::MobileData, Setting::AirplaneMode] {
            assert!(value(&state, PHONE, false, setting).is_ok());
            assert!(value(&state, PHONE, true, setting).is_err());
        }
        // An old tablet with nothing in front.
        let state =
            State::parse("@\nnull\n@\n\n@\n0\n@\n0\n@\nnull\n@\n0\n@\nnull\n@\nfalse\n@\n@\n@\n");
        let of = |setting| value(&state, PHONE, false, setting);
        assert!(of(Setting::DarkMode).is_err());
        assert!(of(Setting::AirplaneMode).is_err());
        assert!(of(Setting::MobileData).is_err());
        assert!(of(Setting::Permissions).is_err());
        assert_eq!(of(Setting::TextSize), Ok(Value::Choice("1.0".to_owned())));
        assert_eq!(of(Setting::Orientation), Ok(Value::Choice("0".to_owned())));
    }

    #[test]
    fn runtime_permissions_are_read_from_a_dump() {
        let dump = "    install permissions:\n      android.permission.INTERNET: granted=true\n    \
            User 0: ceDataInode=1\n      runtime permissions:\n        \
            android.permission.READ_CONTACTS: granted=true, flags=[ USER_SET]\n        \
            android.permission.CAMERA: granted=false, flags=[ SYSTEM_FIXED|GRANTED_BY_DEFAULT]\n      \
            disabledComponents:\n        com.example.x\n";
        let read = permissions(dump);
        let seen: Vec<_> = read
            .iter()
            .map(|p| (p.id.as_str(), p.label.as_str(), p.granted, p.fixed))
            .collect();
        assert_eq!(
            seen,
            [
                ("android.permission.CAMERA", "Camera", Some(false), true),
                (
                    "android.permission.READ_CONTACTS",
                    "Read contacts",
                    Some(true),
                    false
                ),
            ]
        );
        assert!(permissions("Unable to find package: x\n").is_empty());
    }

    #[test]
    fn a_tree_is_read_with_the_screen_as_it_is_turned() {
        let text = concat!(
            "Physical size: 1080x2400\nOverride size: 720x1600\n<?xml version='1.0' ?>",
            r#"<hierarchy rotation="1"><node index="0" text="" resource-id="" "#,
            r#"class="android.widget.FrameLayout" package="com.example" content-desc="" bounds="[0,0][1600,720]">"#,
            r#"<node index="0" text="A &lt;b&gt; &amp; &quot;c&quot; &#233;" class="android.widget.Button" package="com.example" content-desc="x" bounds="[10,20][110,60]" />"#,
            r#"<node index="1" text="" resource-id="com.example:id/icon" class="android.view.View" content-desc="" bounds="[0,0][5,5]" />"#,
            "</node></hierarchy>",
        );
        let read = inspection(text).expect("reads");
        assert_eq!(read.app.as_deref(), Some("com.example"));
        assert_eq!((read.width, read.height), (1600.0, 720.0));
        assert_eq!(
            read.elements,
            [
                Element::new(0, "FrameLayout", "", [0.0, 0.0, 1600.0, 720.0]),
                Element::new(1, "Button", "A <b> & \"c\" é", [10.0, 20.0, 100.0, 40.0]),
                Element::new(1, "View", "icon", [0.0, 0.0, 5.0, 5.0]),
            ]
        );
        let failed = "Physical size: 1080x2400\nERROR: could not get idle state.\n";
        assert_eq!(
            inspection(failed),
            Err("ERROR: could not get idle state.".to_owned())
        );
    }

    #[test]
    fn a_java_exception_is_cut_down_to_its_message() {
        let said = "\nException occurred while executing 'grant':\n\
                    java.lang.SecurityException: Permission X is not changeable\n\tat com.android.server\n";
        assert_eq!(
            complaint(said).as_deref(),
            Some("Permission X is not changeable")
        );
        assert_eq!(complaint("Failure [package not found]"), None);
    }
}
