//! The keyboard on macOS: which modifiers are down and how many keys were typed, from
//! CoreGraphics, and whether a chord is taken, from Carbon.
//!
//! Neither asks for a permission. Input Monitoring guards the events themselves, which say which key
//! was typed; nothing here receives one.

use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::ptr;
use std::sync::OnceLock;
use std::time::Duration;

use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
use ot_app_core::snap_shot::{SnapShotChord, SnapShotModifier, SnapShotShortcut};

use crate::pair::Held;
use crate::watch::Keyboard;

/// The left and the right key of each modifier in the flags' device-dependent bits
/// (`NX_DEVICELSHIFTKEYMASK` and so on, in `IOLLEvent.h`).
const fn device_bits(modifier: SnapShotModifier) -> (u64, u64) {
    match modifier {
        SnapShotModifier::Shift => (0x2, 0x4),
        SnapShotModifier::Command => (0x8, 0x10),
        SnapShotModifier::Control => (0x1, 0x2000),
        SnapShotModifier::Option => (0x20, 0x40),
    }
}

/// The Mac's keyboard.
#[derive(Debug, Default)]
pub(crate) struct MacKeyboard {
    /// A kernel queue to sleep on, made at the first [`Keyboard::tick`].
    queue: OnceLock<Option<OwnedFd>>,
}

impl Keyboard for MacKeyboard {
    fn look(&self, modifier: SnapShotModifier) -> Held {
        // The hardware's own state, so what an app makes up as input is not taken for keys held.
        let state = CGEventSourceStateID::HIDSystemState;
        let flags = CGEventSource::flags_state(state).0;
        let (left, right) = device_bits(modifier);
        Held {
            left: flags & left != 0,
            right: flags & right != 0,
            typed: CGEventSource::counter_for_event_type(state, CGEventType::KeyDown),
        }
    }

    /// Not `thread::sleep`: macOS stretches the timers of an app in the background, where this one
    /// is while it listens (50 ms became 195 ms), and a press would fall between two looks. A
    /// critical timer is kept on time, without keeping the whole app from its nap.
    fn tick(&self, time: Duration) {
        let queue = self.queue.get_or_init(|| {
            // SAFETY: takes nothing, and gives a new descriptor or -1.
            let queue = unsafe { libc::kqueue() };
            // SAFETY: a valid descriptor nothing else owns.
            (queue >= 0).then(|| unsafe { OwnedFd::from_raw_fd(queue) })
        });
        let mut timer = libc::kevent {
            ident: 1,
            filter: libc::EVFILT_TIMER,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: libc::NOTE_CRITICAL,
            data: isize::try_from(time.as_millis()).unwrap_or(isize::MAX),
            udata: ptr::null_mut(),
        };
        let slept = queue.as_ref().is_some_and(|queue| {
            let timer = ptr::from_mut(&mut timer);
            // SAFETY: one event to add and room for one to come back, both `timer`, which the
            // kernel has read before it writes. No time limit.
            unsafe { libc::kevent(queue.as_raw_fd(), timer, 1, timer, 1, ptr::null()) == 1 }
        });
        if !slept {
            std::thread::sleep(time);
        }
    }
}

// Carbon's modifiers (`Events.h`), and `fn`, which the system's list adds to the keys that carry it.
const COMMAND: u32 = 0x100;
const SHIFT: u32 = 0x200;
const OPTION: u32 = 0x800;
const CONTROL: u32 = 0x1000;
const FUNCTION: u32 = 0x2_0000;

/// `kEventHotKeyExclusive` and `eventHotKeyExistsErr` (`CarbonEvents.h`).
const EXCLUSIVE: u32 = 1;
const EXISTS: i32 = -9878;

#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn CopySymbolicHotKeys(list: *mut *const CFArray) -> i32;
    fn GetApplicationEventTarget() -> *mut libc::c_void;
    fn RegisterEventHotKey(
        code: u32,
        modifiers: u32,
        id: HotKeyId,
        target: *mut libc::c_void,
        options: u32,
        out: *mut *mut libc::c_void,
    ) -> i32;
    fn UnregisterEventHotKey(key: *mut libc::c_void) -> i32;
}

/// Why `chord` cannot be the shortcut, in words for the user: macOS or another app has it. Call on
/// the main thread, before registering it: macOS itself accepts a chord it then never reports. One
/// that another app registered without claiming it for itself alone cannot be told from a free
/// one; both apps then get it.
#[must_use]
pub fn chord_taken(chord: &SnapShotChord) -> Option<String> {
    let label = SnapShotShortcut::Chord(chord.clone()).label();
    let Some(key) = Key::of(chord) else {
        return Some(format!("{label} cannot be watched. Choose another."));
    };
    if system_keys().iter().any(|system| key.is(system)) {
        return Some(format!(
            "macOS uses {label}. Choose another, or turn that one off in System Settings › \
             Keyboard › Keyboard Shortcuts."
        ));
    }
    key.claimed()
        .then(|| format!("Another app uses {label}. Choose another."))
}

/// A chord in Carbon's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    code: u32,
    modifiers: u32,
    /// The system counts `fn` as held with this key, whether or not it is.
    function: bool,
}

/// One of the system's own shortcuts that is on: its key code and modifiers.
type SystemKey = (u32, u32);

impl Key {
    fn of(chord: &SnapShotChord) -> Option<Self> {
        let (code, function) = key_code(chord.key())?;
        let modifiers = [
            (chord.command(), COMMAND),
            (chord.shift(), SHIFT),
            (chord.option(), OPTION),
            (chord.control(), CONTROL),
        ]
        .into_iter()
        .filter_map(|(held, bit)| held.then_some(bit))
        .sum();
        Some(Self {
            code,
            modifiers,
            function,
        })
    }

    fn is(self, (code, modifiers): &SystemKey) -> bool {
        let modifiers = if self.function {
            modifiers & !FUNCTION
        } else {
            *modifiers
        };
        self.code == *code && self.modifiers == modifiers
    }

    /// Whether another app claimed it for itself alone. Asking for the same is the one way to know;
    /// it is given back at once.
    fn claimed(self) -> bool {
        let id = HotKeyId {
            signature: u32::from_be_bytes(*b"otss"),
            id: 1,
        };
        let mut key = ptr::null_mut();
        // SAFETY: `key` is written only when this succeeds; the target is the app's own, always
        // valid.
        let status = unsafe {
            RegisterEventHotKey(
                self.code,
                self.modifiers,
                id,
                GetApplicationEventTarget(),
                EXCLUSIVE,
                &raw mut key,
            )
        };
        if status == 0 {
            // SAFETY: just registered, and not used after.
            unsafe { UnregisterEventHotKey(key) };
        }
        status == EXISTS
    }
}

/// The system's shortcuts that are on, as System Settings › Keyboard has them now.
fn system_keys() -> Vec<SystemKey> {
    let mut list = ptr::null();
    // SAFETY: `list` is written with an array the caller owns, or left null.
    let status = unsafe { CopySymbolicHotKeys(&raw mut list) };
    let Some(list) = ptr::NonNull::new(list.cast_mut()).filter(|_| status == 0) else {
        return Vec::new();
    };
    // SAFETY: an array of dictionaries whose keys are strings, owned here. The values are only
    // taken as CFType, and each is checked for its type.
    let list: CFRetained<CFArray<CFDictionary<CFString, CFType>>> =
        unsafe { CFRetained::cast_unchecked(CFRetained::from_raw(list)) };
    // Macros in Carbon's header, not symbols.
    let code = CFString::from_static_str("kHISymbolicHotKeyCode");
    let modifiers = CFString::from_static_str("kHISymbolicHotKeyModifiers");
    let enabled = CFString::from_static_str("kHISymbolicHotKeyEnabled");
    list.iter()
        .filter_map(|entry| {
            let number = |key: &CFString| {
                let number = entry.get(key)?.downcast::<CFNumber>().ok()?;
                u32::try_from(number.as_i64()?).ok()
            };
            let on = entry.get(&enabled)?.downcast::<CFBoolean>().ok()?;
            on.as_bool()
                .then_some(())
                .and_then(|()| Some((number(&code)?, number(&modifiers)?)))
        })
        .collect()
}

/// The virtual key code of a chord's key (`Events.h`), and whether the system counts `fn` with it.
/// The codes are those `global-hotkey` registers, so both speak of the same key.
fn key_code(key: &str) -> Option<(u32, bool)> {
    const FUNCTION_KEYS: [u32; 20] = [
        0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f, 0x69, 0x6b, 0x71,
        0x6a, 0x40, 0x4f, 0x50, 0x5a,
    ];
    if let Some(number) = key
        .strip_prefix('f')
        .and_then(|number| number.parse::<usize>().ok())
    {
        let code = FUNCTION_KEYS.get(number.checked_sub(1)?)?;
        return Some((*code, true));
    }
    let code = match key {
        "a" => 0x00,
        "s" => 0x01,
        "d" => 0x02,
        "f" => 0x03,
        "h" => 0x04,
        "g" => 0x05,
        "z" => 0x06,
        "x" => 0x07,
        "c" => 0x08,
        "v" => 0x09,
        "b" => 0x0b,
        "q" => 0x0c,
        "w" => 0x0d,
        "e" => 0x0e,
        "r" => 0x0f,
        "y" => 0x10,
        "t" => 0x11,
        "1" => 0x12,
        "2" => 0x13,
        "3" => 0x14,
        "4" => 0x15,
        "6" => 0x16,
        "5" => 0x17,
        "equal" => 0x18,
        "9" => 0x19,
        "7" => 0x1a,
        "minus" => 0x1b,
        "8" => 0x1c,
        "0" => 0x1d,
        "bracketright" => 0x1e,
        "o" => 0x1f,
        "u" => 0x20,
        "bracketleft" => 0x21,
        "i" => 0x22,
        "p" => 0x23,
        "enter" => 0x24,
        "l" => 0x25,
        "j" => 0x26,
        "quote" => 0x27,
        "k" => 0x28,
        "semicolon" => 0x29,
        "backslash" => 0x2a,
        "comma" => 0x2b,
        "slash" => 0x2c,
        "n" => 0x2d,
        "m" => 0x2e,
        "period" => 0x2f,
        "tab" => 0x30,
        "space" => 0x31,
        "backquote" => 0x32,
        "escape" => 0x35,
        "left" => return Some((0x7b, true)),
        "right" => return Some((0x7c, true)),
        "down" => return Some((0x7d, true)),
        "up" => return Some((0x7e, true)),
        _ => return None,
    };
    Some((code, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pair::Pair;

    const TICK: Duration = Duration::from_millis(50);

    fn chord(text: &str) -> SnapShotChord {
        match text.parse() {
            Ok(SnapShotShortcut::Chord(chord)) => chord,
            other => panic!("{text} is no chord: {other:?}"),
        }
    }

    #[test]
    fn every_key_a_chord_can_have_has_a_code_of_its_own() {
        let mut keys: Vec<String> = ('a'..='z').chain('0'..='9').map(String::from).collect();
        keys.extend((1..=20).map(|n| format!("f{n}")));
        keys.extend(
            "space enter tab up down left right minus equal comma period slash semicolon quote \
             backslash bracketleft bracketright backquote escape"
                .split(' ')
                .map(str::to_owned),
        );
        let codes: std::collections::BTreeSet<_> = keys
            .iter()
            .map(|key| Key::of(&chord(&format!("cmd+{key}"))).unwrap().code)
            .collect();
        assert_eq!(codes.len(), keys.len());
    }

    #[test]
    fn a_chord_is_the_systems_only_with_the_same_modifiers() {
        let is = |text: &str, system| Key::of(&chord(text)).unwrap().is(&system);
        assert!(is("cmd+alt+d", (0x02, COMMAND | OPTION)));
        assert!(!is("cmd+alt+shift+d", (0x02, COMMAND | OPTION)));
        // Control-Left is listed with fn, which every arrow carries.
        assert!(is("ctrl+left", (0x7b, CONTROL | FUNCTION)));
        // fn-Control-F is not Control-F.
        assert!(!is("ctrl+f", (0x03, CONTROL | FUNCTION)));
    }

    #[test]
    #[ignore = "reads this Mac's keyboard and its shortcuts"]
    fn live_the_keyboard_is_read_on_time_and_at_no_cost() {
        assert!(!system_keys().is_empty());
        let cpu = || {
            let mut time = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: writes the time of this thread to `time`.
            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) };
            std::time::Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
        };
        let keyboard = MacKeyboard::default();
        let (started, used) = (std::time::Instant::now(), cpu());
        for _ in 0..400 {
            keyboard.tick(TICK);
            std::hint::black_box(keyboard.look(SnapShotModifier::Shift));
        }
        let (took, used) = (started.elapsed(), cpu() - used);
        eprintln!(
            "{:?} a look, {:.3} % of a core",
            took / 400,
            used.as_secs_f64() / took.as_secs_f64() * 100.0
        );
        assert!(took / 400 < TICK * 3 / 2, "{:?}", took / 400);
    }

    #[test]
    #[ignore = "needs someone to press both Shift keys within 30 s"]
    fn live_both_shift_keys_are_seen() {
        let (keyboard, mut pair) = (MacKeyboard::default(), Pair::default());
        let pressed = (0..600).any(|_| {
            keyboard.tick(TICK);
            pair.look(keyboard.look(SnapShotModifier::Shift))
        });
        assert!(pressed);
    }
}
