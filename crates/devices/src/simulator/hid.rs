//! Input: HID messages built by SimulatorKit's C functions and sent with its legacy HID client.

#![allow(unsafe_code)] // Calls to functions and classes with no headers.

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::thread::sleep;
use std::time::{Duration, Instant};

use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_foundation::{NSError, NSString};

use super::frames;
use super::objc::{self, Object, checked, class, function, needs, send};
use super::turn::Turn;
use crate::input::us_key;

#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

/// `IndigoHIDMessageForMouseNSEvent(point, second finger, target, type, edge, size)`.
type TouchMessage =
    unsafe extern "C" fn(*const Point, *const Point, u32, usize, u32, Point) -> *mut c_void;
/// `IndigoHIDMessageForKeyboardArbitrary(usage, direction)`.
type KeyMessage = unsafe extern "C" fn(u32, u32) -> *mut c_void;
/// `IndigoHIDMessageForButton(button, direction, target)`.
type ButtonMessage = unsafe extern "C" fn(u32, u32, u32) -> *mut c_void;
/// `IndigoHIDMessageForHIDArbitrary(target, usage page, usage, direction)`.
type UsageMessage = unsafe extern "C" fn(u32, u32, u32, u32) -> *mut c_void;

/// A finger put down below this in the picture swipes Home up, which iOS allows only when told which
/// edge it is from.
/// The other edges work without.
const HOME_EDGE: f64 = 0.97;
const SCREEN: u32 = 0x32;
const BUTTONS: u32 = 0x33;
const DOWN: u32 = 1;
const UP: u32 = 2;
const HOME: u32 = 0;
const LOCK: u32 = 1;
/// The HID page of volume and media keys.
const CONSUMER: u32 = 0x0C;
const LEFT_CONTROL: u32 = 0xE0;
const LEFT_SHIFT: u32 = 0xE1;
const LEFT_COMMAND: u32 = 0xE3;
const V: u32 = 0x19;

/// Between two events of one key or button. Closer ones are sometimes lost.
const KEY_GAP: Duration = Duration::from_millis(8);
const BUTTON_HOLD: Duration = Duration::from_millis(60);
/// Between the four events of a double press of Home. With 60 ms iOS takes it for two single ones.
const DOUBLE_PRESS_GAP: Duration = Duration::from_millis(30);
/// SimulatorKit makes no message for a finger that moves again sooner.
const MOVE_GAP: Duration = Duration::from_millis(18);
/// A scroll is a drag. It starts with this much more, so that iOS takes even a short one for a drag.
const SLOP: f64 = 0.02;
/// Where a scrolling finger is lifted and put down again.
const EDGE: f64 = 0.08;

/// A mach message to the simulator's GraphicsServices, which takes how the device is held.
#[repr(C, align(4))]
struct Orientation([u32; 28]);
const COPY_SEND: u32 = 19;
const SEND_WITH_TIMEOUT: i32 = 0x1 | 0x10;
const SEND_LIMIT_MS: u32 = 1000;

unsafe extern "C" {
    static mach_task_self_: u32;
    fn mach_msg(
        message: *mut Orientation,
        option: i32,
        send_size: u32,
        receive_size: u32,
        receive_name: u32,
        timeout: u32,
        notify: u32,
    ) -> i32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
}

#[derive(Clone, Copy)]
pub(super) enum Finger {
    Down = 1,
    Up = 2,
    Move = 6,
}

/// A scroll whose finger is still down.
struct Scroll {
    x: f64,
    y: f64,
}

pub(super) struct Hid {
    device: Object,
    client: Object,
    touch: TouchMessage,
    key: KeyMessage,
    button: ButtonMessage,
    usage: UsageMessage,
    udid: String,
    developer_dir: PathBuf,
    scroll: Option<Scroll>,
    /// The edge of the screen the finger that is down came from; 0 for none.
    edge: u32,
    /// Which way up the picture was when the finger went down. A gesture keeps it.
    turn: Turn,
    /// How the device was last told it is held. An app that does not turn does not show it.
    held: Option<Turn>,
}

impl Hid {
    pub(super) fn new(device: &Object, udid: &str, developer_dir: &Path) -> Result<Self, String> {
        let client = class(c"SimulatorKit.SimDeviceLegacyHIDClient")?;
        // SAFETY: `alloc` on a class; `init…` below takes over the reference it returns.
        let client: *mut AnyObject = unsafe { msg_send![client, alloc] };
        let init = sel!(initWithDevice:error:);
        // SAFETY: `alloc` returned an object.
        let blank =
            unsafe { client.as_ref() }.ok_or_else(|| objc::missing("SimDeviceLegacyHIDClient"))?;
        needs(blank, init)?;
        let client = checked(|error| {
            send!(blank, init,
                &**device => &AnyObject, error => *mut *mut NSError; *mut AnyObject)
        })?;
        needs(
            &client,
            sel!(sendWithMessage:freeWhenDone:completionQueue:completion:),
        )?;
        let touch = function(c"IndigoHIDMessageForMouseNSEvent")?;
        let key = function(c"IndigoHIDMessageForKeyboardArbitrary")?;
        let button = function(c"IndigoHIDMessageForButton")?;
        let usage = function(c"IndigoHIDMessageForHIDArbitrary")?;
        // SAFETY: the signatures established in docs/devices.md.
        unsafe {
            Ok(Self {
                device: device.clone(),
                client,
                touch: std::mem::transmute::<*mut c_void, TouchMessage>(touch.as_ptr()),
                key: std::mem::transmute::<*mut c_void, KeyMessage>(key.as_ptr()),
                button: std::mem::transmute::<*mut c_void, ButtonMessage>(button.as_ptr()),
                usage: std::mem::transmute::<*mut c_void, UsageMessage>(usage.as_ptr()),
                udid: udid.to_owned(),
                developer_dir: developer_dir.to_owned(),
                scroll: None,
                edge: 0,
                turn: Turn::Upright,
                held: None,
            })
        }
    }

    /// Send a message SimulatorKit made. It is freed once it is sent.
    fn post(&self, message: *mut c_void) -> bool {
        if message.is_null() {
            return false;
        }
        send!(&*self.client, sel!(sendWithMessage:freeWhenDone:completionQueue:completion:),
            message => *mut c_void,
            true => bool,
            ptr::null_mut() => *mut AnyObject,
            ptr::null_mut() => *mut AnyObject; ());
        true
    }

    /// Point at (`x`, `y`) of the picture. Whether it was sent: a move that follows another too closely is not.
    fn finger(&mut self, finger: Finger, x: f64, y: f64) -> bool {
        if matches!(finger, Finger::Down) {
            self.turn = frames::turn(&self.device).unwrap_or_default();
            self.edge = if y > HOME_EDGE {
                self.turn.bottom_edge()
            } else {
                0
            };
        }
        let (x, y) = self.turn.point(x, y);
        let edge = self.edge;
        let at = Point { x, y };
        // In a size of 1 × 1 a point is a fraction of the screen.
        let size = Point { x: 1.0, y: 1.0 };
        // SAFETY: the function reads the point and keeps no pointer to it.
        self.post(unsafe {
            (self.touch)(
                &raw const at,
                ptr::null(),
                SCREEN,
                finger as usize,
                edge,
                size,
            )
        })
    }

    pub(super) fn touch(&mut self, finger: Finger, x: f64, y: f64) -> Result<(), String> {
        self.end_scroll();
        // A move that was not sent is made up for by the next one, or by the finger going up there.
        if self.finger(finger, x, y) || matches!(finger, Finger::Move) {
            Ok(())
        } else {
            Err("SimulatorKit made no touch".to_owned())
        }
    }

    /// Drag what is at (`x`, `y`). Wheel events come in a row, so the finger stays down until
    /// [`Self::end_scroll`]; lifted after a rest, it leaves the content where it is.
    pub(super) fn scroll(&mut self, x: f64, y: f64, dx: f64, dy: f64) -> Result<(), String> {
        let leaves = |to: f64, by: f64| (to < EDGE && by < 0.0) || (to > 1.0 - EDGE && by > 0.0);
        if self
            .scroll
            .as_ref()
            .is_some_and(|at| leaves(at.x + dx, dx) || leaves(at.y + dy, dy))
        {
            self.end_scroll();
        }
        let (mut by_x, mut by_y) = (dx, dy);
        if self.scroll.is_none() {
            // A drag that begins at the very edge is one of iOS's own gestures.
            let (x, y) = (x.clamp(EDGE, 1.0 - EDGE), y.clamp(EDGE, 1.0 - EDGE));
            if !self.finger(Finger::Down, x, y) {
                return Err("SimulatorKit made no touch".to_owned());
            }
            sleep(MOVE_GAP);
            if dx.abs() > dy.abs() {
                by_x += SLOP.copysign(dx);
            } else {
                by_y += SLOP.copysign(dy);
            }
            self.scroll = Some(Scroll { x, y });
        }
        if let Some(at) = &mut self.scroll {
            at.x = (at.x + by_x).clamp(0.01, 0.99);
            at.y = (at.y + by_y).clamp(0.01, 0.99);
        }
        if let Some(at) = &self.scroll {
            self.finger(Finger::Move, at.x, at.y);
        }
        Ok(())
    }

    pub(super) fn is_scrolling(&self) -> bool {
        self.scroll.is_some()
    }

    /// Lift the finger of a scroll that is under way.
    pub(super) fn end_scroll(&mut self) {
        if let Some(at) = self.scroll.take() {
            sleep(MOVE_GAP);
            self.finger(Finger::Move, at.x, at.y);
            self.finger(Finger::Up, at.x, at.y);
        }
    }

    fn key_event(&self, usage: u32, direction: u32) {
        // SAFETY: takes two numbers.
        self.post(unsafe { (self.key)(usage, direction) });
        sleep(KEY_GAP);
    }

    /// Press a key by its USB HID usage. `modifiers` are bits from the usage of left Control on.
    pub(super) fn key(&mut self, usage: u32, modifiers: u32) {
        self.end_scroll();
        let held = || (0..4).filter(|bit| modifiers & (1 << bit) != 0);
        for bit in held() {
            self.key_event(LEFT_CONTROL + bit, DOWN);
        }
        self.key_event(usage, DOWN);
        self.key_event(usage, UP);
        for bit in held() {
            self.key_event(LEFT_CONTROL + bit, UP);
        }
    }

    /// Type `text` as on a US keyboard, or paste it when that has no key for some of it.
    pub(super) fn text(&mut self, text: &str) -> Result<(), String> {
        let keys: Option<Vec<(u32, bool)>> = text.chars().map(us_key).collect();
        if let Some(keys) = keys {
            for (usage, shift) in keys {
                self.key(
                    usage,
                    if shift {
                        1 << (LEFT_SHIFT - LEFT_CONTROL)
                    } else {
                        0
                    },
                );
            }
            return Ok(());
        }
        self.copy(text)?;
        self.key(V, 1 << (LEFT_COMMAND - LEFT_CONTROL));
        Ok(())
    }

    /// Put `text` on the simulator's pasteboard.
    fn copy(&self, text: &str) -> Result<(), String> {
        use std::io::Write as _;
        let mut child = Command::new("/usr/bin/xcrun")
            .args(["simctl", "pbcopy", &self.udid])
            .env("DEVELOPER_DIR", &self.developer_dir)
            // Else it reads its input in the locale's encoding, which a service has none of.
            .env("LC_ALL", "en_US.UTF-8")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|err| err.to_string())?;
        if let Some(mut to) = child.stdin.take() {
            to.write_all(text.as_bytes())
                .map_err(|err| err.to_string())?;
        }
        let status = child.wait().map_err(|err| err.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("simctl pbcopy failed: {status}"))
        }
    }

    pub(super) fn button(&mut self, name: &str) -> Result<(), String> {
        self.end_scroll();
        match name {
            "home" => self.press(HOME),
            "power" => self.press(LOCK),
            "recents" => {
                for direction in [DOWN, UP, DOWN, UP] {
                    self.button_event(HOME, direction);
                    // Not a sleep: macOS stretches those to 180 ms for a process of low priority.
                    let sent = Instant::now();
                    while sent.elapsed() < DOUBLE_PRESS_GAP {
                        std::hint::spin_loop();
                    }
                }
            }
            "volume-up" => self.press_consumer(0xE9),
            "volume-down" => self.press_consumer(0xEA),
            _ => return Err(format!("an iOS Simulator has no {name} button")),
        }
        Ok(())
    }

    /// Turn the device a quarter further.
    pub(super) fn rotate(&mut self, left: bool) -> Result<(), String> {
        self.end_scroll();
        let from = match self.held {
            Some(held) => held,
            None => frames::turn(&self.device)?,
        };
        let turn = from.then(left);
        let lookup = sel!(lookup:error:);
        needs(&self.device, lookup)?;
        let name = NSString::from_str("PurpleWorkspacePort");
        let mut error: *mut NSError = ptr::null_mut();
        let port = send!(&*self.device, lookup,
            &*name => &NSString, &raw mut error => *mut *mut NSError; u32);
        if port == 0 {
            return Err("the simulator does not take rotation".to_owned());
        }
        let size = u32::try_from(size_of::<Orientation>()).unwrap_or(0);
        let mut message = Orientation([0; 28]);
        // The header, then the event: its type, the length of its data, and the data.
        message.0[0] = COPY_SEND;
        message.0[1] = size;
        message.0[2] = port;
        message.0[5] = 0x7B;
        message.0[6] = 50 | 0x2_0000;
        message.0[18] = 4;
        message.0[19] = turn.device_orientation();
        // SAFETY: `message` is a whole mach message of `size` bytes, and nothing is received. `lookup:`
        // gave us a right to the port, which is given back.
        let sent = unsafe {
            let sent = mach_msg(
                &raw mut message,
                SEND_WITH_TIMEOUT,
                size,
                0,
                0,
                SEND_LIMIT_MS,
                0,
            );
            mach_port_deallocate(mach_task_self_, port);
            sent
        };
        if sent != 0 {
            return Err(format!(
                "the simulator did not take the rotation ({sent:#x})"
            ));
        }
        self.held = Some(turn);
        Ok(())
    }

    fn button_event(&self, button: u32, direction: u32) {
        // SAFETY: takes three numbers.
        self.post(unsafe { (self.button)(button, direction, BUTTONS) });
    }

    fn press(&self, button: u32) {
        for direction in [DOWN, UP] {
            self.button_event(button, direction);
            sleep(BUTTON_HOLD);
        }
    }

    fn press_consumer(&self, usage: u32) {
        for direction in [DOWN, UP] {
            // SAFETY: takes four numbers.
            self.post(unsafe { (self.usage)(BUTTONS, CONSUMER, usage, direction) });
            sleep(BUTTON_HOLD);
        }
    }
}
