//! Watching an agent's browser tabs (plan 01a27bad): the tabs a thread's (or a loop run's)
//! `ot-mcp --browser` reported to `otd` (`browser.agentTabs.subscribe`), and the selected one's
//! frames (`browser.agentTabs.stream`), which otd sends as a viewer: the agent keeps the page.
//!
//! **Where it shows.** A thread's agent tabs float over the chat as one small preview by default
//! ([`AgentTabsView::floating`]): the title, the host, the latest frame (the driver hands on at
//! most one every [`FRAME_INTERVAL`]), a picker when there are several tabs, Collapse, Close and
//! **Open in Browser pane**. It sits in a corner of the conversation, above the composer, and is
//! dragged to another ([`AgentTabsInput::MoveTo`]). With Settings › Browser's Agent tabs on
//! "Browser or Devices pane" (`browser.agentTabsFloat` off), or once the user opened it there, it is drawn at
//! the top of the thread's Browser pane instead ([`AgentTabsView::docked`]), and a new agent tab
//! opens the pane ([`AgentTabsModel::take_pane_request`]). A loop run's agent tabs are always
//! docked, on its run page ([`AgentTabsSlot::Run`]); they never float.
//!
//! **Only while it shows.** The model follows the owner's tabs between
//! [`AgentTabsInput::Show`] and [`AgentTabsInput::Hide`], and streams the selected tab only while
//! the preview is drawn: not collapsed, not closed, and when docked only while the pane shows.
//!
//! **Close** hides the preview until the agent opens a tab it had not before; collapsing keeps the
//! header, without frames.
//!
//! **Take control.** [`AgentTabsInput::TakeControl`] puts otd's lock on the selected tab
//! (`browser.agentTabs.takeControl`): the agent's input tools refuse it, and the user's mouse,
//! wheel and keys on the page area ([`AgentTabsInput::Page`]) go to it through
//! `browser.agentTabs.input`, turned from the area's points into the page's own pixels (the frame
//! is drawn contained, centred, at the top). [`AgentTabsInput::HandBack`] releases it. Whether a
//! tab is held is otd's to say: it comes with the tab list.

use std::collections::HashSet;
use std::time::Duration;

use ot_client::{
    BrowserAgentOwner, BrowserAgentTab, BrowserAgentTabs, BrowserInput, BrowserTabStream,
    BrowserViewport,
};

use crate::browser_pane::BrowserFrame;
use crate::client::AgentTabCall;

/// The floating preview's page area, in points. Frames come at most this size.
pub const FLOATING_WIDTH: f64 = 320.0;
pub const FLOATING_HEIGHT: f64 = 200.0;

/// The docked view's page area at most, in points (the Browser pane's top, the run page).
pub const DOCKED_WIDTH: f64 = 640.0;
pub const DOCKED_HEIGHT: f64 = 400.0;

/// The preview's low frame rate: the driver hands on the newest frame at most this often.
pub const FRAME_INTERVAL: Duration = Duration::from_millis(250);

/// Which of the app's agent-tab watchers: the thread on screen's, or the run page's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentTabsSlot {
    Thread,
    Run,
}

/// A corner of the conversation the floating preview sits in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PreviewCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl PreviewCorner {
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    /// The class suffix the UI places it with (`top-left`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    /// The corner across from it: where a second preview goes when both are in the same one.
    #[must_use]
    pub const fn beside(self) -> Self {
        match self {
            Self::TopLeft => Self::TopRight,
            Self::TopRight => Self::TopLeft,
            Self::BottomLeft => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
        }
    }

    /// The corner nearest a point at `x`, `y` of a `width` × `height` area: where a drag let go.
    #[must_use]
    pub fn nearest(x: f64, y: f64, width: f64, height: f64) -> Self {
        let left = x < width / 2.0;
        let top = y < height / 2.0;
        match (top, left) {
            (true, true) => Self::TopLeft,
            (true, false) => Self::TopRight,
            (false, true) => Self::BottomLeft,
            (false, false) => Self::BottomRight,
        }
    }
}

/// What the user did with the agent's tabs.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentTabsInput {
    /// The screen that draws them is up, at the screen's `scale`; the app names the owner
    /// ([`AgentTabsModel::show`]).
    Show { scale: f64 },
    /// That screen went.
    Hide,
    /// Whether the thread's Browser pane is on screen: a docked preview streams only then.
    PaneShown { shown: bool },
    /// The picker: watch another of the agent's tabs.
    SelectTab { target_id: String },
    /// Collapse the preview to its header, or open it again.
    ToggleCollapsed,
    /// Close the preview until the agent opens another tab.
    Close,
    /// A drag let the preview go nearest `corner`.
    MoveTo { corner: PreviewCorner },
    /// **Open in Browser pane**: draw it at the top of the pane (the app shows the pane).
    OpenInPane,
    /// **Float**: back over the chat.
    Float,
    /// **Take control** of the selected tab.
    TakeControl,
    /// **Hand back** the selected tab to the agent.
    HandBack,
    /// Input on the page area, `width` × `height` points, in its points: sent to a held tab.
    Page {
        input: BrowserInput,
        width: f64,
        height: f64,
    },
}

// `Intent` is `Eq`; the scale is never NaN.
impl Eq for AgentTabsInput {}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentTabsEvent {
    Input(AgentTabsInput),
    /// The owner's agent tabs, now or after a change.
    Tabs(BrowserAgentTabs),
    /// An item of the stream started with `generation`.
    Stream {
        generation: u64,
        item: BrowserTabStream,
    },
    /// The stream started with `generation` could not start or broke off.
    StreamFailed {
        generation: u64,
        message: String,
    },
    /// The tabs could not be followed.
    Failed {
        message: String,
    },
    /// Taking control, handing back or input failed.
    CallFailed {
        message: String,
    },
}

/// What the model asks the driver to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentTabsCommand {
    /// Follow `owner`'s agent tabs, replacing any earlier follow of this slot.
    Subscribe {
        owner: BrowserAgentOwner,
    },
    Unsubscribe,
    /// Watch one, replacing any earlier stream of this slot; items come back with `generation`.
    Stream {
        owner: BrowserAgentOwner,
        target_id: String,
        generation: u64,
        viewport: BrowserViewport,
    },
    Unstream,
    /// `browser.agentTabs.resize` for the stream's `viewer`.
    Resize {
        viewer: u64,
        viewport: BrowserViewport,
    },
    /// Take control, hand back or send input, in the order asked.
    Call(AgentTabCall),
}

// The floats are sizes, never NaN.
impl Eq for AgentTabsCommand {}

/// One of the agent's tabs, in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTabChoice {
    pub target_id: String,
    /// Its title, else its host.
    pub label: String,
    pub selected: bool,
}

/// The preview, wherever it is drawn. Every string is final copy.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentPreviewView {
    /// The page's title, else its host.
    pub title: String,
    /// The page's host (`github.com`), or its address when it has none.
    pub host: String,
    pub url: String,
    /// Every agent tab; the picker shows when there are two or more.
    pub tabs: Vec<AgentTabChoice>,
    /// "Agent tab", "2 agent tabs".
    pub count_label: String,
    pub collapsed: bool,
    pub corner: PreviewCorner,
    /// The newest frame, while streaming.
    pub frame: Option<BrowserFrame>,
    /// Said over the page area with no frame yet ("Connecting…"), or why it cannot be watched.
    pub placeholder: Option<String>,
    /// The page area's size, in points: what the frames are drawn into.
    pub width: f64,
    pub height: f64,
    /// The user has control of the selected tab: its page takes input, and Hand back shows in
    /// place of Take control.
    pub held: bool,
    /// Said under the header: that the user has control, or why taking or handing back failed.
    pub notice: Option<String>,
}

/// What the UI draws: at most one of the two.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentTabsView {
    /// Over the chat.
    pub floating: Option<AgentPreviewView>,
    /// At the top of the thread's Browser pane, or on the run page.
    pub docked: Option<AgentPreviewView>,
}

/// One watcher's state: the thread on screen's, or the run page's.
#[derive(Debug)]
pub struct AgentTabsModel {
    slot: AgentTabsSlot,
    owner: Option<BrowserAgentOwner>,
    visible: bool,
    scale: f64,
    tabs: Vec<BrowserAgentTab>,
    /// Every tab seen since the owner was shown: one not in it is new.
    seen: HashSet<String>,
    selected: Option<String>,
    collapsed: bool,
    closed: bool,
    corner: PreviewCorner,
    /// `browser.agentTabsFloat`.
    float_setting: bool,
    /// The user's Open in Browser pane (`Some(true)`) or Float (`Some(false)`), for this owner.
    docked_choice: Option<bool>,
    pane_shown: bool,
    /// A new agent tab should open the Browser pane.
    pane_request: bool,
    stream: Option<Stream>,
    generation: u64,
    frame: Option<BrowserFrame>,
    error: Option<String>,
    /// Why the last take, hand-back or input failed, until the tabs change.
    call_error: Option<String>,
}

#[derive(Debug)]
struct Stream {
    target_id: String,
    generation: u64,
    viewport: BrowserViewport,
    viewer: Option<u64>,
}

/// Where a frame of a `page_width` × `page_height` page is drawn in a `width` × `height` area:
/// contained, centred across, at the top (the preview's `object-fit` and `object-position`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct FramePlace {
    scale: f64,
    left: f64,
}

impl FramePlace {
    fn new(width: f64, height: f64, page_width: f64, page_height: f64) -> Option<Self> {
        let sides = [width, height, page_width, page_height];
        if !sides.iter().all(|side| side.is_finite() && *side > 0.0) {
            return None;
        }
        let scale = (width / page_width).min(height / page_height);
        Some(Self {
            scale,
            left: (width - page_width * scale) / 2.0,
        })
    }

    /// `input` in the area's points as the page's own pixels.
    fn to_page(self, input: BrowserInput) -> BrowserInput {
        let x_of = |x: f64| (x - self.left) / self.scale;
        let y_of = |y: f64| y / self.scale;
        match input {
            BrowserInput::Mouse {
                event,
                x,
                y,
                button,
                click_count,
                modifiers,
            } => BrowserInput::Mouse {
                event,
                x: x_of(x),
                y: y_of(y),
                button,
                click_count,
                modifiers,
            },
            BrowserInput::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => BrowserInput::Wheel {
                x: x_of(x),
                y: y_of(y),
                delta_x: delta_x / self.scale,
                delta_y: delta_y / self.scale,
                modifiers,
            },
            other => other,
        }
    }
}

/// The host of an http or https `url`, else the address as it is.
fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        url.to_owned()
    } else {
        host.to_owned()
    }
}

fn label_of(tab: &BrowserAgentTab) -> String {
    let title = tab.title.trim();
    if title.is_empty() {
        host_of(&tab.url)
    } else {
        title.to_owned()
    }
}

impl AgentTabsModel {
    #[must_use]
    pub fn new(slot: AgentTabsSlot) -> Self {
        Self {
            slot,
            owner: None,
            visible: false,
            scale: 1.0,
            tabs: Vec::new(),
            seen: HashSet::new(),
            selected: None,
            collapsed: false,
            closed: false,
            corner: PreviewCorner::default(),
            float_setting: true,
            docked_choice: None,
            pane_shown: false,
            pane_request: false,
            stream: None,
            generation: 0,
            frame: None,
            error: None,
            call_error: None,
        }
    }

    #[must_use]
    pub const fn owner(&self) -> Option<BrowserAgentOwner> {
        self.owner
    }

    /// Whether the agent's tabs are drawn in the Browser pane rather than over the chat.
    #[must_use]
    pub fn docked(&self) -> bool {
        match self.slot {
            AgentTabsSlot::Run => true,
            AgentTabsSlot::Thread => self.docked_choice.unwrap_or(!self.float_setting),
        }
    }

    /// Whether a new agent tab asked for the Browser pane since the last call; cleared by it.
    pub fn take_pane_request(&mut self) -> bool {
        std::mem::take(&mut self.pane_request)
    }

    /// `browser.agentTabsFloat` was read or changed.
    pub fn set_float(&mut self, float: bool) -> Vec<AgentTabsCommand> {
        self.float_setting = float;
        self.sync_stream()
    }

    pub fn update(&mut self, event: AgentTabsEvent) -> Vec<AgentTabsCommand> {
        match event {
            AgentTabsEvent::Input(input) => self.input(input),
            AgentTabsEvent::Tabs(list) => self.tabs_changed(list),
            AgentTabsEvent::Stream { generation, item } => self.stream_item(generation, item),
            AgentTabsEvent::StreamFailed {
                generation,
                message,
            } => {
                if self
                    .stream
                    .as_ref()
                    .is_some_and(|s| s.generation == generation)
                {
                    self.stream = None;
                    self.frame = None;
                    self.error = Some(message);
                }
                Vec::new()
            }
            AgentTabsEvent::Failed { message } => {
                self.error = Some(message);
                Vec::new()
            }
            AgentTabsEvent::CallFailed { message } => {
                self.call_error = Some(message);
                Vec::new()
            }
        }
    }

    fn input(&mut self, input: AgentTabsInput) -> Vec<AgentTabsCommand> {
        match input {
            AgentTabsInput::Show { scale } => match self.owner {
                Some(owner) => self.show(owner, scale),
                None => Vec::new(),
            },
            AgentTabsInput::Hide => {
                if !self.visible {
                    return Vec::new();
                }
                self.visible = false;
                let mut commands = vec![AgentTabsCommand::Unsubscribe];
                if self.stream.take().is_some() {
                    commands.push(AgentTabsCommand::Unstream);
                }
                self.frame = None;
                commands
            }
            AgentTabsInput::PaneShown { shown } => {
                self.pane_shown = shown;
                self.sync_stream()
            }
            AgentTabsInput::SelectTab { target_id } => {
                if !self.tabs.iter().any(|tab| tab.target_id == target_id) {
                    return Vec::new();
                }
                self.selected = Some(target_id);
                self.sync_stream()
            }
            AgentTabsInput::ToggleCollapsed => {
                self.collapsed = !self.collapsed;
                self.sync_stream()
            }
            AgentTabsInput::Close => {
                self.closed = true;
                self.sync_stream()
            }
            AgentTabsInput::MoveTo { corner } => {
                self.corner = corner;
                Vec::new()
            }
            AgentTabsInput::OpenInPane => {
                self.docked_choice = Some(true);
                self.closed = false;
                self.collapsed = false;
                self.sync_stream()
            }
            AgentTabsInput::Float => {
                self.docked_choice = Some(false);
                self.closed = false;
                self.sync_stream()
            }
            AgentTabsInput::TakeControl => {
                let (Some(owner), Some(tab)) = (self.owner, self.selected_tab()) else {
                    return Vec::new();
                };
                let target_id = tab.target_id.clone();
                self.call_error = None;
                // The page has to show to be worked in.
                self.collapsed = false;
                self.closed = false;
                let mut commands = vec![AgentTabsCommand::Call(AgentTabCall::TakeControl {
                    owner,
                    target_id,
                })];
                commands.extend(self.sync_stream());
                commands
            }
            AgentTabsInput::HandBack => {
                let (Some(owner), Some(tab)) = (self.owner, self.selected_tab()) else {
                    return Vec::new();
                };
                let target_id = tab.target_id.clone();
                self.call_error = None;
                vec![AgentTabsCommand::Call(AgentTabCall::HandBack {
                    owner,
                    target_id,
                })]
            }
            AgentTabsInput::Page {
                input,
                width,
                height,
            } => self.page_input(input, width, height),
        }
    }

    /// Input on the page area of a held tab, sent in the page's own pixels.
    fn page_input(
        &mut self,
        input: BrowserInput,
        width: f64,
        height: f64,
    ) -> Vec<AgentTabsCommand> {
        let (Some(owner), Some(tab), Some(frame)) =
            (self.owner, self.selected_tab(), self.frame.as_ref())
        else {
            return Vec::new();
        };
        if !tab.held {
            return Vec::new();
        }
        let Some(place) = FramePlace::new(width, height, frame.page_width, frame.page_height)
        else {
            return Vec::new();
        };
        let viewport = BrowserViewport {
            width: frame.page_width,
            height: frame.page_height,
            scale: self.scale,
            mobile: false,
            color_scheme: None,
        };
        vec![AgentTabsCommand::Call(AgentTabCall::Input {
            owner,
            target_id: tab.target_id.clone(),
            viewport,
            input: place.to_page(input),
        })]
    }

    /// The screen that draws `owner`'s agent tabs is up, at `scale`: follow them, moving from
    /// any other owner.
    pub fn show(&mut self, owner: BrowserAgentOwner, scale: f64) -> Vec<AgentTabsCommand> {
        let mut commands = Vec::new();
        if self.owner != Some(owner) {
            commands.extend(self.stop());
            self.reset(owner);
        } else if self.visible && (self.scale - scale).abs() < f64::EPSILON {
            return Vec::new();
        }
        self.scale = if scale.is_finite() && scale > 0.0 {
            scale.min(2.0)
        } else {
            1.0
        };
        if !self.visible {
            self.visible = true;
            commands.push(AgentTabsCommand::Subscribe { owner });
        }
        commands.extend(self.sync_stream());
        commands
    }

    /// Another owner: nothing of the last one's carries over but where the preview sits.
    fn reset(&mut self, owner: BrowserAgentOwner) {
        self.owner = Some(owner);
        self.visible = false;
        self.tabs.clear();
        self.seen.clear();
        self.selected = None;
        self.collapsed = false;
        self.closed = false;
        self.docked_choice = None;
        self.pane_request = false;
        self.frame = None;
        self.error = None;
    }

    fn stop(&mut self) -> Vec<AgentTabsCommand> {
        let mut commands = Vec::new();
        if self.visible {
            commands.push(AgentTabsCommand::Unsubscribe);
        }
        if self.stream.take().is_some() {
            commands.push(AgentTabsCommand::Unstream);
        }
        commands
    }

    fn tabs_changed(&mut self, list: BrowserAgentTabs) -> Vec<AgentTabsCommand> {
        if Some(list.owner) != self.owner || !self.visible {
            return Vec::new();
        }
        let newest_new = list
            .tabs
            .iter()
            .rev()
            .find(|tab| !self.seen.contains(&tab.target_id))
            .map(|tab| tab.target_id.clone());
        self.seen = list.tabs.iter().map(|tab| tab.target_id.clone()).collect();
        if self.tabs != list.tabs {
            self.call_error = None;
        }
        self.tabs = list.tabs;
        if let Some(target_id) = newest_new {
            // The agent opened a tab: watch it, and show the preview again if it was closed.
            self.selected = Some(target_id);
            self.closed = false;
            self.error = None;
            if self.docked() && self.slot == AgentTabsSlot::Thread {
                self.pane_request = true;
            }
        }
        if !self
            .selected
            .as_ref()
            .is_some_and(|id| self.tabs.iter().any(|tab| tab.target_id == *id))
        {
            self.selected = self.tabs.last().map(|tab| tab.target_id.clone());
        }
        self.sync_stream()
    }

    /// The page area's size for where it is drawn.
    fn area(&self) -> (f64, f64) {
        if self.docked() {
            (DOCKED_WIDTH, DOCKED_HEIGHT)
        } else {
            (FLOATING_WIDTH, FLOATING_HEIGHT)
        }
    }

    fn viewport(&self) -> BrowserViewport {
        let (width, height) = self.area();
        BrowserViewport {
            width,
            height,
            scale: self.scale,
            mobile: false,
            color_scheme: None,
        }
    }

    /// Whether the preview is drawn with its page: what streaming needs.
    fn drawn(&self) -> bool {
        if !self.visible || self.tabs.is_empty() {
            return false;
        }
        if self.docked() {
            self.slot == AgentTabsSlot::Run || self.pane_shown
        } else {
            !self.closed && !self.collapsed
        }
    }

    /// Start, move, resize or stop the stream to match what is drawn.
    fn sync_stream(&mut self) -> Vec<AgentTabsCommand> {
        let wanted = self
            .drawn()
            .then(|| self.selected.clone())
            .flatten()
            .zip(self.owner);
        let viewport = self.viewport();
        match (wanted, self.stream.as_mut()) {
            (None, None) => Vec::new(),
            (None, Some(_)) => {
                self.stream = None;
                self.frame = None;
                vec![AgentTabsCommand::Unstream]
            }
            (Some((target_id, _)), Some(stream)) if stream.target_id == target_id => {
                if stream.viewport == viewport {
                    return Vec::new();
                }
                stream.viewport = viewport;
                stream
                    .viewer
                    .map(|viewer| AgentTabsCommand::Resize { viewer, viewport })
                    .into_iter()
                    .collect()
            }
            (Some((target_id, owner)), _) => {
                self.generation += 1;
                self.frame = None;
                self.error = None;
                self.stream = Some(Stream {
                    target_id: target_id.clone(),
                    generation: self.generation,
                    viewport,
                    viewer: None,
                });
                vec![AgentTabsCommand::Stream {
                    owner,
                    target_id,
                    generation: self.generation,
                    viewport,
                }]
            }
        }
    }

    fn stream_item(&mut self, generation: u64, item: BrowserTabStream) -> Vec<AgentTabsCommand> {
        let viewport = self.viewport();
        let Some(stream) = self.stream.as_mut().filter(|s| s.generation == generation) else {
            return Vec::new();
        };
        match item {
            BrowserTabStream::Attached { viewer } => {
                stream.viewer = Some(viewer);
                // The area may have changed while the stream was starting.
                if stream.viewport == viewport {
                    Vec::new()
                } else {
                    stream.viewport = viewport;
                    vec![AgentTabsCommand::Resize { viewer, viewport }]
                }
            }
            BrowserTabStream::State { url, title, .. } => {
                let target_id = stream.target_id.clone();
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.target_id == target_id) {
                    tab.url = url;
                    tab.title = title;
                }
                Vec::new()
            }
            BrowserTabStream::Frame {
                data,
                page_width,
                page_height,
                ..
            } => {
                self.frame = Some(BrowserFrame {
                    data,
                    page_width,
                    page_height,
                });
                Vec::new()
            }
            BrowserTabStream::Closed => {
                self.stream = None;
                self.frame = None;
                Vec::new()
            }
        }
    }

    fn selected_tab(&self) -> Option<&BrowserAgentTab> {
        let id = self.selected.as_ref()?;
        self.tabs.iter().find(|tab| tab.target_id == *id)
    }

    fn preview(&self) -> Option<AgentPreviewView> {
        let tab = self.selected_tab()?;
        let (width, height) = self.area();
        let count = self.tabs.len();
        let placeholder = if self.frame.is_some() {
            None
        } else if let Some(error) = &self.error {
            Some(format!("This tab cannot be watched: {error}"))
        } else {
            Some("Connecting to the agent\u{2019}s tab\u{2026}".to_owned())
        };
        let notice = self.call_error.clone().or_else(|| {
            tab.held.then(|| {
                "You have control. The agent waits until you hand the tab back.".to_owned()
            })
        });
        Some(AgentPreviewView {
            held: tab.held,
            notice,
            title: label_of(tab),
            host: host_of(&tab.url),
            url: tab.url.clone(),
            tabs: self
                .tabs
                .iter()
                .map(|t| AgentTabChoice {
                    target_id: t.target_id.clone(),
                    label: label_of(t),
                    selected: Some(&t.target_id) == self.selected.as_ref(),
                })
                .collect(),
            count_label: if count == 1 {
                "Agent tab".to_owned()
            } else {
                format!("{count} agent tabs")
            },
            collapsed: self.collapsed && !self.docked(),
            corner: self.corner,
            frame: self.frame.clone(),
            placeholder,
            width,
            height,
        })
    }

    /// What `owner_id`'s screen draws: nothing for another owner's, or while closed.
    #[must_use]
    pub fn view(&self, owner: Option<BrowserAgentOwner>) -> AgentTabsView {
        if owner.is_none() || owner != self.owner || !self.visible {
            return AgentTabsView::default();
        }
        let Some(preview) = self.preview() else {
            return AgentTabsView::default();
        };
        if self.docked() {
            AgentTabsView {
                floating: None,
                docked: Some(preview),
            }
        } else if self.closed {
            AgentTabsView::default()
        } else {
            AgentTabsView {
                floating: Some(preview),
                docked: None,
            }
        }
    }
}

#[cfg(test)]
mod tests;
