//! A thread's Devices pane (plan 01a2a1bd): the iOS Simulators, Android emulators and phones the user
//! opened beside a chat, a tab each, with the selected one's screen streamed live from `otd` and the
//! pointer and keyboard sent back to it.
//!
//! The model holds the thread's tabs (`devices.tabs.subscribe`), the devices to pick from
//! (`devices.list`) and the selected device's stream (`devices.stream`). It answers each input with
//! [`DevicesPaneCommand`]s, which a driver turns into calls. Opening, closing and selecting a tab
//! show at once; while such a change is on its way, lists sent before it are not taken.
//!
//! **Picking.** The list of devices shows while the thread has no tab, and from the strip's +. Picking
//! a device opens its tab; one that is shut down is started first, one that runs is streamed as it is.
//! A tab never starts its device by itself: one that comes back after a restart to a device that is
//! shut down offers Start.
//!
//! **Only while it shows.** The selected device is streamed only between [`DevicesPaneInput::Show`]
//! and [`DevicesPaneInput::Hide`], and not under the list. Closing a tab ends its stream and never
//! shuts its device down.
//!
//! **The toolbar** ([`DeviceToolView`]) belongs to the selected tab. A button the device cannot do now is
//! disabled and says why, never left out. Power off asks first, and is the only thing here that shuts a
//! device down.
//!
//! **The Tools drawer** ([`drawer`]) inspects the app in front and changes the device's settings.
//!
//! **Over the chat.** A device can float over the chat instead ([`float`]): the same stream and input,
//! in a small area of its own.
//!
//! **An agent at work.** While the thread's agent has the selected device open, a strip says so and offers
//! Take control ([`DeviceAgentView`]). Touching the device takes control too, which the daemon sees by
//! itself; until Hand back the agent's input is refused.
//!
//! **Another machine.** A device used over SSH names its machine beside its own name, and cannot be
//! picked while that machine is out of reach. A notice says once that `localhost` on it is that machine,
//! with the command that forwards a port ([`DeviceNoticeView`]).
//!
//! **A Simlock pool.** A device that is leased from a pool (alpha) names the pool beside its own name.
//! Opening one that is not leased takes a lease, as starting does elsewhere. Its toolbar is disabled as a
//! whole, for people: agents have their own tools. Its tab's menu returns it to the pool
//! ([`DeviceTabView::return_label`]), which asks first, since the pool wipes it, and closes the tab. Closing
//! the tab alone keeps the lease and says so ([`DeviceKeptView`]).
//!
//! **3D view.** A way of looking at the device, kept by tab while the pane follows the thread: the
//! screen is drawn tilted, and dragging turns it instead of touching the device.
//!
//! **Coordinates.** The screen is drawn as large as fits in the pane's area, inside a bezel, keeping
//! its shape ([`DevicesArea`]). Input comes in the area's points and goes out as fractions of the
//! screen, so neither the size of a frame nor the zoom matters to the device. Frames are upright: one of a
//! device that was turned is wider than high, and is placed and pointed at like any other. A press has to start on
//! the screen; from then on it follows the pointer, held to the screen's edges, until it is let go.

mod drawer;
mod float;

use std::collections::{HashMap, HashSet};

use ot_client::domain::ChatId;
use ot_client::{
    HostDevice, HostDeviceButton, HostDeviceKind, HostDeviceState, HostDeviceTab, host_of_device,
    pool_of_device,
};
pub use ot_client::{
    HostDeviceAccess, HostDeviceModifiers, HostDeviceSetting, HostDeviceSize, HostDeviceTouch,
};
use ot_client::{HostDeviceChange, HostDeviceControls, HostDeviceInspection};
use ot_client::{HostDeviceInput, HostDeviceRotation, HostDeviceStream, HostDeviceTabs};

use drawer::Drawer;
pub use drawer::{
    DeviceControlGroupView, DeviceControlView, DeviceDrawerInput, DeviceDrawerView,
    DeviceElementView, DeviceInspectView, DeviceLocationView, DeviceOptionView, DeviceOutlineView,
    DevicePermissionView, DevicePermissionsView, DevicePushView,
};
pub(crate) use float::DevicesPaneRequest;
use float::Float;
pub use float::{DeviceButtonView, DeviceFloatInput, FloatingDeviceView};

use crate::common::Tone;
use crate::devices_settings::{DeviceKindRowView, DevicesSetupView};

/// The bezel around the screen, and the least room between it and the area's edge, in points.
const BEZEL: f64 = 10.0;
const MARGIN: f64 = 14.0;
/// An area narrower than this is a floating device's: it has less of both.
const SMALL: f64 = 340.0;
const SMALL_BEZEL: f64 = 5.0;
const SMALL_MARGIN: f64 = 5.0;

/// How the 3D view starts, and what a double click goes back to, in degrees.
const TILT: DeviceTiltView = DeviceTiltView {
    yaw: -28.0,
    pitch: 10.0,
};
/// How far the 3D view turns: past this only the edge is left to see.
const MOST_TILT: f64 = 75.0;
/// Degrees for each point of a drag.
const TILT_SPEED: f64 = 0.4;

/// The part of the pane a device is drawn in: its size in points, and the display's pixels per point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DevicesArea {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// Where the screen is drawn in the area, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl DevicesArea {
    /// The bezel, and the room around it.
    fn edges(self) -> (f64, f64) {
        if self.width < SMALL {
            (SMALL_BEZEL, SMALL_MARGIN)
        } else {
            (BEZEL, MARGIN)
        }
    }

    /// The room for the screen itself.
    fn room(self) -> (f64, f64) {
        let (bezel, margin) = self.edges();
        let within = |side: f64| (side - 2.0 * (bezel + margin)).max(1.0);
        (within(self.width), within(self.height))
    }

    /// The largest frame worth asking for: the room in the display's pixels.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn frame_size(self) -> HostDeviceSize {
        let (width, height) = self.room();
        // A float past the range of a `u32` becomes its nearest end.
        let pixels = |points: f64| ((points * self.scale).round() as u32).max(1);
        HostDeviceSize {
            width: pixels(width),
            height: pixels(height),
        }
    }

    /// Where a `width` × `height` frame goes: as large as fits, in the middle.
    fn place(self, width: u32, height: u32) -> Place {
        let (room_width, room_height) = self.room();
        let (width, height) = (f64::from(width.max(1)), f64::from(height.max(1)));
        let zoom = (room_width / width).min(room_height / height);
        let (width, height) = (width * zoom, height * zoom);
        Place {
            x: (self.width - width) / 2.0,
            y: (self.height - height) / 2.0,
            width,
            height,
        }
    }
}

impl Place {
    /// A point of the area as fractions of the screen; outside 0 to 1 when it is off the screen.
    fn fraction(self, x: f64, y: f64) -> (f64, f64) {
        ((x - self.x) / self.width, (y - self.y) / self.height)
    }

    /// The same for a point on the screen, and `None` for one that is not.
    fn on_screen(self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = self.fraction(x, y);
        let within = |at: f64| (0.0..=1.0).contains(&at);
        (within(x) && within(y)).then_some((x, y))
    }
}

/// What the user can do in the Devices pane. Points are the area's, from its top-left corner.
#[derive(Clone, Debug, PartialEq)]
pub enum DevicesPaneInput {
    /// The pane is on screen: follow the tabs, list the devices and stream the selected one.
    Show { area: DevicesArea },
    /// The pane left the screen (another pane, another thread, the window closed).
    Hide,
    /// The pane's area changed size or scale.
    Resize { area: DevicesArea },
    /// The strip's +: list the devices, to open another one.
    OpenPicker,
    /// Back from the list to the selected tab.
    ClosePicker,
    /// List the devices again.
    Refresh,
    /// A row of the list ([`DeviceChoiceView::id`]): open its tab, and start it if it is shut down.
    Pick { device_id: String },
    /// A tab by its id ([`DeviceTabView::id`]).
    SelectTab { device_id: String },
    /// Close a tab. Its device keeps running.
    CloseTab { device_id: String },
    /// Return a leased device to its pool: from its tab's menu, which asks first
    /// ([`DevicesPaneView::confirm`]), or from [`DevicesPaneView::kept`], which said it all.
    ReturnDevice { device_id: String },
    /// Close [`DevicesPaneView::kept`].
    DismissKept,
    /// The button beside [`DeviceStageView::message`]: start the selected device, or connect again.
    Connect,
    /// The strip's Take control ([`DevicesPaneView::agent`]): the agent stops using the device.
    TakeControl,
    /// Give the device back to the agent.
    HandBack,
    /// A button of the toolbar ([`DevicesPaneView::toolbar`]).
    Tool { tool: DeviceTool },
    /// Something done in the Tools drawer ([`DevicesPaneView::drawer`]).
    Drawer { input: DeviceDrawerInput },
    /// Something done outside the pane: over the chat, or on the thread's screen.
    Float { input: DeviceFloatInput },
    /// Yes to [`DevicesPaneView::confirm`].
    ConfirmPowerOff,
    /// No to it.
    CancelPowerOff,
    /// A double click on the area: turns the 3D view back to how it starts.
    ResetTilt,
    /// The main button or a finger at a point: down, moves while it is held, up. In the 3D view it
    /// turns the device in place of touching it.
    Pointer {
        phase: HostDeviceTouch,
        x: f64,
        y: f64,
    },
    /// The wheel or a trackpad at a point, by so many points, as the DOM counts them: a positive
    /// `delta_y` shows what is further down.
    Wheel {
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    },
    /// Typed or pasted text.
    Text { text: String },
    /// A key that types nothing, or a letter with ⌘ or Ctrl. `key` is the DOM's name for it.
    Key {
        key: String,
        modifiers: HostDeviceModifiers,
    },
    /// Close [`DevicesPaneView::notice`]: it does not come back for that machine while the app runs.
    DismissNotice,
    /// Close the error banner.
    DismissError,
}

// `Intent` and `Effect` are `Eq`; the floats here are sizes and points, never NaN.
impl Eq for DevicesPaneInput {}
impl Eq for DevicesPaneCommand {}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq)]
pub enum DevicesPaneEvent {
    Input(DevicesPaneInput),
    /// The thread's tabs, from `devices.tabs.subscribe`.
    Tabs(HostDeviceTabs),
    /// The answer to one [`DevicesPaneCommand::OpenTab`], `CloseTab`, `SelectTab`, `TakeControl` or
    /// `HandBack`.
    TabsChanged(HostDeviceTabs),
    /// One of those failed, or the tabs could not be followed.
    TabsFailed {
        message: String,
    },
    Listed(Vec<HostDevice>),
    ListFailed {
        message: String,
    },
    /// The device's start is under way.
    Started(HostDevice),
    StartFailed {
        device_id: String,
        message: String,
    },
    /// The device was shut down.
    Stopped {
        device_id: String,
    },
    StopFailed {
        device_id: String,
        message: String,
    },
    /// An item of the stream started with `generation`.
    Stream {
        generation: u64,
        item: HostDeviceStream,
    },
    /// That stream could not start.
    StreamFailed {
        generation: u64,
        message: String,
    },
    /// Input was refused.
    Failed {
        message: String,
    },
    /// The answer to [`DevicesPaneCommand::Controls`], or why there is none.
    ControlsRead {
        device_id: String,
        controls: Result<HostDeviceControls, String>,
    },
    /// The answer to [`DevicesPaneCommand::Inspect`], or why there is none.
    Inspected {
        device_id: String,
        inspection: Result<HostDeviceInspection, String>,
    },
    /// The [`DevicesPaneCommand::Change`] made last is done, or why it failed.
    Changed {
        device_id: String,
        result: Result<(), String>,
    },
}

/// What the model asks the driver to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum DevicesPaneCommand {
    /// Follow the thread's tabs, replacing any earlier follow.
    SubscribeTabs {
        chat_id: ChatId,
    },
    UnsubscribeTabs,
    OpenTab {
        chat_id: ChatId,
        device_id: String,
        name: String,
        kind: HostDeviceKind,
    },
    CloseTab {
        chat_id: ChatId,
        device_id: String,
    },
    SelectTab {
        chat_id: ChatId,
        device_id: String,
    },
    TakeControl {
        chat_id: ChatId,
        device_id: String,
    },
    HandBack {
        chat_id: ChatId,
        device_id: String,
    },
    List,
    Start {
        device_id: String,
    },
    /// Shut it down.
    Stop {
        device_id: String,
    },
    Button {
        device_id: String,
        button: HostDeviceButton,
    },
    Rotate {
        device_id: String,
        rotation: HostDeviceRotation,
    },
    Fold {
        device_id: String,
        folded: bool,
    },
    /// Stream a device, replacing any earlier stream; each item comes back with `generation`.
    Stream {
        device_id: String,
        generation: u64,
        size: HostDeviceSize,
    },
    Unstream,
    /// The stream `viewer` names is shown at another size.
    Resize {
        viewer: u64,
        size: HostDeviceSize,
    },
    Input {
        device_id: String,
        input: HostDeviceInput,
    },
    /// Ask what can be changed about the device and how it stands.
    Controls {
        device_id: String,
    },
    /// Read the accessibility tree of its app in front.
    Inspect {
        device_id: String,
    },
    Change {
        device_id: String,
        change: HostDeviceChange,
    },
}

/// A button of the device toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceTool {
    Home,
    Back,
    Recents,
    RotateLeft,
    RotateRight,
    Fold,
    Unfold,
    ThreeD,
    /// The drawer that inspects the app and changes the device's settings.
    Tools,
    /// Show the device over the chat.
    Float,
    PowerOff,
}

impl DeviceTool {
    /// In the toolbar's order.
    pub const ALL: [Self; 11] = [
        Self::Home,
        Self::Back,
        Self::Recents,
        Self::RotateLeft,
        Self::RotateRight,
        Self::Fold,
        Self::Unfold,
        Self::ThreeD,
        Self::Tools,
        Self::Float,
        Self::PowerOff,
    ];

    /// Its name in the page and in a script's `devicetool:<name>`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Back => "back",
            Self::Recents => "recents",
            Self::RotateLeft => "rotateLeft",
            Self::RotateRight => "rotateRight",
            Self::Fold => "fold",
            Self::Unfold => "unfold",
            Self::ThreeD => "threeD",
            Self::Tools => "tools",
            Self::Float => "float",
            Self::PowerOff => "powerOff",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Back => "Back",
            Self::Recents => "Recents",
            Self::RotateLeft => "Rotate left",
            Self::RotateRight => "Rotate right",
            Self::Fold => "Fold",
            Self::Unfold => "Unfold",
            Self::ThreeD => "3D view",
            Self::Tools => "Tools",
            Self::Float => "Float over chat",
            Self::PowerOff => "Power off",
        }
    }
}

/// One of the toolbar's buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceToolView {
    pub tool: DeviceTool,
    /// "Rotate left".
    pub label: String,
    /// The tooltip: what it does, or why it is disabled.
    pub tip: String,
    pub enabled: bool,
    /// Pressed in: the 3D view and the Tools drawer while they are on.
    pub on: bool,
}

/// The strip about the agent that has the selected device open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceAgentView {
    /// "The agent is using this device", or that the user has control.
    pub message: String,
    /// The user has control: the button sends [`DevicesPaneInput::HandBack`], else
    /// [`DevicesPaneInput::TakeControl`].
    pub held: bool,
    pub action_label: String,
}

/// The question Power off asks, or Return device to the pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceConfirmView {
    /// "Shut down iPhone 17? Its open apps are closed."
    pub message: String,
    /// Sends [`DevicesPaneInput::ConfirmPowerOff`].
    pub confirm_label: String,
    /// Sends [`DevicesPaneInput::CancelPowerOff`].
    pub cancel_label: String,
}

/// That the selected device is on another machine, and what that means for a dev server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceNoticeView {
    pub message: String,
    /// The shell command that forwards a port, to be run on `otd`'s machine.
    pub command: String,
    /// Sends [`DevicesPaneInput::DismissNotice`].
    pub dismiss_label: String,
}

/// How far the 3D view is turned, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeviceTiltView {
    /// About the upright axis: CSS `rotateY`.
    pub yaw: f64,
    /// About the level axis: CSS `rotateX`.
    pub pitch: f64,
}

/// A tab in the pane's strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceTabView {
    /// The device's id.
    pub id: String,
    pub title: String,
    pub selected: bool,
    /// Being started or connected to.
    pub connecting: bool,
    /// "Close tab. The device keeps running."
    pub close_tip: String,
    /// "Return device to the pool", in the tab's menu, for one that is leased: sends
    /// [`DevicesPaneInput::ReturnDevice`].
    pub return_label: Option<String>,
}

/// That a device whose tab was closed stays leased from its pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceKeptView {
    pub device_id: String,
    pub message: String,
    /// Sends [`DevicesPaneInput::ReturnDevice`]; none where that is not this client's to do.
    pub return_label: Option<String>,
    /// Sends [`DevicesPaneInput::DismissKept`].
    pub dismiss_label: String,
}

/// A device in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceChoiceView {
    pub id: String,
    pub name: String,
    /// "iOS 27.3", and the machine or the pool it is on when that is another one: "iOS 27.3 · studio".
    pub detail: String,
    /// "Running", "Starting", "Off" or "Offline"; of a pool "Leased", "Leasing" or "Available".
    pub state_label: String,
    pub state_tone: Tone,
    /// "Start", "Lease", "Attach", or "Show" when it has a tab; empty when its machine is out of reach.
    pub action_label: String,
    pub enabled: bool,
    /// Why it cannot be picked, or why its last start failed.
    pub note: Option<String>,
}

/// The devices of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceGroupView {
    /// "iOS Simulators".
    pub label: String,
    pub devices: Vec<DeviceChoiceView>,
}

/// The list of devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePickerView {
    pub heading: String,
    pub groups: Vec<DeviceGroupView>,
    /// "Looking for devices…", or that there are none.
    pub message: Option<String>,
    /// The kinds that cannot be used and what to do about it, as Settings › Devices says it.
    pub fixes: Vec<DeviceKindRowView>,
    /// Opens Settings › Devices.
    pub settings_label: String,
    pub refresh_label: String,
    pub can_refresh: bool,
    /// Back to the tabs, when there are any.
    pub can_close: bool,
}

/// The selected device's screen: a base64 JPEG and where it is drawn in the area, in points.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceScreenView {
    pub data: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// How thick the bezel around it is.
    pub bezel: f64,
    /// Drawn in perspective, turned this far, while the 3D view is on.
    pub tilt: Option<DeviceTiltView>,
    /// The element of the inspected app to outline.
    pub outline: Option<DeviceOutlineView>,
}

/// What the area says while the selected device has no screen to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceStageView {
    pub message: String,
    /// "Start" or "Try again": sends [`DevicesPaneInput::Connect`].
    pub action_label: Option<String>,
}

/// What the Devices pane draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DevicesPaneView {
    pub tabs: Vec<DeviceTabView>,
    /// The + of the strip: "Open another device".
    pub new_label: String,
    /// The selected device's buttons, in their order; none under the list.
    pub toolbar: Vec<DeviceToolView>,
    /// The thread's agent has the selected device open.
    pub agent: Option<DeviceAgentView>,
    /// The selected device is on another machine; until it is dismissed.
    pub notice: Option<DeviceNoticeView>,
    /// A tab was closed whose device stays leased.
    pub kept: Option<DeviceKeptView>,
    /// Power off was pressed, or Return device to the pool: the question to answer.
    pub confirm: Option<DeviceConfirmView>,
    /// The list, in place of the screen.
    pub picker: Option<DevicePickerView>,
    pub screen: Option<DeviceScreenView>,
    pub stage: Option<DeviceStageView>,
    /// The Tools drawer, while it is open.
    pub drawer: Option<DeviceDrawerView>,
    /// Whether agents may use devices, asked once (`Intent::DevicesSettings` answers it).
    pub setup: Option<DevicesSetupView>,
    /// The device over the chat, while the pane is not on screen. `screen`, `stage`, `agent` and
    /// `error` are its own then.
    pub floating: Option<FloatingDeviceView>,
    /// The button above the composer, in a narrow window.
    pub button: Option<DeviceButtonView>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Streaming {
    device_id: String,
    generation: u64,
    /// What the daemon was last asked for.
    size: HostDeviceSize,
    /// From the stream's `attached`; a resize needs it.
    viewer: Option<u64>,
    /// The helper that is being installed before the screen can show.
    preparing: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Frame {
    data: String,
    width: u32,
    height: u32,
}

/// The Devices pane's model: one, for the thread it was last shown for.
#[derive(Debug, Default)]
pub struct DevicesPaneModel {
    chat_id: Option<ChatId>,
    online: bool,
    /// Starting a device is not this client's to do.
    read_only: bool,
    /// The pane is on screen, this large.
    area: Option<DevicesArea>,
    tabs: Vec<HostDeviceTab>,
    tabs_known: bool,
    /// The thread's tabs are followed.
    subscribed: bool,
    /// Changes to the tabs on their way.
    changing: u32,
    /// The list was asked for with the +.
    picking: bool,
    devices: Option<Vec<HostDevice>>,
    listing: bool,
    /// The devices changed while the list was being read.
    list_again: bool,
    starting: HashSet<String>,
    /// Being shut down from here.
    stopping: HashSet<String>,
    /// Power off was pressed on this device, or its return asked for, and not answered yet.
    confirming: Option<String>,
    /// A leased device whose tab was closed: its id and name.
    kept: Option<(String, String)>,
    /// The devices in the 3D view.
    tilts: HashMap<String, DeviceTiltView>,
    /// Where the pointer that turns the 3D view was last, in the area's points.
    turning: Option<(f64, f64)>,
    /// The device whose stream ended, and why.
    ended: Option<(String, String)>,
    /// Counts the streams, across threads, so that a late item is never taken for another one's.
    generation: u64,
    stream: Option<Streaming>,
    frame: Option<Frame>,
    /// Where the pointer is held down, as fractions of the screen.
    held: Option<(f64, f64)>,
    drawer: Drawer,
    float: Float,
    /// The machines whose notice was dismissed.
    noticed: HashSet<String>,
    error: Option<String>,
}

impl DevicesPaneModel {
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    /// The thread whose tabs these are.
    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        self.chat_id
    }

    /// The pane is on screen.
    #[must_use]
    pub const fn visible(&self) -> bool {
        self.area.is_some()
    }

    /// The thread is on screen, with or without the pane.
    #[must_use]
    pub const fn active(&self) -> bool {
        self.area.is_some() || self.float.watched
    }

    /// Where the device is drawn now: in the pane, else over the chat.
    fn drawn(&self) -> Option<DevicesArea> {
        let floating = self.float.area.filter(|_| self.float.device.is_some());
        self.area.or(floating)
    }

    pub(crate) const fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Follow thread `chat_id` instead. What is known of the devices themselves is kept.
    pub fn retarget(&mut self, chat_id: Option<ChatId>) -> Vec<DevicesPaneCommand> {
        if chat_id == self.chat_id {
            return Vec::new();
        }
        self.area = None;
        self.float.watched = false;
        self.float.area = None;
        let commands = self.settle();
        *self = Self {
            chat_id,
            online: self.online,
            read_only: self.read_only,
            devices: self.devices.take(),
            listing: self.listing,
            list_again: self.list_again,
            starting: std::mem::take(&mut self.starting),
            stopping: std::mem::take(&mut self.stopping),
            generation: self.generation,
            drawer: std::mem::take(&mut self.drawer),
            float: self.float.next(),
            noticed: std::mem::take(&mut self.noticed),
            ..Self::default()
        };
        commands
    }

    /// The connection came or went. Its streams and answers went with it, so a pane on screen asks
    /// for everything again.
    pub(crate) fn set_online(&mut self, online: bool) -> Vec<DevicesPaneCommand> {
        self.online = online;
        self.subscribed = false;
        self.listing = false;
        self.list_again = false;
        self.changing = 0;
        self.starting.clear();
        self.stopping.clear();
        self.confirming = None;
        self.stream = None;
        self.frame = None;
        self.held = None;
        self.ended = None;
        self.drawer.disconnect();
        if online && self.active() {
            self.follow()
        } else {
            Vec::new()
        }
    }

    pub fn update(&mut self, event: DevicesPaneEvent) -> Vec<DevicesPaneCommand> {
        let mut commands = self.take(event);
        let device = self.selected().map(str::to_owned);
        // Over the chat there is no drawer to fill, nor for a device of a pool.
        let pooled = device.as_deref().is_some_and(is_pooled);
        let in_pane = self.frame.is_some() && !self.floats() && !pooled;
        let shows = self.stream.as_ref().filter(|_| in_pane);
        let shows = shows.map(|stream| stream.generation);
        commands.extend(self.drawer.sync(device.as_deref(), shows));
        commands
    }

    fn take(&mut self, event: DevicesPaneEvent) -> Vec<DevicesPaneCommand> {
        match event {
            DevicesPaneEvent::Input(input) => self.input(input),
            DevicesPaneEvent::Tabs(list) => {
                if self.changing > 0 {
                    return Vec::new();
                }
                self.take_tabs(list)
            }
            DevicesPaneEvent::TabsChanged(list) => {
                if self.chat_id != Some(list.chat_id) {
                    return Vec::new();
                }
                self.changing = self.changing.saturating_sub(1);
                if self.changing > 0 {
                    return Vec::new();
                }
                self.take_tabs(list)
            }
            DevicesPaneEvent::TabsFailed { message } => {
                self.error = Some(message);
                self.tabs_known = true;
                // What was shown at once did not happen: read the tabs again.
                self.subscribed = false;
                if self.changing == 0 {
                    return Vec::new();
                }
                self.changing -= 1;
                if self.changing == 0 && self.active() {
                    self.subscribe()
                } else {
                    Vec::new()
                }
            }
            DevicesPaneEvent::Listed(devices) => {
                self.listing = false;
                self.devices = Some(devices);
                let mut commands = if std::mem::take(&mut self.list_again) {
                    self.list()
                } else {
                    Vec::new()
                };
                commands.extend(self.sync());
                commands
            }
            DevicesPaneEvent::ListFailed { message } => {
                self.listing = false;
                self.list_again = false;
                self.error = Some(message);
                Vec::new()
            }
            DevicesPaneEvent::Started(device) => {
                self.starting.remove(&device.id);
                self.note(device);
                self.sync()
            }
            DevicesPaneEvent::StartFailed { device_id, message } => {
                self.starting.remove(&device_id);
                self.error = Some(message);
                let mut commands = self.list();
                commands.extend(self.sync());
                commands
            }
            DevicesPaneEvent::Stopped { device_id } => {
                self.stopping.remove(&device_id);
                let mut devices = self.devices.iter_mut().flatten();
                if let Some(device) = devices.find(|device| device.id == device_id) {
                    device.state = HostDeviceState::Shutdown;
                }
                // A list asked for while it was going down may say it runs.
                self.list_again = self.listing;
                let mut commands = self.list();
                if is_pooled(&device_id) {
                    // Returned: what the tab showed is wiped.
                    self.kept.take_if(|(kept, _)| *kept == device_id);
                    commands.extend(self.close(device_id));
                }
                commands
            }
            DevicesPaneEvent::StopFailed { device_id, message } => {
                self.stopping.remove(&device_id);
                self.error = Some(message);
                self.list()
            }
            DevicesPaneEvent::Stream { generation, item } if self.streams(generation) => {
                self.stream_item(item)
            }
            DevicesPaneEvent::StreamFailed {
                generation,
                message,
            } if self.streams(generation) => self.stream_ended(message),
            DevicesPaneEvent::Stream { .. } | DevicesPaneEvent::StreamFailed { .. } => Vec::new(),
            DevicesPaneEvent::Failed { message } => {
                self.error = Some(message);
                Vec::new()
            }
            DevicesPaneEvent::ControlsRead {
                device_id,
                controls,
            } => self.drawer.controls_read(&device_id, controls),
            DevicesPaneEvent::Inspected {
                device_id,
                inspection,
            } => self.drawer.inspected(&device_id, inspection),
            DevicesPaneEvent::Changed { device_id, result } => {
                self.drawer.changed(&device_id, result)
            }
        }
    }

    fn input(&mut self, input: DevicesPaneInput) -> Vec<DevicesPaneCommand> {
        match input {
            DevicesPaneInput::Show { area } => {
                if self.area.replace(area).is_some() {
                    return self.resize();
                }
                if self.online {
                    self.follow()
                } else {
                    Vec::new()
                }
            }
            DevicesPaneInput::Hide => self.hide(),
            DevicesPaneInput::Resize { area } => {
                if self.area.is_none() {
                    return Vec::new();
                }
                self.area = Some(area);
                self.resize()
            }
            DevicesPaneInput::OpenPicker => {
                self.picking = true;
                self.confirming = None;
                let mut commands = self.sync();
                commands.extend(self.list());
                commands
            }
            DevicesPaneInput::ClosePicker => {
                self.picking = false;
                self.sync()
            }
            DevicesPaneInput::Refresh => self.list(),
            DevicesPaneInput::Pick { device_id } => self.pick(&device_id),
            DevicesPaneInput::SelectTab { device_id } => {
                self.picking = false;
                self.confirming = None;
                self.forget_end(&device_id);
                let mut commands = Vec::new();
                if self.front() != Some(device_id.as_str())
                    && let Some(chat_id) = self.chat_id.filter(|_| self.online)
                    && self.select(&device_id)
                {
                    self.changing += 1;
                    commands.push(DevicesPaneCommand::SelectTab { chat_id, device_id });
                }
                commands.extend(self.sync());
                commands
            }
            DevicesPaneInput::CloseTab { device_id } => {
                let tab = self.tab(&device_id).filter(|_| self.is_leased(&device_id));
                let kept = tab.map(|tab| (device_id.clone(), tab.name.clone()));
                let commands = self.close(device_id);
                self.kept = kept;
                commands
            }
            DevicesPaneInput::ReturnDevice { device_id } => self.give_back(device_id),
            DevicesPaneInput::DismissKept => {
                self.kept = None;
                Vec::new()
            }
            DevicesPaneInput::Connect => {
                let Some(device_id) = self.selected().map(str::to_owned) else {
                    return Vec::new();
                };
                self.forget_end(&device_id);
                if self.is_offline(&device_id) {
                    // Its machine may be back.
                    return self.list();
                }
                let mut commands = self.start_if_off(&device_id);
                commands.extend(self.sync());
                commands
            }
            DevicesPaneInput::TakeControl => self.control(true),
            DevicesPaneInput::HandBack => self.control(false),
            DevicesPaneInput::Tool { tool } => self.press(tool),
            DevicesPaneInput::Drawer { input } => {
                let live = self.online && self.frame.is_some();
                self.drawer.input(input, live)
            }
            DevicesPaneInput::Float { input } => self.float_input(input),
            DevicesPaneInput::ConfirmPowerOff => {
                let Some(device_id) = self.confirming.take() else {
                    return Vec::new();
                };
                if self.power_off_reason(&device_id).is_some()
                    || !self.stopping.insert(device_id.clone())
                {
                    return Vec::new();
                }
                vec![DevicesPaneCommand::Stop { device_id }]
            }
            DevicesPaneInput::CancelPowerOff => {
                self.confirming = None;
                Vec::new()
            }
            DevicesPaneInput::ResetTilt => {
                if self.tilt().is_some()
                    && let Some(tilt) = self.tilt_mut()
                {
                    *tilt = TILT;
                }
                Vec::new()
            }
            DevicesPaneInput::Pointer { phase, x, y } if self.tilt().is_some() => {
                self.turn(phase, x, y);
                Vec::new()
            }
            // Tilted, a point of the area is no point of the screen.
            DevicesPaneInput::Wheel { .. } if self.tilt().is_some() => Vec::new(),
            DevicesPaneInput::Pointer { phase, x, y } => self.pointer(phase, x, y),
            DevicesPaneInput::Wheel {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                let Some(place) = self.place() else {
                    return Vec::new();
                };
                let Some((x, y)) = place.on_screen(x, y) else {
                    return Vec::new();
                };
                self.drawer.touched();
                // The content moves against the wheel.
                self.send(HostDeviceInput::Scroll {
                    x,
                    y,
                    dx: -delta_x / place.width,
                    dy: -delta_y / place.height,
                })
            }
            DevicesPaneInput::Text { text } => {
                if text.is_empty() {
                    return Vec::new();
                }
                self.send(HostDeviceInput::Text { text })
            }
            DevicesPaneInput::Key { key, modifiers } => {
                self.send(HostDeviceInput::Key { key, modifiers })
            }
            DevicesPaneInput::DismissNotice => {
                let host = self.selected().and_then(host_of_device).map(str::to_owned);
                self.noticed.extend(host);
                Vec::new()
            }
            DevicesPaneInput::DismissError => {
                self.error = None;
                Vec::new()
            }
        }
    }

    /// Take the selected device from the agent, or give it back.
    fn control(&mut self, take: bool) -> Vec<DevicesPaneCommand> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online && !self.picking) else {
            return Vec::new();
        };
        let Some(shown) = self.selected().map(str::to_owned) else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.device_id == shown) else {
            return Vec::new();
        };
        let Some(agent) = tab.agent.as_mut().filter(|agent| agent.held != take) else {
            return Vec::new();
        };
        agent.held = take;
        let device_id = tab.device_id.clone();
        // The device is not handed over with a finger on it.
        let mut commands = if take { Vec::new() } else { self.let_go() };
        self.changing += 1;
        commands.push(if take {
            DevicesPaneCommand::TakeControl { chat_id, device_id }
        } else {
            DevicesPaneCommand::HandBack { chat_id, device_id }
        });
        commands
    }

    /// Ask for the tabs, and with a device to draw for the devices and its stream.
    fn follow(&mut self) -> Vec<DevicesPaneCommand> {
        let mut commands = self.subscribe();
        if self.drawn().is_some() {
            commands.extend(self.list());
        }
        commands.extend(self.sync());
        commands
    }

    fn subscribe(&mut self) -> Vec<DevicesPaneCommand> {
        match self.chat_id {
            Some(chat_id) if self.online && !self.subscribed => {
                self.subscribed = true;
                vec![DevicesPaneCommand::SubscribeTabs { chat_id }]
            }
            _ => Vec::new(),
        }
    }

    /// Something left the screen: end what nothing there needs any more.
    fn settle(&mut self) -> Vec<DevicesPaneCommand> {
        let mut commands = self.sync();
        if !self.active() && std::mem::take(&mut self.subscribed) {
            commands.push(DevicesPaneCommand::UnsubscribeTabs);
        }
        commands
    }

    fn hide(&mut self) -> Vec<DevicesPaneCommand> {
        if self.area.take().is_none() {
            return Vec::new();
        }
        self.picking = false;
        self.confirming = None;
        self.turning = None;
        self.settle()
    }

    fn list(&mut self) -> Vec<DevicesPaneCommand> {
        if self.listing || !self.online {
            return Vec::new();
        }
        self.listing = true;
        vec![DevicesPaneCommand::List]
    }

    fn take_tabs(&mut self, list: HostDeviceTabs) -> Vec<DevicesPaneCommand> {
        if self.chat_id != Some(list.chat_id) {
            return Vec::new();
        }
        self.tabs = list.tabs;
        self.tabs_known = true;
        // An agent starts devices too: a list from before says they are off.
        let agents = self.tabs.iter().filter(|tab| tab.agent.is_some());
        let stale = agents
            .map(|tab| tab.device_id.as_str())
            .any(|id| self.device(id).is_none() || self.is_off(id));
        let mut commands = self.float_tabs();
        commands.extend(self.sync());
        if stale && self.drawn().is_some() {
            commands.extend(self.list());
        }
        commands
    }

    fn tab(&self, device_id: &str) -> Option<&HostDeviceTab> {
        self.tabs.iter().find(|tab| tab.device_id == device_id)
    }

    /// The tab the pane shows, or would show.
    fn front(&self) -> Option<&str> {
        let tab = self.tabs.iter().find(|tab| tab.selected)?;
        Some(&tab.device_id)
    }

    /// The tab on show: the floating device's, else the pane's.
    fn shown(&self) -> Option<&HostDeviceTab> {
        let floating = self.float.device.as_ref().filter(|_| self.floats());
        match floating {
            Some(device_id) => self.tab(device_id),
            None => self.tabs.iter().find(|tab| tab.selected),
        }
    }

    /// Its device.
    fn selected(&self) -> Option<&str> {
        self.shown().map(|tab| tab.device_id.as_str())
    }

    /// Show a tab, if there is one of the device.
    fn select(&mut self, device_id: &str) -> bool {
        if !self.tabs.iter().any(|tab| tab.device_id == device_id) {
            return false;
        }
        for tab in &mut self.tabs {
            tab.selected = tab.device_id == device_id;
        }
        true
    }

    fn device(&self, device_id: &str) -> Option<&HostDevice> {
        let mut devices = self.devices.iter().flatten();
        devices.find(|device| device.id == device_id)
    }

    fn is_off(&self, device_id: &str) -> bool {
        self.device(device_id)
            .is_some_and(|device| device.state == HostDeviceState::Shutdown)
    }

    /// Its machine cannot be reached.
    fn is_offline(&self, device_id: &str) -> bool {
        self.device(device_id).is_some_and(|device| device.offline)
    }

    /// It is leased from a pool now, or about to be.
    fn is_leased(&self, device_id: &str) -> bool {
        let streams = self
            .stream
            .as_ref()
            .is_some_and(|s| s.device_id == device_id);
        let on = |device: &HostDevice| device.state != HostDeviceState::Shutdown;
        is_pooled(device_id)
            && !self.stopping.contains(device_id)
            && (streams
                || self.starting.contains(device_id)
                || self.device(device_id).is_some_and(on))
    }

    /// Return a leased device to its pool. From its tab it is asked first; the word that its tab was
    /// closed says already what is lost.
    fn give_back(&mut self, device_id: String) -> Vec<DevicesPaneCommand> {
        if !self.online || self.read_only || !self.is_leased(&device_id) {
            return Vec::new();
        }
        if self.kept.take_if(|(kept, _)| *kept == device_id).is_some() {
            self.stopping.insert(device_id.clone());
            return vec![DevicesPaneCommand::Stop { device_id }];
        }
        self.confirming = self.tab(&device_id).is_some().then_some(device_id);
        Vec::new()
    }

    /// Take what the daemon says of a device now.
    fn note(&mut self, device: HostDevice) {
        let mut devices = self.devices.iter_mut().flatten();
        if let Some(known) = devices.find(|known| known.id == device.id) {
            *known = device;
        }
    }

    fn forget_end(&mut self, device_id: &str) {
        self.ended.take_if(|(ended, _)| ended == device_id);
    }

    fn start_if_off(&mut self, device_id: &str) -> Vec<DevicesPaneCommand> {
        if !self.is_off(device_id) || self.read_only || !self.starting.insert(device_id.to_owned())
        {
            return Vec::new();
        }
        vec![DevicesPaneCommand::Start {
            device_id: device_id.to_owned(),
        }]
    }

    fn pick(&mut self, device_id: &str) -> Vec<DevicesPaneCommand> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let Some(device) = self.device(device_id).cloned() else {
            return Vec::new();
        };
        if !self.row(&device).enabled {
            return Vec::new();
        }
        self.picking = false;
        self.kept.take_if(|(kept, _)| kept == device_id);
        self.forget_end(device_id);
        if !self.select(device_id) {
            self.tabs.push(HostDeviceTab {
                device_id: device.id.clone(),
                name: device.name.clone(),
                kind: device.kind,
                selected: false,
                agent: None,
            });
            self.select(device_id);
        }
        self.changing += 1;
        let mut commands = vec![DevicesPaneCommand::OpenTab {
            chat_id,
            device_id: device.id,
            name: device.name,
            kind: device.kind,
        }];
        commands.extend(self.start_if_off(device_id));
        commands.extend(self.sync());
        commands
    }

    fn close(&mut self, device_id: String) -> Vec<DevicesPaneCommand> {
        let Some(chat_id) = self.chat_id.filter(|_| self.online) else {
            return Vec::new();
        };
        let Some(index) = self.tabs.iter().position(|tab| tab.device_id == device_id) else {
            return Vec::new();
        };
        let closed = self.tabs.remove(index);
        // The tab after it, else the one before, as the daemon picks.
        if closed.selected
            && let Some(next) = self.tabs.get(index).or_else(|| self.tabs.last())
        {
            let next = next.device_id.clone();
            self.select(&next);
        }
        self.forget_end(&device_id);
        self.tilts.remove(&device_id);
        self.confirming.take_if(|asked| *asked == device_id);
        self.changing += 1;
        let mut commands = self.sync();
        commands.push(DevicesPaneCommand::CloseTab { chat_id, device_id });
        if self.tabs.is_empty() {
            // The list takes the tabs' place.
            commands.extend(self.list());
        }
        commands
    }

    /// The device to stream now.
    fn wanted(&self) -> Option<&str> {
        if self.drawn().is_none() || !self.online || self.picking {
            return None;
        }
        let device_id = self.selected()?;
        let streams = self.stream.as_ref().map(|stream| stream.device_id.as_str());
        let ended = self.ended.as_ref().is_some_and(|(id, _)| id == device_id);
        if ended || self.starting.contains(device_id) {
            return None;
        }
        // A list read before the device started says it is off; its stream knows better.
        (streams == Some(device_id) || !self.is_off(device_id)).then_some(device_id)
    }

    /// Stream what should be, and nothing else.
    fn sync(&mut self) -> Vec<DevicesPaneCommand> {
        let wanted = self.wanted().map(str::to_owned);
        let streams = self.stream.as_ref().map(|stream| &stream.device_id);
        if wanted.as_ref() == streams {
            return Vec::new();
        }
        // The device is not left with a finger on it.
        let mut commands = self.let_go();
        self.frame = None;
        let streamed = self.stream.take().is_some();
        if let (Some(device_id), Some(area)) = (wanted, self.drawn()) {
            self.generation += 1;
            let stream = Streaming {
                device_id,
                generation: self.generation,
                size: area.frame_size(),
                viewer: None,
                preparing: None,
            };
            commands.push(DevicesPaneCommand::Stream {
                device_id: stream.device_id.clone(),
                generation: stream.generation,
                size: stream.size,
            });
            self.stream = Some(stream);
        } else if streamed {
            commands.push(DevicesPaneCommand::Unstream);
        }
        commands
    }

    fn resize(&mut self) -> Vec<DevicesPaneCommand> {
        let (Some(area), Some(stream)) = (self.drawn(), &mut self.stream) else {
            return Vec::new();
        };
        let size = area.frame_size();
        // Before the stream is attached there is nothing to name: it is resized then.
        let Some(viewer) = stream.viewer.filter(|_| stream.size != size) else {
            return Vec::new();
        };
        stream.size = size;
        vec![DevicesPaneCommand::Resize { viewer, size }]
    }

    fn streams(&self, generation: u64) -> bool {
        let stream = self.stream.as_ref();
        stream.is_some_and(|stream| stream.generation == generation)
    }

    fn stream_item(&mut self, item: HostDeviceStream) -> Vec<DevicesPaneCommand> {
        match item {
            HostDeviceStream::Attached { viewer } => {
                if let Some(stream) = &mut self.stream {
                    stream.viewer = Some(viewer);
                }
                self.resize()
            }
            HostDeviceStream::State { device } => {
                self.note(device);
                Vec::new()
            }
            HostDeviceStream::Preparing { message } => {
                if let Some(stream) = &mut self.stream {
                    stream.preparing = Some(message);
                }
                Vec::new()
            }
            HostDeviceStream::Frame {
                data,
                width,
                height,
                ..
            } => {
                self.frame = Some(Frame {
                    data,
                    width,
                    height,
                });
                Vec::new()
            }
            HostDeviceStream::Closed { reason } => self.stream_ended(reason),
        }
    }

    /// The screen is gone. It is not tried again by itself; the list says whether the device is off.
    fn stream_ended(&mut self, reason: String) -> Vec<DevicesPaneCommand> {
        self.held = None;
        self.frame = None;
        if let Some(stream) = self.stream.take() {
            self.ended = Some((stream.device_id, reason));
        }
        self.list()
    }

    /// Where the screen is drawn, while it is.
    fn place(&self) -> Option<Place> {
        let frame = self.frame.as_ref()?;
        Some(self.drawn()?.place(frame.width, frame.height))
    }

    /// Input for the device on show, once its screen shows.
    fn send(&self, input: HostDeviceInput) -> Vec<DevicesPaneCommand> {
        match &self.stream {
            Some(stream) if self.frame.is_some() => vec![DevicesPaneCommand::Input {
                device_id: stream.device_id.clone(),
                input,
            }],
            _ => Vec::new(),
        }
    }

    fn pointer(&mut self, phase: HostDeviceTouch, x: f64, y: f64) -> Vec<DevicesPaneCommand> {
        let Some(place) = self.place() else {
            return Vec::new();
        };
        let at = match phase {
            HostDeviceTouch::Down => place.on_screen(x, y),
            HostDeviceTouch::Move | HostDeviceTouch::Up => self.held.map(|_| {
                let (x, y) = place.fraction(x, y);
                (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
            }),
        };
        let Some((x, y)) = at else {
            return Vec::new();
        };
        if phase == HostDeviceTouch::Move && self.held == Some((x, y)) {
            return Vec::new();
        }
        if phase == HostDeviceTouch::Down {
            self.drawer.touched();
        }
        self.held = (phase != HostDeviceTouch::Up).then_some((x, y));
        self.send(HostDeviceInput::Touch { phase, x, y })
    }

    /// Why a button of the toolbar cannot be used on this tab's device now, if it cannot: what the
    /// device never does first, then what it does not do at the moment.
    fn reason(&self, tab: &HostDeviceTab, tool: DeviceTool) -> Option<String> {
        if is_pooled(&tab.device_id) {
            return Some("Not for a device of a pool: only agents have its tools".to_owned());
        }
        let ios = tab.kind == HostDeviceKind::IosSimulator;
        let foldable = self
            .device(&tab.device_id)
            .is_some_and(|device| device.foldable == Some(true));
        let never = match tool {
            DeviceTool::Back if ios => "An iOS Simulator has no Back button",
            DeviceTool::Fold | DeviceTool::Unfold if !foldable => {
                return Some(format!("{} does not fold", tab.name));
            }
            DeviceTool::Fold | DeviceTool::Unfold if ios => {
                "Only Android emulators can be folded from here"
            }
            DeviceTool::Fold | DeviceTool::Unfold
                if tab.kind == HostDeviceKind::AndroidPhysical =>
            {
                "A phone is folded by hand"
            }
            // It opens and closes whatever the device does, and says itself what it waits for.
            DeviceTool::Tools => return None,
            DeviceTool::Float if !self.float.wide => {
                "The window is too narrow for a device over the chat"
            }
            DeviceTool::Float => return None,
            DeviceTool::PowerOff => {
                return if tab.kind == HostDeviceKind::AndroidPhysical {
                    Some("A phone is turned off by hand".to_owned())
                } else {
                    self.power_off_reason(&tab.device_id)
                };
            }
            _ => {
                return (self.frame.is_none())
                    .then(|| format!("The screen of {} is not on show", tab.name));
            }
        };
        Some(never.to_owned())
    }

    fn power_off_reason(&self, device_id: &str) -> Option<String> {
        let reason = if self.stream.is_none() && self.is_offline(device_id) {
            "Its machine cannot be reached"
        } else if self.read_only {
            "Only the computer it is on can shut it down"
        } else if self.stopping.contains(device_id) {
            "It is shutting down"
        } else if self.starting.contains(device_id) {
            "It is being started"
        } else if self.stream.is_none() && self.is_off(device_id) {
            "It is off"
        } else {
            return None;
        };
        Some(reason.to_owned())
    }

    /// The tab the toolbar is for; none under the list.
    fn toolbar_tab(&self) -> Option<&HostDeviceTab> {
        self.shown().filter(|_| !self.picking)
    }

    fn toolbar(&self) -> Vec<DeviceToolView> {
        let Some(tab) = self.toolbar_tab() else {
            return Vec::new();
        };
        let tools = DeviceTool::ALL.into_iter().map(|tool| {
            let reason = self.reason(tab, tool);
            let on = match tool {
                DeviceTool::ThreeD => self.tilts.contains_key(&tab.device_id),
                DeviceTool::Tools => self.drawer.open,
                _ => false,
            };
            let turns = matches!(tool, DeviceTool::RotateLeft | DeviceTool::RotateRight);
            let tip = match tool {
                DeviceTool::ThreeD if on => "Back to the flat view".to_owned(),
                DeviceTool::Tools if on => "Close the tools".to_owned(),
                DeviceTool::Tools => "Tools: inspect the app and change settings".to_owned(),
                DeviceTool::ThreeD => "3D view: drag to turn, double-click to reset".to_owned(),
                _ if turns && tab.kind == HostDeviceKind::AndroidPhysical => {
                    format!("{}. Switches auto-rotate off on the phone.", tool.label())
                }
                _ => tool.label().to_owned(),
            };
            DeviceToolView {
                tool,
                label: tool.label().to_owned(),
                enabled: reason.is_none(),
                tip: reason.unwrap_or(tip),
                on,
            }
        });
        tools.collect()
    }

    fn press(&mut self, tool: DeviceTool) -> Vec<DevicesPaneCommand> {
        let Some(tab) = self.toolbar_tab() else {
            return Vec::new();
        };
        if !self.online || self.reason(tab, tool).is_some() {
            return Vec::new();
        }
        let device_id = tab.device_id.clone();
        let button = |button| DevicesPaneCommand::Button {
            device_id: device_id.clone(),
            button,
        };
        let rotate = |rotation| DevicesPaneCommand::Rotate {
            device_id: device_id.clone(),
            rotation,
        };
        let command = match tool {
            DeviceTool::Home => button(HostDeviceButton::Home),
            DeviceTool::Back => button(HostDeviceButton::Back),
            DeviceTool::Recents => button(HostDeviceButton::Recents),
            DeviceTool::RotateLeft => rotate(HostDeviceRotation::Left),
            DeviceTool::RotateRight => rotate(HostDeviceRotation::Right),
            DeviceTool::Fold | DeviceTool::Unfold => DevicesPaneCommand::Fold {
                device_id,
                folded: tool == DeviceTool::Fold,
            },
            DeviceTool::ThreeD => {
                self.turning = None;
                let commands = self.let_go();
                if self.tilts.remove(&device_id).is_none() {
                    self.tilts.insert(device_id, TILT);
                }
                return commands;
            }
            DeviceTool::PowerOff => {
                self.confirming = Some(device_id);
                return Vec::new();
            }
            DeviceTool::Tools => {
                self.drawer.open = !self.drawer.open;
                self.drawer.touched();
                return Vec::new();
            }
            DeviceTool::Float => {
                self.float_over_chat(device_id);
                return Vec::new();
            }
        };
        vec![command]
    }

    /// How the screen on show is tilted, in the 3D view. Over the chat it is always flat.
    fn tilt(&self) -> Option<DeviceTiltView> {
        self.frame.as_ref().filter(|_| !self.floats())?;
        self.tilts.get(self.selected()?).copied()
    }

    fn tilt_mut(&mut self) -> Option<&mut DeviceTiltView> {
        let selected = self.selected()?.to_owned();
        self.tilts.get_mut(&selected)
    }

    /// Turn the 3D view with the pointer.
    fn turn(&mut self, phase: HostDeviceTouch, x: f64, y: f64) {
        let from = match phase {
            HostDeviceTouch::Down => (x, y),
            HostDeviceTouch::Move | HostDeviceTouch::Up => match self.turning {
                Some(from) => from,
                None => return,
            },
        };
        self.turning = (phase != HostDeviceTouch::Up).then_some((x, y));
        if let Some(tilt) = self.tilt_mut() {
            let within = |degrees: f64| degrees.clamp(-MOST_TILT, MOST_TILT);
            tilt.yaw = within(tilt.yaw + (x - from.0) * TILT_SPEED);
            tilt.pitch = within(tilt.pitch - (y - from.1) * TILT_SPEED);
        }
    }

    fn let_go(&mut self) -> Vec<DevicesPaneCommand> {
        let Some((x, y)) = self.held.take() else {
            return Vec::new();
        };
        self.send(HostDeviceInput::Touch {
            phase: HostDeviceTouch::Up,
            x,
            y,
        })
    }

    fn row(&self, device: &HostDevice) -> DeviceChoiceView {
        let system = match device.kind {
            HostDeviceKind::IosSimulator => "iOS",
            HostDeviceKind::AndroidEmulator | HostDeviceKind::AndroidPhysical => "Android",
        };
        let state = if self.starting.contains(&device.id) {
            HostDeviceState::Booting
        } else {
            device.state
        };
        let stopping = self.stopping.contains(&device.id);
        let pool = pool_of_device(&device.id);
        let place = device.host.as_deref().or(pool);
        let (state_label, state_tone) = match state {
            _ if device.offline => ("Offline", Tone::Neutral),
            _ if stopping && pool.is_some() => ("Returning", Tone::Active),
            _ if stopping => ("Shutting down", Tone::Active),
            HostDeviceState::Shutdown if pool.is_some() => ("Available", Tone::Neutral),
            HostDeviceState::Booting if pool.is_some() => ("Leasing", Tone::Active),
            HostDeviceState::Booted if pool.is_some() => ("Leased", Tone::Success),
            HostDeviceState::Shutdown => ("Off", Tone::Neutral),
            HostDeviceState::Booting => ("Starting", Tone::Active),
            HostDeviceState::Booted => ("Running", Tone::Success),
        };
        let off = state == HostDeviceState::Shutdown;
        // A phone's problem is that it cannot be reached; a start that failed can be tried again.
        let unusable = device.offline
            || device.kind == HostDeviceKind::AndroidPhysical && device.problem.is_some();
        let note = if off && self.read_only && !device.offline {
            Some(if pool.is_some() {
                "Only the computer OpenThrottle runs on can lease it".to_owned()
            } else if device.host.is_some() {
                "Only the computer OpenThrottle runs on can start it".to_owned()
            } else {
                "Only the computer it is on can start it".to_owned()
            })
        } else {
            device.problem.clone()
        };
        let has_tab = self.tabs.iter().any(|tab| tab.device_id == device.id);
        DeviceChoiceView {
            id: device.id.clone(),
            name: device.name.clone(),
            detail: match (&device.os_version, place) {
                (Some(version), Some(host)) => format!("{system} {version} · {host}"),
                (Some(version), None) => format!("{system} {version}"),
                (None, Some(host)) => format!("{system} · {host}"),
                (None, None) => system.to_owned(),
            },
            state_label: state_label.to_owned(),
            state_tone,
            action_label: if device.offline {
                ""
            } else if off && pool.is_some() {
                "Lease"
            } else if off {
                "Start"
            } else if has_tab {
                "Show"
            } else {
                "Attach"
            }
            .to_owned(),
            enabled: self.online && !unusable && !stopping && !(off && self.read_only),
            note,
        }
    }

    fn picker(&self) -> DevicePickerView {
        let kinds = [
            (HostDeviceKind::IosSimulator, "iOS Simulators"),
            (HostDeviceKind::AndroidEmulator, "Android emulators"),
            (HostDeviceKind::AndroidPhysical, "Android devices"),
        ];
        let mut groups = Vec::new();
        for (kind, label) in kinds {
            let devices = self.devices.iter().flatten();
            let of_kind = devices.filter(|device| device.kind == kind);
            let mut devices: Vec<_> = of_kind.map(|device| self.row(device)).collect();
            if self.read_only {
                // Most of a Mac's simulators are off, and a client that cannot start them would have to
                // look for the one that runs.
                devices.sort_by_key(|device| !device.enabled);
            }
            if !devices.is_empty() {
                groups.push(DeviceGroupView {
                    label: label.to_owned(),
                    devices,
                });
            }
        }
        if self.read_only {
            groups.sort_by_key(|group| !group.devices.iter().any(|device| device.enabled));
        }
        let message = match &self.devices {
            None if self.listing => Some("Looking for devices…"),
            Some(devices) if devices.is_empty() => Some("No simulators, emulators or phones found"),
            _ => None,
        };
        DevicePickerView {
            heading: "Open a device".to_owned(),
            groups,
            message: message.map(str::to_owned),
            fixes: Vec::new(),
            settings_label: "Open Settings › Devices".to_owned(),
            refresh_label: if self.listing {
                "Refreshing…"
            } else {
                "Refresh"
            }
            .to_owned(),
            can_refresh: self.online && !self.listing,
            can_close: !self.tabs.is_empty(),
        }
    }

    fn stage(&self) -> DeviceStageView {
        let Some(tab) = self.shown() else {
            return DeviceStageView {
                message: "Loading…".to_owned(),
                action_label: None,
            };
        };
        let (id, name) = (&tab.device_id, &tab.name);
        let ended = self.ended.as_ref().filter(|(ended, _)| ended == id);
        let booting = |device: &HostDevice| device.state == HostDeviceState::Booting;
        let pool = pool_of_device(id);
        let (message, action) = if let Some(pool) = pool.filter(|_| self.stopping.contains(id)) {
            (format!("Returning {name} to {pool}…"), None)
        } else if let Some(pool) = pool.filter(|_| self.starting.contains(id)) {
            // A pool makes the device first, or has to wait for a free worker.
            let message = format!("Leasing {name} from {pool}… This can take a few minutes.");
            (message, None)
        } else if self.stopping.contains(id) {
            (format!("Shutting down {name}…"), None)
        } else if self.starting.contains(id) {
            (format!("Starting {name}…"), None)
        } else if self.stream.is_none() && self.is_offline(id) {
            let problem = self.device(id).and_then(|device| device.problem.as_deref());
            let problem = problem.unwrap_or("its machine cannot be reached");
            let again = (!self.listing).then_some("Try again");
            (format!("{name} is offline: {problem}"), again)
        } else if self.stream.is_none() && self.is_off(id) {
            // Why its last start failed, if it did.
            let problem = self.device(id).and_then(|device| device.problem.as_ref());
            let message = match problem {
                Some(problem) if pool.is_some() => format!("{name} was not leased: {problem}"),
                None if pool.is_some() => format!("{name} is not leased"),
                Some(problem) => format!("{name} did not start: {problem}"),
                None => format!("{name} is off"),
            };
            let start = if pool.is_some() { "Lease" } else { "Start" };
            (message, (!self.read_only).then_some(start))
        } else if let Some((_, reason)) = ended {
            (format!("{name}: {reason}"), Some("Try again"))
        } else if self.device(id).is_some_and(booting) {
            (format!("Starting {name}…"), None)
        } else if let Some(message) = self.stream.as_ref().and_then(|s| s.preparing.as_ref()) {
            (message.clone(), None)
        } else {
            (format!("Connecting to {name}…"), None)
        };
        DeviceStageView {
            message,
            action_label: action.map(str::to_owned),
        }
    }

    fn agent(&self) -> Option<DeviceAgentView> {
        let held = self.toolbar_tab()?.agent?.held;
        let (message, action_label) = if held {
            (
                "You have control: the agent waits until you hand the device back",
                "Hand back",
            )
        } else {
            ("The agent is using this device", "Take control")
        };
        Some(DeviceAgentView {
            message: message.to_owned(),
            held,
            action_label: action_label.to_owned(),
        })
    }

    fn notice(&self) -> Option<DeviceNoticeView> {
        let host = host_of_device(&self.toolbar_tab()?.device_id)?;
        if self.noticed.contains(host) {
            return None;
        }
        Some(DeviceNoticeView {
            message: format!(
                "On this device localhost is {host}. To open a dev server of the computer \
                 OpenThrottle runs on, forward its port from a terminal there:"
            ),
            command: forward_command(host),
            dismiss_label: "Dismiss".to_owned(),
        })
    }

    fn kept(&self) -> Option<DeviceKeptView> {
        let (device_id, name) = self.kept.as_ref()?;
        let pool = pool_of_device(device_id)?;
        Some(DeviceKeptView {
            device_id: device_id.clone(),
            message: format!(
                "{name} stays leased from {pool}. Returning it wipes its apps and data."
            ),
            return_label: (!self.read_only).then(|| RETURN.to_owned()),
            dismiss_label: "Dismiss".to_owned(),
        })
    }

    fn tab_views(&self) -> Vec<DeviceTabView> {
        let tabs = self.tabs.iter().map(|tab| {
            let id = &tab.device_id;
            let streams = self.stream.as_ref().is_some_and(|s| s.device_id == *id);
            DeviceTabView {
                id: id.clone(),
                title: title(tab),
                selected: tab.selected && !self.picking,
                connecting: self.starting.contains(id) || (streams && self.frame.is_none()),
                close_tip: if is_pooled(id) {
                    "Close tab. The device stays leased."
                } else {
                    "Close tab. The device keeps running."
                }
                .to_owned(),
                return_label: (self.online && !self.read_only && self.is_leased(id))
                    .then(|| RETURN.to_owned()),
            }
        });
        tabs.collect()
    }

    /// The pane, but for what Settings › Devices knows ([`DevicePickerView::fixes`] and
    /// [`DevicesPaneView::setup`]), which the app adds.
    #[must_use]
    pub fn view(&self) -> DevicesPaneView {
        let picks = self.picking || (self.tabs_known && self.tabs.is_empty());
        let screen = self.place().zip(self.frame.as_ref()).filter(|_| !picks);
        let screen = screen.map(|(place, frame)| DeviceScreenView {
            data: frame.data.clone(),
            x: place.x,
            y: place.y,
            width: place.width,
            height: place.height,
            bezel: self.drawn().map_or(BEZEL, |area| area.edges().0),
            tilt: self.tilt(),
            outline: (!self.floats())
                .then(|| self.drawer.outline(place.width, place.height))
                .flatten(),
        });
        let drawn = self.toolbar_tab().filter(|tab| !is_pooled(&tab.device_id));
        let drawer = drawn.and_then(|tab| {
            let hidden = self.frame.is_none();
            let waiting = hidden.then(|| format!("The screen of {} is not on show", tab.name));
            self.drawer.view(waiting)
        });
        let asked = self.confirming.as_ref();
        let asked = asked.and_then(|id| self.tabs.iter().find(|tab| tab.device_id == *id));
        DevicesPaneView {
            toolbar: self.toolbar(),
            agent: self.agent(),
            notice: self.notice(),
            kept: self.kept(),
            confirm: asked.map(|tab| {
                let (message, confirm_label) = match pool_of_device(&tab.device_id) {
                    Some(pool) => (
                        format!(
                            "Return {} to {pool}? The pool wipes its apps and data.",
                            tab.name
                        ),
                        "Return",
                    ),
                    None => (
                        format!("Shut down {}? Its open apps are closed.", tab.name),
                        "Shut down",
                    ),
                };
                DeviceConfirmView {
                    message,
                    confirm_label: confirm_label.to_owned(),
                    cancel_label: "Cancel".to_owned(),
                }
            }),
            tabs: self.tab_views(),
            new_label: "Open another device".to_owned(),
            stage: (!picks && screen.is_none()).then(|| self.stage()),
            picker: picks.then(|| self.picker()),
            screen,
            drawer,
            setup: None,
            floating: self.floating(),
            button: self.button(),
            error: self.error.clone(),
        }
    }
}

/// What the tab of a leased device offers.
const RETURN: &str = "Return device to the pool";

/// The device is leased from a Simlock pool.
fn is_pooled(device_id: &str) -> bool {
    pool_of_device(device_id).is_some()
}

/// A device's name, with the machine or the pool it is on when that is another one.
fn title(tab: &HostDeviceTab) -> String {
    match host_of_device(&tab.device_id).or_else(|| pool_of_device(&tab.device_id)) {
        Some(place) => format!("{} · {place}", tab.name),
        None => tab.name.clone(),
    }
}

/// What makes port 3000 of `otd`'s machine port 3000 of `host`, an alias or `user@host[:port]`.
fn forward_command(host: &str) -> String {
    const FORWARD: &str = "ssh -R 3000:localhost:3000";
    match host.rsplit_once(':') {
        // An IPv6 address without a port has colons of its own, inside brackets.
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => {
            format!("{FORWARD} -p {port} {}", name.replace(['[', ']'], ""))
        }
        _ => format!("{FORWARD} {}", host.replace(['[', ']'], "")),
    }
}

#[cfg(test)]
mod tests;
