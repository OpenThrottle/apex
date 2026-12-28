//! What can be sent to a device, and each platform's way of saying it.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::device::DeviceKind;
use crate::host::Error;

/// Something to do on a device. Positions are fractions of the frame, from its top-left corner
/// (0, 0) to its bottom-right one (1, 1), so they do not depend on the size a viewer asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Tap {
        x: f64,
        y: f64,
    },
    /// One step of a drag: a finger goes down, moves any number of times, and goes up.
    Touch {
        phase: TouchPhase,
        x: f64,
        y: f64,
    },
    /// Scroll what is at (`x`, `y`): its content moves right by `dx` and down by `dy`, as fractions of
    /// the screen, so a negative `dy` shows what is further down.
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// Type any text into the focused field. Text the device's keyboard has no keys for is put on its
    /// clipboard and pasted, which replaces what was there.
    Text(String),
    /// Press a key and let it go.
    Key {
        key: Key,
        modifiers: Modifiers,
    },
    Button(Button),
    /// Turn the device a quarter. The picture turns when the app on it does.
    Rotate(Rotation),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    /// Counterclockwise.
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Backspace,
    /// Deletes forwards.
    Delete,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// An ASCII letter, digit or space, for a shortcut such as ⌘A. Text goes through [`Input::Text`].
    Char(char),
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// ⌘ on iOS.
    pub meta: bool,
}

/// A button of the device itself, or of Android's navigation bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Home,
    Back,
    /// The apps used last.
    Recents,
    /// Turns the screen off and on.
    Power,
    VolumeUp,
    VolumeDown,
}

impl Button {
    pub const ALL: [Self; 6] = [
        Self::Home,
        Self::Back,
        Self::Recents,
        Self::Power,
        Self::VolumeUp,
        Self::VolumeDown,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Back => "Back",
            Self::Recents => "Recents",
            Self::Power => "Power",
            Self::VolumeUp => "Volume up",
            Self::VolumeDown => "Volume down",
        }
    }

    /// Whether devices of this kind have it.
    #[must_use]
    pub fn works_on(self, kind: DeviceKind) -> bool {
        kind != DeviceKind::IosSimulator || self != Self::Back
    }
}

/// The helper's command for `input` (see [`crate::wire`]), without its number. A tap is a touch down
/// and up, which [`crate::Screen::send`] spaces out.
pub(crate) fn command(kind: DeviceKind, input: &Input) -> Result<String, Error> {
    let ios = kind == DeviceKind::IosSimulator;
    Ok(match input {
        Input::Tap { x, y } => touch(TouchPhase::Down, *x, *y),
        Input::Touch { phase, x, y } => touch(*phase, *x, *y),
        Input::Scroll { x, y, dx, dy } => format!(
            "scroll {:.5} {:.5} {:.5} {:.5}",
            within(*x, 0.0),
            within(*y, 0.0),
            within(*dx, -1.0),
            within(*dy, -1.0)
        ),
        Input::Text(text) => format!("text {}", BASE64.encode(text)),
        Input::Key { key, modifiers } => {
            let (code, bits) = if ios {
                (hid_usage(*key), modifiers.hid())
            } else {
                (android_code(*key), modifiers.android())
            };
            let code = code.ok_or(Error::NoKey(*key))?;
            format!("key {code} {bits}")
        }
        Input::Rotate(Rotation::Left) => "turn left".to_owned(),
        Input::Rotate(Rotation::Right) => "turn right".to_owned(),
        Input::Button(button) => {
            if !button.works_on(kind) {
                return Err(Error::NoButton(button.name(), kind));
            }
            if ios {
                format!("button {}", ios_button(*button))
            } else {
                format!("key {} 0", android_button(*button))
            }
        }
    })
}

pub(crate) fn touch(phase: TouchPhase, x: f64, y: f64) -> String {
    let phase = match phase {
        TouchPhase::Down => "down",
        TouchPhase::Move => "move",
        TouchPhase::Up => "up",
    };
    format!("touch {phase} {:.5} {:.5}", within(x, 0.0), within(y, 0.0))
}

/// `value` between `least` and 1; what is not a number is 0.
fn within(value: f64, least: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(least, 1.0)
    }
}

impl Modifiers {
    /// Bits in the order of the USB HID usages of the left-hand keys, from 0xE0.
    fn hid(self) -> u32 {
        u32::from(self.control)
            | u32::from(self.shift) << 1
            | u32::from(self.alt) << 2
            | u32::from(self.meta) << 3
    }

    /// `KeyEvent.META_*_ON` and `META_*_LEFT_ON`.
    fn android(self) -> u32 {
        [
            (self.shift, 0x41),
            (self.alt, 0x12),
            (self.control, 0x3000),
            (self.meta, 0x3_0000),
        ]
        .into_iter()
        .filter_map(|(held, bits)| held.then_some(bits))
        .sum()
    }
}

/// A key's USB HID usage.
fn hid_usage(key: Key) -> Option<u32> {
    Some(match key {
        Key::Enter => 0x28,
        Key::Escape => 0x29,
        Key::Backspace => 0x2A,
        Key::Tab => 0x2B,
        Key::Home => 0x4A,
        Key::PageUp => 0x4B,
        Key::Delete => 0x4C,
        Key::End => 0x4D,
        Key::PageDown => 0x4E,
        Key::Right => 0x4F,
        Key::Left => 0x50,
        Key::Down => 0x51,
        Key::Up => 0x52,
        Key::Char(c) if c.is_ascii_alphanumeric() || c == ' ' => us_key(c.to_ascii_lowercase())?.0,
        Key::Char(_) => return None,
    })
}

/// The HID usage that types `c` on a US keyboard, and whether with Shift.
pub(crate) fn us_key(c: char) -> Option<(u32, bool)> {
    /// By usage from 0x1E: the key alone, then with Shift.
    const DIGITS: [(char, char); 10] = [
        ('1', '!'),
        ('2', '@'),
        ('3', '#'),
        ('4', '$'),
        ('5', '%'),
        ('6', '^'),
        ('7', '&'),
        ('8', '*'),
        ('9', '('),
        ('0', ')'),
    ];
    const SIGNS: [(u32, char, char); 11] = [
        (0x2D, '-', '_'),
        (0x2E, '=', '+'),
        (0x2F, '[', '{'),
        (0x30, ']', '}'),
        (0x31, '\\', '|'),
        (0x33, ';', ':'),
        (0x34, '\'', '"'),
        (0x35, '`', '~'),
        (0x36, ',', '<'),
        (0x37, '.', '>'),
        (0x38, '/', '?'),
    ];
    match c {
        'a'..='z' => return Some((0x04 + u32::from(c) - u32::from('a'), false)),
        'A'..='Z' => return Some((0x04 + u32::from(c) - u32::from('A'), true)),
        ' ' => return Some((0x2C, false)),
        '\n' => return Some((0x28, false)),
        '\t' => return Some((0x2B, false)),
        _ => {}
    }
    (0x1E..)
        .zip(DIGITS)
        .map(|(usage, (plain, shifted))| (usage, plain, shifted))
        .chain(SIGNS)
        .find_map(|(usage, plain, shifted)| {
            (c == plain || c == shifted).then_some((usage, c == shifted))
        })
}

/// A key's `KeyEvent.KEYCODE_*`.
fn android_code(key: Key) -> Option<u32> {
    Some(match key {
        Key::Up => 19,
        Key::Down => 20,
        Key::Left => 21,
        Key::Right => 22,
        Key::Tab => 61,
        Key::Enter => 66,
        Key::Backspace => 67,
        Key::PageUp => 92,
        Key::PageDown => 93,
        Key::Escape => 111,
        Key::Delete => 112,
        Key::Home => 122,
        Key::End => 123,
        Key::Char(' ') => 62,
        Key::Char(c @ '0'..='9') => 7 + u32::from(c) - u32::from('0'),
        Key::Char(c) if c.is_ascii_alphabetic() => {
            29 + u32::from(c.to_ascii_lowercase()) - u32::from('a')
        }
        Key::Char(_) => return None,
    })
}

fn android_button(button: Button) -> u32 {
    match button {
        Button::Home => 3,
        Button::Back => 4,
        Button::VolumeUp => 24,
        Button::VolumeDown => 25,
        Button::Power => 26,
        Button::Recents => 187,
    }
}

/// The names `simulator/` knows. An iOS Simulator has no Back, so its name is never sent.
fn ios_button(button: Button) -> &'static str {
    match button {
        Button::Home => "home",
        Button::Back => "back",
        Button::Recents => "recents",
        Button::Power => "power",
        Button::VolumeUp => "volume-up",
        Button::VolumeDown => "volume-down",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IOS: DeviceKind = DeviceKind::IosSimulator;
    const PHONE: DeviceKind = DeviceKind::AndroidPhysical;

    #[test]
    fn a_button_a_kind_does_not_have_is_refused_by_name() {
        let err = command(IOS, &Input::Button(Button::Back)).expect_err("no such button");
        assert_eq!(err.to_string(), "an iOS Simulator has no Back button");
        for kind in [IOS, PHONE, DeviceKind::AndroidEmulator] {
            for button in Button::ALL {
                assert_eq!(
                    command(kind, &Input::Button(button)).is_ok(),
                    button.works_on(kind)
                );
            }
        }
    }

    #[test]
    fn buttons_and_keys_are_said_in_the_platforms_codes() {
        let select_all = Input::Key {
            key: Key::Char('A'),
            modifiers: Modifiers {
                meta: true,
                ..Modifiers::default()
            },
        };
        for (kind, input, line) in [
            (IOS, Input::Button(Button::Power), "button power"),
            (PHONE, Input::Button(Button::Power), "key 26 0"),
            (IOS, select_all.clone(), "key 4 8"),
            (PHONE, select_all, "key 29 196608"),
        ] {
            assert_eq!(command(kind, &input).as_deref(), Ok(line));
        }
        let emoji = Input::Key {
            key: Key::Char('é'),
            modifiers: Modifiers::default(),
        };
        for kind in [IOS, PHONE] {
            assert_eq!(command(kind, &emoji), Err(Error::NoKey(Key::Char('é'))));
        }
    }

    #[test]
    fn positions_stay_on_the_screen() {
        let touch = |x, y| {
            let phase = TouchPhase::Move;
            command(IOS, &Input::Touch { phase, x, y }).expect("a command")
        };
        assert_eq!(touch(0.25, 0.5), "touch move 0.25000 0.50000");
        assert_eq!(touch(-3.0, f64::INFINITY), "touch move 0.00000 1.00000");
        assert_eq!(touch(f64::NAN, 2.0), "touch move 0.00000 1.00000");
        let scroll = Input::Scroll {
            x: 0.5,
            y: 0.5,
            dx: 0.0,
            dy: -4.0,
        };
        assert_eq!(
            command(PHONE, &scroll).as_deref(),
            Ok("scroll 0.50000 0.50000 0.00000 -1.00000")
        );
    }

    #[test]
    fn us_keys_cover_printable_ascii() {
        for c in (' '..='~').chain(['\n', '\t']) {
            assert!(us_key(c).is_some(), "{c:?}");
        }
        assert_eq!(us_key('0'), Some((0x27, false)));
        assert_eq!(us_key('?'), Some((0x38, true)));
        assert_eq!(us_key('é'), None);
    }
}
