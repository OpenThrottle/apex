//! A device over the chat (plan 01a2a1bd), and the button that opens the thread's devices on a phone.
//!
//! **What floats.** A device the thread's agent opens, unless Settings › Browser's Agent tabs is on
//! "Browser or Devices pane" (`browser.agentTabsFloat` off): then the Devices pane opens on it instead. A device the
//! user opened floats with the toolbar's Float over chat. One device floats at a time; Open in Devices pane
//! puts it back, and Close only takes it off the chat: its tab stays and the device keeps running.
//!
//! **One stream.** The pane and the floating device share the model, so while the pane is on screen
//! nothing floats. What floats is this client's own choice, and never moves the tab other clients see.
//!
//! **A narrow window** has no room over the chat: [`DeviceButtonView`] stands above the composer instead
//! while the thread has a device open, and opens the pane, which takes the whole width there.

use std::collections::HashSet;

use ot_client::HostDeviceTab;

use super::{
    DeviceTabView, DeviceTool, DeviceToolView, DevicesArea, DevicesPaneCommand, DevicesPaneInput,
    DevicesPaneModel,
};
use crate::agent_preview::PreviewCorner;

/// The toolbar's buttons a floating device keeps, when the device has them.
const TOOLS: [DeviceTool; 3] = [DeviceTool::Home, DeviceTool::Back, DeviceTool::Recents];

/// What happens to the thread's devices outside their pane.
#[derive(Clone, Debug, PartialEq)]
pub enum DeviceFloatInput {
    /// The thread is on screen: follow its devices, so that one its agent opens shows.
    Watch,
    /// The thread left the screen.
    Unwatch,
    /// The floating device is on screen, or its area changed size.
    Show { area: DevicesArea },
    /// It left the screen: collapsed, closed, or the chat went.
    Hide,
    /// Its picker: float another of the thread's devices.
    Select { device_id: String },
    /// Collapse it to its header, or open it again.
    ToggleCollapsed,
    /// Take it off the chat. Its tab stays, and the device keeps running.
    Close,
    /// A drag let it go nearest `corner`.
    MoveTo { corner: PreviewCorner },
    /// **Open in Devices pane**.
    Dock,
    /// The button above a phone's composer ([`DeviceButtonView`]): show the thread's device.
    OpenPane,
}

/// A device floating over the chat. Its screen, its message and its agent are the pane's
/// (`DevicesPaneView`'s `screen`, `stage`, `agent` and `error`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FloatingDeviceView {
    /// "iPhone 17".
    pub title: String,
    /// "The agent is using it".
    pub detail: String,
    /// Every device of the thread, with the floating one selected: the picker, from two on.
    pub devices: Vec<DeviceTabView>,
    pub collapsed: bool,
    pub corner: PreviewCorner,
    /// The screen is wider than high.
    pub landscape: bool,
    /// Home, Back and Recents, as far as the device has them.
    pub tools: Vec<DeviceToolView>,
}

/// The button above the composer in a narrow window, while the thread has a device open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceButtonView {
    /// The device it opens: the agent's, else the tab selected last.
    pub label: String,
    /// "The agent is using it".
    pub detail: String,
    /// An agent uses it now.
    pub live: bool,
}

/// What the model asks of the thread's panes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DevicesPaneRequest {
    /// Show the Devices pane.
    Open,
    /// Show the chat, with the device over it.
    Chat,
}

#[derive(Debug)]
pub(super) struct Float {
    pub(super) watched: bool,
    /// The device over the chat.
    pub(super) device: Option<String>,
    /// It floats because of the setting, not the user's Float over chat.
    by_setting: bool,
    /// The floating device is drawn, this large.
    pub(super) area: Option<DevicesArea>,
    collapsed: bool,
    corner: PreviewCorner,
    /// `browser.agentTabsFloat`.
    over_chat: bool,
    /// The window has room for a device over the chat.
    pub(super) wide: bool,
    /// The devices the agent had open last: one that is not here is new.
    agents: HashSet<String>,
    request: Option<DevicesPaneRequest>,
}

impl Default for Float {
    fn default() -> Self {
        Self {
            watched: false,
            device: None,
            by_setting: false,
            area: None,
            collapsed: false,
            corner: PreviewCorner::default(),
            over_chat: true,
            wide: true,
            agents: HashSet::new(),
            request: None,
        }
    }
}

impl Float {
    /// For another thread: only where a device sits and what the app said carry over.
    pub(super) fn next(&self) -> Self {
        Self {
            corner: self.corner,
            over_chat: self.over_chat,
            wide: self.wide,
            ..Self::default()
        }
    }

    fn put(&mut self, device_id: String, by_setting: bool) {
        self.device = Some(device_id);
        self.by_setting = by_setting;
        self.collapsed = false;
    }
}

fn detail(tab: &HostDeviceTab) -> &'static str {
    match tab.agent {
        Some(agent) if agent.held => "You have control",
        Some(_) => "The agent is using it",
        None => "Open in this thread",
    }
}

impl DevicesPaneModel {
    /// A device is over the chat, rather than in the pane.
    pub(super) const fn floats(&self) -> bool {
        self.area.is_none() && self.float.device.is_some()
    }

    /// Whether the window has room for a device over the chat.
    pub(crate) const fn set_wide(&mut self, wide: bool) {
        self.float.wide = wide;
    }

    /// `browser.agentTabsFloat` was read or changed.
    pub(crate) fn set_float(&mut self, over_chat: bool) -> Vec<DevicesPaneCommand> {
        self.float.over_chat = over_chat;
        if over_chat || !self.float.by_setting {
            return Vec::new();
        }
        // Put there before the setting was read, or before it changed.
        let Some(device_id) = self.float.device.take() else {
            return Vec::new();
        };
        if self.float.watched {
            self.show_agents(device_id)
        } else {
            self.sync()
        }
    }

    /// What the thread's panes should do since the last call; cleared by it.
    pub(crate) const fn take_pane_request(&mut self) -> Option<DevicesPaneRequest> {
        self.float.request.take()
    }

    pub(super) fn float_input(&mut self, input: DeviceFloatInput) -> Vec<DevicesPaneCommand> {
        match input {
            DeviceFloatInput::Watch => {
                self.float.watched = true;
                self.subscribe()
            }
            DeviceFloatInput::Unwatch => {
                self.float.watched = false;
                self.float.area = None;
                self.settle()
            }
            DeviceFloatInput::Show { area } => {
                if self.float.area.replace(area).is_some() {
                    return self.resize();
                }
                let mut commands = if self.devices.is_none() {
                    self.list()
                } else {
                    Vec::new()
                };
                commands.extend(self.sync());
                commands
            }
            DeviceFloatInput::Hide => {
                self.float.area = None;
                self.sync()
            }
            DeviceFloatInput::Select { device_id } => {
                if self.tab(&device_id).is_none() {
                    return Vec::new();
                }
                self.forget_end(&device_id);
                self.float.put(device_id, false);
                self.sync()
            }
            DeviceFloatInput::ToggleCollapsed => {
                self.float.collapsed = !self.float.collapsed;
                Vec::new()
            }
            DeviceFloatInput::Close => {
                self.float.device = None;
                self.sync()
            }
            DeviceFloatInput::MoveTo { corner } => {
                self.float.corner = corner;
                Vec::new()
            }
            DeviceFloatInput::Dock => match self.float.device.take() {
                Some(device_id) => self.dock(device_id),
                None => Vec::new(),
            },
            DeviceFloatInput::OpenPane => match self.button_tab() {
                Some(tab) => {
                    let device_id = tab.device_id.clone();
                    self.dock(device_id)
                }
                None => Vec::new(),
            },
        }
    }

    /// The toolbar's Float over chat.
    pub(super) fn float_over_chat(&mut self, device_id: String) {
        self.float.put(device_id, false);
        self.float.request = Some(DevicesPaneRequest::Chat);
    }

    /// Show a device in the pane.
    fn dock(&mut self, device_id: String) -> Vec<DevicesPaneCommand> {
        self.float.device = None;
        self.float.request = Some(DevicesPaneRequest::Open);
        if self.front() == Some(device_id.as_str()) {
            return self.sync();
        }
        self.input(DevicesPaneInput::SelectTab { device_id })
    }

    /// Show a device the agent opened where the setting says. The pane shows it by itself, as another
    /// tab, and a narrow window says it with the button.
    fn show_agents(&mut self, device_id: String) -> Vec<DevicesPaneCommand> {
        if self.float.over_chat {
            // Not from under the user's hands.
            let current = self.float.device.as_deref().and_then(|id| self.tab(id));
            let held = current.is_some_and(|tab| tab.agent.is_some_and(|agent| agent.held));
            if !held {
                self.float.put(device_id, true);
            }
            Vec::new()
        } else if self.area.is_none() && self.float.wide {
            self.dock(device_id)
        } else {
            Vec::new()
        }
    }

    /// The tabs changed: drop a floating device that has none any more, and show one the agent opened.
    pub(super) fn float_tabs(&mut self) -> Vec<DevicesPaneCommand> {
        let gone = |id: &mut String| !self.tabs.iter().any(|tab| tab.device_id == *id);
        self.float.device.take_if(gone);
        let used = self.tabs.iter().filter(|tab| tab.agent.is_some());
        let used: Vec<String> = used.map(|tab| tab.device_id.clone()).collect();
        let mut newest = used.iter().rev();
        let opened = newest.find(|id| !self.float.agents.contains(*id)).cloned();
        self.float.agents = used.into_iter().collect();
        opened.map_or_else(Vec::new, |device_id| self.show_agents(device_id))
    }

    pub(super) fn floating(&self) -> Option<FloatingDeviceView> {
        if !self.floats() || !self.float.wide {
            return None;
        }
        let tab = self.shown()?;
        let tools = self.toolbar().into_iter();
        Some(FloatingDeviceView {
            title: super::title(tab),
            detail: detail(tab).to_owned(),
            devices: self
                .tab_views()
                .into_iter()
                .map(|view| DeviceTabView {
                    selected: view.id == tab.device_id,
                    ..view
                })
                .collect(),
            collapsed: self.float.collapsed,
            corner: self.float.corner,
            landscape: self
                .frame
                .as_ref()
                .is_some_and(|frame| frame.width > frame.height),
            tools: tools
                .filter(|view| view.enabled && TOOLS.contains(&view.tool))
                .collect(),
        })
    }

    fn button_tab(&self) -> Option<&HostDeviceTab> {
        let agents = self.tabs.iter().rev().find(|tab| tab.agent.is_some());
        let front = || self.tabs.iter().find(|tab| tab.selected);
        agents.or_else(front).or_else(|| self.tabs.last())
    }

    pub(super) fn button(&self) -> Option<DeviceButtonView> {
        if self.float.wide {
            return None;
        }
        let tab = self.button_tab()?;
        Some(DeviceButtonView {
            label: tab.name.clone(),
            detail: detail(tab).to_owned(),
            live: tab.agent.is_some(),
        })
    }
}
