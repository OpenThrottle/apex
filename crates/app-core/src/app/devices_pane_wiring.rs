//! The app's wiring of a thread's Devices pane (plan 01a2a1bd), as `browser_pane_wiring` does the
//! Browser pane's: one model ([`crate::devices_pane`]) follows the thread whose pane was last shown,
//! and input for another thread's pane is dropped. Settings › Devices' model tells the pane which
//! tools are missing and asks whether agents may use devices.
//!
//! The same model follows the devices of the thread on screen without its pane, for the one that floats
//! over the chat and for the button above a phone's composer. Where a device its agent opens shows is
//! the browser's setting (`browser.agentTabsFloat`), which `agent_tabs_wiring` reads.

use ot_client::domain::ChatId;

use super::App;
use crate::WidthClass;
use crate::chat_changes::{SidePane, ThreadPane};
use crate::devices_pane::{
    DeviceFloatInput, DevicesPaneCommand, DevicesPaneEvent, DevicesPaneInput, DevicesPaneModel,
    DevicesPaneRequest, DevicesPaneView,
};
use crate::devices_settings::{self, DevicesSettingsInput};
use crate::effect::Effect;
use crate::settings;

fn effects(commands: Vec<DevicesPaneCommand>) -> Vec<Effect> {
    commands.into_iter().map(Effect::DevicesPane).collect()
}

impl App {
    fn devices_settings_input(&mut self, input: DevicesSettingsInput) -> Vec<Effect> {
        let event = settings::Event::HostDevices(devices_settings::Event::Input(input));
        self.settings.update(event)
    }

    pub(super) fn devices_pane_intent(
        &mut self,
        chat_id: Option<&str>,
        input: DevicesPaneInput,
    ) -> Vec<Effect> {
        let shows = matches!(
            input,
            DevicesPaneInput::Show { .. }
                | DevicesPaneInput::Float {
                    input: DeviceFloatInput::Watch
                }
        );
        let mut commands = Vec::new();
        if let Some(text) = chat_id {
            let Ok(chat_id) = text.parse::<ChatId>() else {
                return Vec::new();
            };
            if self.devices_pane.chat_id() != Some(chat_id) {
                if !shows {
                    return Vec::new();
                }
                commands = self.devices_pane.retarget(Some(chat_id));
            }
        } else if !self.devices_pane.active() {
            return Vec::new();
        }
        let asked = match input {
            DevicesPaneInput::Show { .. } => Some(DevicesSettingsInput::PaneShown),
            // The tools may be why a device is missing from the list.
            DevicesPaneInput::Refresh => Some(DevicesSettingsInput::CheckAgain),
            _ => None,
        };
        let read_only = self.settings.host_devices().read_only();
        self.devices_pane.set_read_only(read_only);
        self.devices_pane_width();
        commands.extend(self.devices_pane.update(DevicesPaneEvent::Input(input)));
        let mut effects = effects(commands);
        if let Some(asked) = asked {
            effects.extend(self.devices_settings_input(asked));
        }
        effects.extend(self.devices_pane_request());
        effects
    }

    pub(super) fn devices_pane_width(&mut self) {
        self.devices_pane.set_wide(self.width == WidthClass::Wide);
    }

    /// Show the pane, or the chat, when the model asked for it and its thread is still on screen.
    fn devices_pane_request(&mut self) -> Vec<Effect> {
        let Some(request) = self.devices_pane.take_pane_request() else {
            return Vec::new();
        };
        let on_screen = self
            .thread_on_screen()
            .then(|| self.conversation.as_ref()?.chat_id())
            .flatten();
        if on_screen.is_none() || on_screen != self.devices_pane.chat_id() {
            return Vec::new();
        }
        match request {
            DevicesPaneRequest::Open => self.show_side_pane(SidePane::Devices),
            DevicesPaneRequest::Chat => self.set_thread_pane(ThreadPane::Chat),
        }
    }

    /// `browser.agentTabsFloat` was read or changed.
    pub(super) fn devices_pane_set_float(&mut self, float: bool) -> Vec<Effect> {
        let mut effects = effects(self.devices_pane.set_float(float));
        effects.extend(self.devices_pane_request());
        effects
    }

    /// Connected: a pane on screen asks for everything again.
    pub(super) fn devices_pane_online(&mut self) -> Vec<Effect> {
        let mut effects = effects(self.devices_pane.set_online(true));
        if self.devices_pane.visible() {
            effects.extend(self.devices_settings_input(DevicesSettingsInput::PaneShown));
        }
        effects
    }

    pub(super) fn devices_pane_event(&mut self, event: DevicesPaneEvent) -> Vec<Effect> {
        self.devices_pane_width();
        let mut effects = effects(self.devices_pane.update(event));
        effects.extend(self.devices_pane_request());
        effects
    }

    /// The pane of thread `chat_id`: the model's when it follows that thread, else an empty one (its
    /// tabs come once the pane shows).
    pub(super) fn devices_pane_view(&self, chat_id: Option<&str>) -> DevicesPaneView {
        let chat_id = chat_id.and_then(|id| id.parse::<ChatId>().ok());
        if chat_id.is_none() || self.devices_pane.chat_id() != chat_id {
            return DevicesPaneModel::new(chat_id).view();
        }
        let mut view = self.devices_pane.view();
        if self.devices_pane.visible() {
            let settings = self.settings.host_devices();
            if let Some(picker) = &mut view.picker {
                picker.fixes = settings.to_fix();
            }
            view.setup = settings.view().setup;
        }
        view
    }
}
