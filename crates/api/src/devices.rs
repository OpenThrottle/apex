//! Wire types for `devices.*` (plan 01a2a1bd): the iOS Simulators, Android emulators and phones of
//! `otd`'s machine, their live screens and input to them. Not to be confused with
//! [`ot_domain::Device`], a phone paired with `otd`.

use ot_domain::ChatId;
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceKind {
    IosSimulator,
    AndroidEmulator,
    AndroidPhysical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceState {
    Shutdown,
    Booting,
    Booted,
}

/// A simulator, an emulator or a phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDevice {
    /// What every `devices.*` method takes. The same across boots.
    pub id: String,
    pub name: String,
    pub kind: HostDeviceKind,
    /// The version of iOS or Android: "27.3", "16".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    pub state: HostDeviceState,
    /// Whether it folds, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foldable: Option<bool>,
    /// Why it cannot be used, or why its last start failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// The machine added over SSH that it is on ([`HostDeviceSource::target`]); none for `otd`'s own.
    /// `localhost` on such a device is that machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Its machine cannot be reached: this is how it was seen last, and `problem` says why.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub offline: bool,
}

/// How a machine added over SSH stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceSourceState {
    /// It was not reached yet, and no attempt failed.
    Connecting,
    Connected,
    Offline,
}

/// A machine whose devices `otd` uses over SSH.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceSource {
    /// An alias from `~/.ssh/config`, or `user@host[:port]`.
    pub target: String,
    pub state: HostDeviceSourceState,
    /// Why it cannot be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// How many devices it had when it was listed last.
    pub devices: u32,
    /// The helper of otd's that is being installed there now, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updating: Option<String>,
}

/// How a Simlock pool stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDevicePoolState {
    /// The setting `devices.simlockEnabled` is off: it is not asked for anything.
    Off,
    /// It was not reached yet, and no attempt failed.
    Connecting,
    Connected,
    Offline,
}

/// A Simlock pool whose devices `otd` leases (alpha). Its agent token is never told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDevicePool {
    /// `https://<host>[:<port>]`
    pub url: String,
    /// `<host>[:<port>]`, as [`pool_of_device`] answers.
    pub name: String,
    pub state: HostDevicePoolState,
    /// Why it cannot be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What the pool will not do, for the user: its screens or its input are off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The names of the devices that are leased from it now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leased: Vec<String>,
}

/// One of otd's own programs that devices need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceHelper {
    /// Streams iOS Simulators.
    Simulator,
    /// Runs on an Android device and sends its screen.
    AndroidServer,
}

/// How a helper stands against the version this `otd` wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceHelperState {
    Current,
    /// Another version is there; it is replaced before the next use.
    Stale,
    /// It is put there before the first use.
    Missing,
    Updating,
    Failed,
}

/// A helper in one place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceHelperStatus {
    pub helper: HostDeviceHelper,
    /// The Android device it is on; none for the machine's own copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed: Option<String>,
    pub wanted: String,
    pub state: HostDeviceHelperState,
    /// What is going on, or what went wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// A platform tool on a machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceToolVersion {
    /// "Xcode", "simctl", "Android platform-tools", "Android Emulator".
    pub name: String,
    /// None when it is not installed, or `problem` says why it is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// The versions of what devices need on one machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceVersions {
    /// [`HostDeviceSource::target`]; none for `otd`'s own machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub tools: Vec<HostDeviceToolVersion>,
    pub helpers: Vec<HostDeviceHelperStatus>,
    /// Why the machine could not be asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// One line of a connection test.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceSourceCheck {
    /// "SSH", "Xcode", "adb".
    pub label: String,
    pub ok: bool,
    /// What was found, or what is wrong.
    pub detail: String,
    /// What to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl HostDevice {
    /// For an agent that just opened it: where its `localhost` is, when that is another machine.
    #[must_use]
    pub fn localhost_note(&self) -> Option<String> {
        if let Some(pool) = pool_of_device(&self.id) {
            return Some(format!(
                "It is leased from the Simlock pool {pool}: localhost on it is a machine of that pool, \
                 so a dev server that runs here cannot be reached from it."
            ));
        }
        let host = self.host.as_ref()?;
        Some(format!(
            "It is on {host}: localhost on it is that machine, not this one, so a dev server that runs \
             here needs its port forwarded there first (ssh -R)."
        ))
    }
}

/// The machine added over SSH that a device id names; none for a device of `otd`'s own machine.
#[must_use]
pub fn host_of_device(device_id: &str) -> Option<&str> {
    let (host, _) = device_id.strip_prefix("ssh://")?.split_once('/')?;
    Some(host)
}

/// The Simlock pool ([`HostDevicePool::name`]) that leases the device a device id names; none for a device
/// of a machine. Its state is `shutdown` until it is leased, and shutting it down returns it.
#[must_use]
pub fn pool_of_device(device_id: &str) -> Option<&str> {
    let (pool, _) = device_id.strip_prefix("pool:")?.split_once('/')?;
    Some(pool)
}

/// Something the devices of a kind need on `otd`'s machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceRequirement {
    Xcode,
    /// At least one iOS Simulator.
    Simulator,
    /// `adb`.
    PlatformTools,
    /// The Android Emulator.
    Emulator,
    /// At least one Android virtual device.
    Avd,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceToolState {
    Ready,
    Missing,
    /// `otd`'s platform cannot have it.
    Unsupported,
    /// It is there and did not work.
    Failed,
}

/// Where a requirement stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceTool {
    pub requirement: HostDeviceRequirement,
    pub state: HostDeviceToolState,
    /// What the user can do about it; none when it is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// What a failed tool said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Whether devices of one kind can be used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceKindStatus {
    pub kind: HostDeviceKind,
    /// Every one of `tools` is ready.
    pub ready: bool,
    /// What the kind needs, first things first.
    pub tools: Vec<HostDeviceTool>,
}

/// What `devices.status` answers: one entry for each kind, always all three.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDevicesStatus {
    pub kinds: Vec<HostDeviceKindStatus>,
}

/// The largest frame a viewer wants, in pixels. Frames keep the screen's shape, fit within it and are
/// never larger than the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceSize {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceTouch {
    Down,
    Move,
    Up,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostDeviceModifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    /// ⌘ on iOS.
    pub meta: bool,
}

/// Input for a device. Positions are fractions of the frame, from its top-left corner (0, 0) to its
/// bottom-right one (1, 1), so they do not depend on the size it is shown at.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostDeviceInput {
    Tap {
        x: f64,
        y: f64,
    },
    /// One step of a drag: down, any number of moves, up.
    Touch {
        phase: HostDeviceTouch,
        x: f64,
        y: f64,
    },
    /// Move the content at (`x`, `y`) right by `dx` and down by `dy`, as fractions of the screen: a
    /// negative `dy` shows what is further down.
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
    },
    /// Type into the focused field. Text the device's keyboard has no keys for is pasted, which replaces
    /// what was on its clipboard.
    Text {
        text: String,
    },
    /// Press a key and let it go. `key` is the DOM's name for it: `Enter`, `Backspace`, `Delete`, `Tab`,
    /// `Escape`, `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Home`, `End`, `PageUp`, `PageDown`, or
    /// one ASCII letter, digit or space for a shortcut.
    Key {
        key: String,
        #[serde(default)]
        modifiers: HostDeviceModifiers,
    },
}

/// A button of the device itself, or of Android's navigation bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceButton {
    Home,
    /// Android only.
    Back,
    /// The apps used last.
    Recents,
    /// Turns the screen off and on, not the device.
    Power,
    VolumeUp,
    VolumeDown,
}

/// A quarter turn of the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceRotation {
    /// Counterclockwise.
    Left,
    Right,
}

/// Something about a device that the Tools drawer changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceSetting {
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

/// One of a setting's values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceChoice {
    pub id: String,
    pub label: String,
}

/// A setting of one device. With neither `on` nor `choice` nor `unavailable` it can be changed, and the
/// device does not say how it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceControl {
    pub setting: HostDeviceSetting,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    /// The id of one of `choices`, or a value that none of them has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Smallest first; none for a switch.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<HostDeviceChoice>,
    /// Why this device does not have it, for the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
}

/// Something the app in front may be allowed to use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDevicePermission {
    /// `photos` on iOS, `android.permission.CAMERA` on Android.
    pub id: String,
    pub label: String,
    /// None when the device does not say, as every simulator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted: Option<bool>,
    /// The system decides it: it cannot be changed.
    #[serde(default)]
    pub fixed: bool,
}

/// What `devices.controls` answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceControls {
    /// The bundle id or package of the app in front, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// What the device's platform has, those this device lacks included.
    pub controls: Vec<HostDeviceControl>,
    /// Those of `app`.
    pub permissions: Vec<HostDevicePermission>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostDeviceAccess {
    Grant,
    Revoke,
    /// The app has to ask again.
    Reset,
}

/// A change to a device's settings or to the app in front.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostDeviceChange {
    Switch {
        setting: HostDeviceSetting,
        on: bool,
    },
    /// `choice` is a [`HostDeviceChoice::id`].
    Choose {
        setting: HostDeviceSetting,
        choice: String,
    },
    /// Pretend to be somewhere, in degrees.
    Location { latitude: f64, longitude: f64 },
    /// Stop pretending. iOS only.
    ClearLocation,
    /// `permission` is a [`HostDevicePermission::id`].
    Permission {
        app: String,
        permission: String,
        access: HostDeviceAccess,
    },
    /// Send `app` a push notification. `payload` is Apple's JSON for one. iOS only.
    Push { app: String, payload: String },
}

/// An element of an app's screen, as assistive technology sees it. Its frame is in the units of
/// [`HostDeviceInspection::width`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceElement {
    /// How far down the tree: 0 is a root.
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

/// What `devices.inspect` answers: the app in front and its accessibility tree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceInspection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// The size of the screen as it is turned: in points on iOS, in pixels on Android.
    pub width: f64,
    pub height: f64,
    /// Each parent before its children. At most 1500.
    pub elements: Vec<HostDeviceElement>,
}

/// What `devices.screenshot` answers: the whole screen at its full size.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceScreenshot {
    pub width: u32,
    pub height: u32,
    /// A PNG.
    pub data: Base64Bytes,
}

/// What `devices.stream` sends, in this order: `attached` once, `state` now and again when a device that
/// was starting is ready, `frame`s while the screen changes, and `closed` last.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostDeviceStream {
    /// The stream is up. `viewer` names it to `devices.resize`.
    Attached {
        viewer: u64,
    },
    State {
        device: HostDevice,
    },
    /// A helper is being installed or updated first; what is going on, for the user.
    Preparing {
        message: String,
    },
    /// The screen as a base64 JPEG of `width` × `height` pixels, upright. The shape changes when the device is
    /// turned or folded.
    Frame {
        data: String,
        width: u32,
        height: u32,
        /// When `otd` got it, in seconds since 1970.
        timestamp: f64,
    },
    /// The screen is gone: the device was shut down or unplugged, or could not be shown.
    Closed {
        reason: String,
    },
}

/// One of a thread's device tabs: the thread has at most one for each device. A tab only says that
/// the thread shows the device; the device may be shut down, or not listed any more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceTab {
    pub device_id: String,
    /// The device's name when the tab opened.
    pub name: String,
    pub kind: HostDeviceKind,
    /// The tab the thread's Devices pane shows.
    #[serde(default)]
    pub selected: bool,
    /// The thread's agent opened the device in the turn that runs now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<HostDeviceAgentUse>,
}

/// How a thread's agent stands with a device it opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceAgentUse {
    /// The user has control: the agent may look but its input is refused.
    pub held: bool,
}

/// A thread's device tabs, in their order. `devices.tabs.subscribe` sends this whenever one is
/// opened, closed or selected.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceTabs {
    pub chat_id: ChatId,
    pub tabs: Vec<HostDeviceTab>,
}

/// The variable an agent's `ot-mcp --devices` and `ot device` read its grant from: an opaque token
/// `otd` issued for one turn of a thread that may use devices, shown to `devices.agent.*`.
pub const DEVICES_GRANT_ENV: &str = "OT_DEVICES_GRANT";

/// The devices as an agent sees them (`devices.agent.list`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceAgentList {
    pub devices: Vec<HostDevice>,
    /// The ids of those this turn has open.
    #[serde(default)]
    pub open: Vec<String>,
    /// The ids of those the user has control of.
    #[serde(default)]
    pub held: Vec<String>,
}

/// What an agent does with a device (`devices.agent.act`). Places are fractions of the screen as it
/// is shown, from the top left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostDeviceAction {
    /// Start it unless it runs, and wait until it can be used, for at most 45 seconds.
    Open,
    /// Done with it. It is left running unless `shut_down`.
    Close {
        #[serde(default)]
        shut_down: bool,
    },
    Screenshot,
    /// The app in front and its accessibility tree.
    Inspect,
    Tap {
        x: f64,
        y: f64,
    },
    /// Drag a finger in a straight line.
    Swipe {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        /// 300 when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
    },
    /// Type into the field that has the focus.
    Type {
        text: String,
        /// Press Enter after it.
        #[serde(default)]
        submit: bool,
    },
    Press {
        button: HostDeviceButton,
    },
    /// A key by its DOM name: "Enter", "Backspace".
    Key {
        key: String,
    },
    Rotate {
        rotation: HostDeviceRotation,
    },
    /// An `.app` folder for a simulator or an `.apk` for Android, by its absolute path on `otd`'s
    /// machine.
    Install {
        path: String,
    },
    /// Open an installed app by its bundle id or package name.
    Launch {
        app: String,
    },
}

/// What came of a [`HostDeviceAction`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDeviceReply {
    /// Something the agent has to know first: the user had control and handed the device back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub outcome: HostDeviceOutcome,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HostDeviceOutcome {
    Done,
    /// Of `Open`. One still `booting` needs another `Open`.
    Opened {
        device: HostDevice,
    },
    /// The whole screen, scaled down when it is large.
    Screenshot {
        mime: String,
        data: Base64Bytes,
    },
    Inspection {
        inspection: HostDeviceInspection,
    },
}

impl HostDeviceInspection {
    /// The app and its elements as text for an agent: a line each, indented by depth, with its centre
    /// in the fractions a tap takes. One without a label, or off the screen,
    /// is left out.
    #[must_use]
    pub fn to_text(&self) -> String {
        use std::fmt::Write as _;

        let mut text = format!(
            "App in front: {}\n",
            self.app.as_deref().unwrap_or("unknown")
        );
        let share = |at: f64, of: f64| if of > 0.0 { at / of } else { 0.0 };
        for element in &self.elements {
            let (x, y) = (
                share(element.x + element.width / 2.0, self.width),
                share(element.y + element.height / 2.0, self.height),
            );
            let on_screen = (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y);
            if element.label.trim().is_empty() || !on_screen {
                continue;
            }
            let indent = "  ".repeat(usize::try_from(element.depth).unwrap_or(0).min(20));
            // Writing to a string cannot fail.
            let _ = writeln!(
                text,
                "{indent}{} {:?} at {x:.3}, {y:.3}",
                element.role, element.label
            );
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_inspection_reads_as_lines_with_where_to_tap() {
        let element = |depth, label: &str, x| HostDeviceElement {
            depth,
            role: "Button".to_owned(),
            label: label.to_owned(),
            x,
            y: 40.0,
            width: 20.0,
            height: 20.0,
        };
        let inspection = HostDeviceInspection {
            app: Some("com.example.app".to_owned()),
            width: 100.0,
            height: 200.0,
            elements: vec![
                element(0, "Buy", 40.0),
                element(1, "Two\nlines", 0.0),
                element(1, " ", 0.0),
                element(1, "Off the screen", 400.0),
            ],
        };
        assert_eq!(
            inspection.to_text(),
            "App in front: com.example.app\n\
             Button \"Buy\" at 0.500, 0.250\n\
             \x20 Button \"Two\\nlines\" at 0.100, 0.250\n"
        );
    }

    #[test]
    fn stream_items_and_input_have_their_wire_shape() -> serde_json::Result<()> {
        let state = HostDeviceStream::State {
            device: HostDevice {
                id: "avd:Pixel_9".to_owned(),
                name: "Pixel 9".to_owned(),
                kind: HostDeviceKind::AndroidEmulator,
                os_version: None,
                state: HostDeviceState::Booting,
                foldable: None,
                problem: None,
                host: None,
                offline: false,
            },
        };
        let wire = json!({
            "kind": "state",
            "device": {
                "id": "avd:Pixel_9",
                "name": "Pixel 9",
                "kind": "androidEmulator",
                "state": "booting",
            },
        });
        assert_eq!(serde_json::to_value(&state)?, wire);
        assert_eq!(serde_json::from_value::<HostDeviceStream>(wire)?, state);

        let key: HostDeviceInput = serde_json::from_value(
            json!({"kind": "key", "key": "a", "modifiers": {"meta": true}}),
        )?;
        assert_eq!(
            key,
            HostDeviceInput::Key {
                key: "a".to_owned(),
                modifiers: HostDeviceModifiers {
                    meta: true,
                    ..HostDeviceModifiers::default()
                },
            }
        );
        Ok(())
    }

    #[test]
    fn a_device_id_names_its_machine() {
        let leased = "pool:pool.example.com:8443/ios/26.4/iPhone+17";
        assert_eq!(pool_of_device(leased), Some("pool.example.com:8443"));
        assert_eq!(host_of_device(leased), None);
        assert_eq!(pool_of_device("ssh://studio/ios:A"), None);
        assert_eq!(host_of_device("ios:A"), None);
        assert_eq!(
            host_of_device("ssh://me@studio:22/adb:1:2"),
            Some("me@studio:22")
        );
    }

    #[test]
    fn a_change_has_its_wire_shape() -> serde_json::Result<()> {
        for (change, wire) in [
            (
                HostDeviceChange::Switch {
                    setting: HostDeviceSetting::DarkMode,
                    on: true,
                },
                json!({"kind": "switch", "setting": "darkMode", "on": true}),
            ),
            (
                HostDeviceChange::ClearLocation,
                json!({"kind": "clearLocation"}),
            ),
            (
                HostDeviceChange::Permission {
                    app: "com.example.app".to_owned(),
                    permission: "photos".to_owned(),
                    access: HostDeviceAccess::Reset,
                },
                json!({"kind": "permission", "app": "com.example.app", "permission": "photos", "access": "reset"}),
            ),
        ] {
            assert_eq!(serde_json::to_value(&change)?, wire);
            assert_eq!(serde_json::from_value::<HostDeviceChange>(wire)?, change);
        }
        Ok(())
    }
}
