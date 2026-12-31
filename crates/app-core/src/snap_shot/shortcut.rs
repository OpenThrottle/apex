//! What starts a capture: both keys of one modifier, or a chord. Its text form, what the prefs
//! file keeps, is `both-shift` or a chord as an action's (`cmd+alt+s`).

use std::fmt;
use std::str::FromStr;

use ot_client::domain::{ActionShortcut, RESERVED_SHORTCUTS};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::actions::shortcut::key_label;

/// A modifier with a left and a right key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnapShotModifier {
    Shift,
    Command,
    Control,
    Option,
}

impl SnapShotModifier {
    /// Every modifier, in the order a picker lists them.
    pub const ALL: [Self; 4] = [Self::Shift, Self::Command, Self::Control, Self::Option];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Shift => "Shift",
            Self::Command => "Command",
            Self::Control => "Control",
            Self::Option => "Option",
        }
    }

    const fn stored(self) -> &'static str {
        match self {
            Self::Shift => "both-shift",
            Self::Command => "both-command",
            Self::Control => "both-control",
            Self::Option => "both-option",
        }
    }
}

/// The shortcut that captures the window in front.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SnapShotShortcut {
    /// The left and the right key of one modifier, together.
    Pair(SnapShotModifier),
    Chord(SnapShotChord),
}

impl Default for SnapShotShortcut {
    fn default() -> Self {
        Self::Pair(SnapShotModifier::Shift)
    }
}

/// At least one modifier and a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[allow(clippy::struct_excessive_bools)] // One per modifier.
pub struct SnapShotChord {
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
    /// As [`ActionShortcut::key`] names it.
    key: String,
}

impl SnapShotChord {
    #[must_use]
    pub const fn command(&self) -> bool {
        self.command
    }

    #[must_use]
    pub const fn control(&self) -> bool {
        self.control
    }

    #[must_use]
    pub const fn option(&self) -> bool {
        self.option
    }

    #[must_use]
    pub const fn shift(&self) -> bool {
        self.shift
    }

    /// The key: a letter or digit, `f1` to `f20`, or a name such as `space` or `bracketleft`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

/// A text that is no shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapShotShortcutError {
    NoModifier,
    ModifierTwice,
    KeyCount,
    UnknownKey(String),
}

impl fmt::Display for SnapShotShortcutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoModifier => f.write_str("A shortcut needs at least one of ⌘, ⌃, ⌥ or ⇧."),
            Self::ModifierTwice => f.write_str("A shortcut names a modifier twice."),
            Self::KeyCount => f.write_str("A shortcut needs exactly one key."),
            Self::UnknownKey(key) => write!(f, "{key:?} is no key a shortcut can have."),
        }
    }
}

impl std::error::Error for SnapShotShortcutError {}

impl FromStr for SnapShotShortcut {
    type Err = SnapShotShortcutError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim().to_ascii_lowercase();
        if let Some(pair) = SnapShotModifier::ALL
            .into_iter()
            .find(|modifier| modifier.stored() == text)
        {
            return Ok(Self::Pair(pair));
        }
        let mut chord = SnapShotChord {
            command: false,
            control: false,
            option: false,
            shift: false,
            key: String::new(),
        };
        for part in text.split('+').map(str::trim) {
            let flag = match part {
                "cmd" | "command" => &mut chord.command,
                "ctrl" | "control" => &mut chord.control,
                "alt" | "option" | "opt" => &mut chord.option,
                "shift" => &mut chord.shift,
                "" => return Err(SnapShotShortcutError::KeyCount),
                key => {
                    if !chord.key.is_empty() {
                        return Err(SnapShotShortcutError::KeyCount);
                    }
                    // The keys are an action shortcut's, so both read and print them alike.
                    if ActionShortcut::from_stored(&format!("cmd+{key}")).is_err() {
                        return Err(SnapShotShortcutError::UnknownKey(key.to_owned()));
                    }
                    key.clone_into(&mut chord.key);
                    continue;
                }
            };
            if std::mem::replace(flag, true) {
                return Err(SnapShotShortcutError::ModifierTwice);
            }
        }
        if chord.key.is_empty() {
            return Err(SnapShotShortcutError::KeyCount);
        }
        if !(chord.command || chord.control || chord.option || chord.shift) {
            return Err(SnapShotShortcutError::NoModifier);
        }
        Ok(Self::Chord(chord))
    }
}

/// The text form: modifiers in the order `cmd`, `ctrl`, `alt`, `shift`, as an action's shortcut.
impl fmt::Display for SnapShotShortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let chord = match self {
            Self::Pair(modifier) => return f.write_str(modifier.stored()),
            Self::Chord(chord) => chord,
        };
        for (held, name) in [
            (chord.command, "cmd+"),
            (chord.control, "ctrl+"),
            (chord.option, "alt+"),
            (chord.shift, "shift+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        f.write_str(&chord.key)
    }
}

impl Serialize for SnapShotShortcut {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Read a stored shortcut; one that cannot be read, or is refused now, is the default.
pub(super) fn stored_or_default<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<SnapShotShortcut, D::Error> {
    let stored = String::deserialize(deserializer)?;
    Ok(stored
        .parse::<SnapShotShortcut>()
        .ok()
        .filter(|shortcut| !matches!(shortcut.check(), ShortcutCheck::Refused(_)))
        .unwrap_or_default())
}

/// Whether a shortcut gets in the way of something, with why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShortcutCheck {
    Fine,
    /// It can be used, but something else loses it.
    Warned(String),
    /// It cannot be used.
    Refused(String),
}

/// Chords every app or the system answers, with what each does. A global shortcut would take them
/// away everywhere.
const COMMON: &[(&str, &str)] = &[
    ("cmd+c", "Copy"),
    ("cmd+v", "Paste"),
    ("cmd+alt+shift+v", "Paste and Match Style"),
    ("cmd+x", "Cut"),
    ("cmd+z", "Undo"),
    ("cmd+shift+z", "Redo"),
    ("cmd+a", "Select All"),
    ("cmd+s", "Save"),
    ("cmd+shift+s", "Save As"),
    ("cmd+n", "New"),
    ("cmd+o", "Open"),
    ("cmd+p", "Print"),
    ("cmd+f", "Find"),
    ("cmd+t", "New Tab"),
    ("cmd+w", "Close"),
    ("cmd+q", "Quit"),
    ("cmd+h", "Hide"),
    ("cmd+alt+h", "Hide Others"),
    ("cmd+m", "Minimize"),
    ("cmd+comma", "Settings"),
    ("cmd+left", "moving to the start of the line"),
    ("cmd+right", "moving to the end of the line"),
    ("cmd+up", "moving to the top"),
    ("cmd+down", "moving to the bottom"),
    ("cmd+tab", "switching apps"),
    ("cmd+shift+tab", "switching apps"),
    ("cmd+backquote", "switching windows"),
    ("cmd+space", "Spotlight"),
    ("cmd+ctrl+f", "Full Screen"),
    ("cmd+ctrl+q", "Lock Screen"),
    ("cmd+shift+q", "Log Out"),
    ("cmd+alt+escape", "Force Quit"),
    ("cmd+shift+3", "the system's screenshots"),
    ("cmd+shift+4", "the system's screenshots"),
    ("cmd+shift+5", "the system's screenshots"),
];

/// OpenThrottle's own chords that [`RESERVED_SHORTCUTS`] leaves out, as an action may have them or
/// could not be given them anyway. Kept with `ot_ui`'s shortcuts module and the app's menu.
const OWN: &[&str] = &[
    "cmd+enter",
    "cmd+l",
    "cmd+1",
    "cmd+2",
    "cmd+3",
    "cmd+4",
    "cmd+5",
    "cmd+6",
    "cmd+7",
    "cmd+8",
    "cmd+9",
    "cmd+shift+c",
    "cmd+shift+n",
    "cmd+shift+p",
    "ctrl+tab",
    "ctrl+shift+tab",
    "ctrl+shift+backquote",
];

impl SnapShotShortcut {
    /// As the settings show it: "Both Shift keys", or the chord in a menu's symbols (⌃⌥⇧⌘).
    #[must_use]
    pub fn label(&self) -> String {
        let chord = match self {
            Self::Pair(modifier) => return format!("Both {} keys", modifier.name()),
            Self::Chord(chord) => chord,
        };
        let mut label = String::new();
        for (held, symbol) in [
            (chord.control, '⌃'),
            (chord.option, '⌥'),
            (chord.shift, '⇧'),
            (chord.command, '⌘'),
        ] {
            if held {
                label.push(symbol);
            }
        }
        label.push_str(&key_label(&chord.key));
        label
    }

    /// [`Self::label`] inside a sentence: "both Shift keys".
    #[must_use]
    pub fn in_sentence(&self) -> String {
        match self {
            Self::Pair(modifier) => format!("both {} keys", modifier.name()),
            Self::Chord(_) => self.label(),
        }
    }

    /// Whether it can be used, and what it gets in the way of.
    #[must_use]
    pub fn check(&self) -> ShortcutCheck {
        let Self::Chord(chord) = self else {
            return ShortcutCheck::Fine;
        };
        let label = self.label();
        if !(chord.command || chord.control || chord.option) {
            return ShortcutCheck::Refused(format!("{label} is used while typing. Add ⌘, ⌃ or ⌥."));
        }
        let text = self.to_string();
        if let Some((_, what)) = COMMON.iter().find(|(common, _)| *common == text) {
            return ShortcutCheck::Refused(format!("{label} is used for {what}."));
        }
        if RESERVED_SHORTCUTS.contains(&text.as_str()) || OWN.contains(&text.as_str()) {
            return ShortcutCheck::Warned(format!(
                "OpenThrottle uses {label} itself, and will capture a window instead."
            ));
        }
        if !(chord.command || chord.control) {
            return ShortcutCheck::Warned(format!(
                "{label} may type a character, which it no longer will."
            ));
        }
        ShortcutCheck::Fine
    }
}

/// The text form of a key press in the recorder, from its DOM `code` and the modifiers held;
/// `None` for a modifier pressed on its own, which only starts a chord. By `code`, as a global
/// shortcut is the key's place on the keyboard and not what it types. The text may be no shortcut,
/// which [`SnapShotShortcut::from_str`] says.
#[must_use]
#[allow(clippy::fn_params_excessive_bools)] // One per modifier.
pub fn recorded_shortcut(
    code: &str,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> Option<String> {
    let modifier = ["Meta", "Control", "Alt", "Shift", "CapsLock", "Fn", "OS"];
    if code.is_empty() || modifier.iter().any(|name| code.starts_with(name)) {
        return None;
    }
    let key = ["Key", "Digit", "Arrow"]
        .iter()
        .find_map(|prefix| code.strip_prefix(prefix))
        .unwrap_or(code)
        .to_ascii_lowercase();
    let mut text = String::new();
    for (held, name) in [
        (command, "cmd+"),
        (control, "ctrl+"),
        (option, "alt+"),
        (shift, "shift+"),
    ] {
        if held {
            text.push_str(name);
        }
    }
    text.push_str(&key);
    Some(text)
}
