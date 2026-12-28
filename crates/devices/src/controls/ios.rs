//! A simulator's controls: `simctl`, and what the simulator helper says of the app in front.

use serde::{Deserialize, Serialize};

use super::{
    Access, Change, Choice, Control, Element, Inspection, Permission, Setting, Value, cannot,
    choice, id, known, place, push_payload,
};
use crate::device::DeviceKind;
use crate::host::Error;

const KIND: DeviceKind = DeviceKind::IosSimulator;
const VOICE_OVER: &str = "com.apple.VoiceOverTouch";

pub(super) const TEXT_SIZES: &[Choice] = &[
    choice("extra-small", "Extra small"),
    choice("small", "Small"),
    choice("medium", "Medium"),
    choice("large", "Large (default)"),
    choice("extra-large", "Extra large"),
    choice("extra-extra-large", "2× extra large"),
    choice("extra-extra-extra-large", "3× extra large"),
    choice("accessibility-medium", "Accessibility medium"),
    choice("accessibility-large", "Accessibility large"),
    choice("accessibility-extra-large", "Accessibility extra large"),
    choice(
        "accessibility-extra-extra-large",
        "Accessibility 2× extra large",
    ),
    choice(
        "accessibility-extra-extra-extra-large",
        "Accessibility 3× extra large",
    ),
];

/// What `simctl privacy` can change.
const SERVICES: [(&str, &str); 11] = [
    ("calendar", "Calendar"),
    ("contacts", "Contacts"),
    ("location", "Location while in use"),
    ("location-always", "Location always"),
    ("media-library", "Media library"),
    ("microphone", "Microphone"),
    ("motion", "Motion and fitness"),
    ("photos", "Photos"),
    ("photos-add", "Add to photos"),
    ("reminders", "Reminders"),
    ("siri", "Siri"),
];

/// What `simctl ui` is asked, in the order [`controls`] takes the answers.
pub(crate) const ASKED: [&str; 3] = ["appearance", "content_size", "increase_contrast"];

pub(crate) fn ask<'a>(udid: &'a str, option: &'a str) -> [&'a str; 3] {
    ["ui", udid, option]
}

/// Lists what runs on the simulator: the apps, by their process, and VoiceOver.
pub(crate) fn processes(udid: &str) -> [&str; 4] {
    ["spawn", udid, "launchctl", "list"]
}

/// The bundle id of the process, in what [`processes`] printed.
pub(crate) fn app_of(processes: &str, pid: i32) -> Option<String> {
    let label = processes.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next()?.parse() == Ok(pid)).then(|| words.nth(1))?
    })?;
    // `UIKitApplication:com.apple.mobilesafari[6ab0][rb-legacy]`; the Home screen is a plain service.
    let label = label.strip_prefix("UIKitApplication:").unwrap_or(label);
    let app = label.split('[').next().unwrap_or(label);
    id(app).ok().map(str::to_owned)
}

/// Whether VoiceOver runs; none when this iOS does not have it.
fn voice_over(processes: &str) -> Option<bool> {
    processes.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let pid = words.next()?;
        (words.nth(1) == Some(VOICE_OVER)).then(|| pid != "-")
    })
}

/// `answers` are to [`ASKED`], `processes` to [`processes`]; the errors are what `simctl` said.
pub(crate) fn controls(
    answers: [Result<String, String>; 3],
    processes: &Result<String, String>,
    app: Option<&str>,
) -> Vec<Control> {
    let [appearance, content_size, contrast] = answers.map(|answer| match answer {
        Ok(said) if said.trim() == "unsupported" => {
            Err("This iOS version cannot change it from here".to_owned())
        }
        other => other.map(|said| said.trim().to_owned()),
    });
    let needs_app = || match app {
        Some(_) => Ok(Value::Unknown),
        None => Err("No app is in front".to_owned()),
    };
    let one = |setting| {
        let value = match setting {
            Setting::DarkMode => switch(&appearance, "dark", "light"),
            Setting::IncreaseContrast => switch(&contrast, "enabled", "disabled"),
            Setting::TextSize => content_size.clone().map(|said| match said.as_str() {
                "unknown" => Value::Unknown,
                _ => Value::Choice(said),
            }),
            Setting::LayoutBounds => Err(
                "A simulator cannot show layout bounds. Inspect app outlines one element at a time"
                    .to_owned(),
            ),
            Setting::ShowTouches => Err("A simulator cannot show touches".to_owned()),
            Setting::VoiceOver => match processes {
                Ok(processes) => voice_over(processes)
                    .map(Value::On)
                    .ok_or_else(|| "This iOS version's simulator has no VoiceOver".to_owned()),
                Err(said) => Err(said.clone()),
            },
            Setting::Location => Ok(Value::Unknown),
            Setting::Permissions | Setting::Push => needs_app(),
            Setting::Orientation | Setting::Wifi | Setting::MobileData | Setting::AirplaneMode => {
                Err("Only Android has it".to_owned())
            }
        };
        Control {
            setting,
            value,
            choices: setting.choices(KIND),
        }
    };
    Setting::of(KIND).iter().copied().map(one).collect()
}

fn switch(said: &Result<String, String>, on: &str, off: &str) -> Result<Value, String> {
    said.clone().map(|said| match said {
        said if said == on => Value::On(true),
        said if said == off => Value::On(false),
        _ => Value::Unknown,
    })
}

/// What can be asked of `simctl privacy`, which does not say how it stands.
pub(crate) fn permissions() -> Vec<Permission> {
    let permission = |(id, label): (&str, &str)| Permission {
        id: id.to_owned(),
        label: label.to_owned(),
        granted: None,
        fixed: false,
    };
    SERVICES.into_iter().map(permission).collect()
}

/// The `simctl` commands that make a change, to run one after another. `payload` is a file with a
/// push's payload.
pub(crate) fn change(
    udid: &str,
    change: &Change,
    payload: &str,
) -> Result<Vec<Vec<String>>, Error> {
    let line = |words: &[&str]| words.iter().map(|&word| word.to_owned()).collect();
    let one = |words: &[&str]| Ok(vec![line(words)]);
    match change {
        Change::Switch { setting, on } => match (setting, *on) {
            (Setting::DarkMode, true) => one(&["ui", udid, "appearance", "dark"]),
            (Setting::DarkMode, false) => one(&["ui", udid, "appearance", "light"]),
            (Setting::IncreaseContrast, on) => {
                let to = if on { "enabled" } else { "disabled" };
                one(&["ui", udid, "increase_contrast", to])
            }
            (Setting::VoiceOver, on) => {
                let (to, verb) = if on {
                    ("true", "start")
                } else {
                    ("false", "stop")
                };
                let domain = "com.apple.Accessibility";
                let key = "VoiceOverTouchEnabled";
                Ok(vec![
                    line(&["spawn", udid, "defaults", "write", domain, key, "-bool", to]),
                    line(&["spawn", udid, "launchctl", verb, VOICE_OVER]),
                ])
            }
            _ => Err(cannot(*setting, KIND)),
        },
        Change::Choose { setting, choice } => match setting {
            Setting::TextSize => one(&["ui", udid, "content_size", known(*setting, KIND, choice)?]),
            _ => Err(cannot(*setting, KIND)),
        },
        Change::Location {
            latitude,
            longitude,
        } => {
            place(*latitude, *longitude)?;
            one(&["location", udid, "set", &format!("{latitude},{longitude}")])
        }
        Change::ClearLocation => one(&["location", udid, "clear"]),
        Change::Permission {
            app,
            permission,
            access,
        } => {
            let access = match access {
                Access::Grant => "grant",
                Access::Revoke => "revoke",
                Access::Reset => "reset",
            };
            one(&["privacy", udid, access, id(permission)?, id(app)?])
        }
        Change::Push { app, payload: text } => {
            push_payload(text)?;
            one(&["push", udid, id(app)?, payload])
        }
    }
}

/// What `simctl` said when a change failed, for the user.
pub(crate) fn complaint(said: String) -> String {
    if said.contains("Source is not authorized") {
        return "the app may not show notifications yet: open it and allow them first".to_owned();
    }
    said
}

/// What the helper answers to `tree`, as JSON.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Tree {
    pub pid: i32,
    pub width: f64,
    pub height: f64,
    pub elements: Vec<Node>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Node {
    pub depth: usize,
    /// `AXButton`.
    pub role: String,
    pub label: String,
    /// In points: left, top, width, height.
    pub frame: [f64; 4],
}

/// Read the helper's answer to `tree`.
pub(crate) fn inspection(json: &str, processes: &str) -> Result<Inspection, String> {
    let tree: Tree = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let elements = tree.elements.iter().take(super::MOST_ELEMENTS);
    Ok(Inspection {
        app: app_of(processes, tree.pid),
        width: tree.width,
        height: tree.height,
        elements: elements
            .map(|node| {
                let role = node.role.strip_prefix("AX").unwrap_or(&node.role);
                Element::new(node.depth, role, &node.label, node.frame)
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorded from an iPhone 18 Pro with iOS 27.2, but for the lines left out.
    const PROCESSES: &str = "PID\tStatus\tLabel\n\
        1017\t0\tcom.apple.SafariBookmarksSyncAgent\n\
        809\t0\tcom.apple.SpringBoard\n\
        -\t0\tcom.apple.VoiceOverTouch\n\
        1738\t0\tUIKitApplication:com.apple.mobilesafari[6ab0][rb-legacy]\n";

    fn value(controls: &[Control], setting: Setting) -> &Result<Value, String> {
        let control = controls.iter().find(|control| control.setting == setting);
        &control.expect("offered").value
    }

    #[test]
    fn the_app_in_front_is_found_by_its_process() {
        let app = |pid| app_of(PROCESSES, pid);
        assert_eq!(app(1738).as_deref(), Some("com.apple.mobilesafari"));
        assert_eq!(app(809).as_deref(), Some("com.apple.SpringBoard"));
        assert_eq!(app(1), None);
    }

    #[test]
    fn what_simctl_says_becomes_controls() {
        let said = |text: &str| Ok(format!("{text}\n"));
        let answers = [said("dark"), said("extra-large"), said("unsupported")];
        let read = controls(answers, &Ok(PROCESSES.to_owned()), Some("com.example.app"));
        assert_eq!(value(&read, Setting::DarkMode), &Ok(Value::On(true)));
        let size = Value::Choice("extra-large".to_owned());
        assert_eq!(value(&read, Setting::TextSize), &Ok(size));
        assert!(value(&read, Setting::IncreaseContrast).is_err());
        assert!(value(&read, Setting::LayoutBounds).is_err());
        assert_eq!(value(&read, Setting::VoiceOver), &Ok(Value::On(false)));
        assert_eq!(value(&read, Setting::Push), &Ok(Value::Unknown));

        // No VoiceOver in the list, and nothing in front.
        let answers = [said("light"), said("unknown"), said("enabled")];
        let read = controls(answers, &Ok(String::new()), None);
        assert_eq!(value(&read, Setting::TextSize), &Ok(Value::Unknown));
        assert_eq!(
            value(&read, Setting::IncreaseContrast),
            &Ok(Value::On(true))
        );
        assert!(value(&read, Setting::VoiceOver).is_err());
        assert!(value(&read, Setting::Permissions).is_err());
    }

    #[test]
    fn a_push_the_app_may_not_show_says_what_to_do() {
        let said = "Underlying error (domain=UNErrorDomain, code=2003): / Repository could not save \
                    notification. Source is not authorized.";
        assert!(complaint(said.to_owned()).contains("allow them first"));
        assert_eq!(complaint("other".to_owned()), "other");
    }

    #[test]
    fn a_tree_is_read_with_its_app() {
        let json = r#"{"pid":1738,"width":402,"height":874,"elements":[
            {"depth":0,"role":"AXApplication","label":"Safari","frame":[0,0,402,874]},
            {"depth":1,"role":"AXButton","label":"Back","frame":[34,792,48,48]}]}"#;
        let read = inspection(json, PROCESSES).expect("reads");
        assert_eq!(read.app.as_deref(), Some("com.apple.mobilesafari"));
        assert_eq!((read.width, read.height), (402.0, 874.0));
        let back = Element::new(1, "Button", "Back", [34.0, 792.0, 48.0, 48.0]);
        assert_eq!(read.elements[1], back);
    }
}
