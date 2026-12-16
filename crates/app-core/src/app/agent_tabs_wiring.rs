//! The app's wiring of the agent's browser tabs (plan 01a27bad): the thread on screen's, floating
//! over the chat or docked in its Browser pane, and the run page's. The model is
//! [`crate::agent_preview`].
//!
//! Each slot follows one owner. `Show` from a screen moves its slot to that screen's thread or
//! run; anything else from a screen whose owner the slot no longer follows is dropped, so the
//! screen drawn next keeps its stream. A new agent tab of a thread whose preview is docked opens
//! that thread's Browser pane when it is the one on screen.

use ot_client::BrowserAgentOwner;
use ot_client::domain::{ChatId, RunId};

use super::App;
use crate::agent_preview::{
    AgentTabsCommand, AgentTabsEvent, AgentTabsInput, AgentTabsModel, AgentTabsSlot, AgentTabsView,
};
use crate::effect::Effect;

fn effects(slot: AgentTabsSlot, commands: Vec<AgentTabsCommand>) -> Vec<Effect> {
    commands
        .into_iter()
        .map(|command| Effect::AgentTabs { slot, command })
        .collect()
}

/// The owner a slot's screen names by id: a chat for the thread, a run for the run page.
fn owner_of(slot: AgentTabsSlot, id: &str) -> Option<BrowserAgentOwner> {
    match slot {
        AgentTabsSlot::Thread => id.parse::<ChatId>().ok().map(BrowserAgentOwner::Chat),
        AgentTabsSlot::Run => id.parse::<RunId>().ok().map(BrowserAgentOwner::Run),
    }
}

impl App {
    const fn agent_tabs(&mut self, slot: AgentTabsSlot) -> &mut AgentTabsModel {
        match slot {
            AgentTabsSlot::Thread => &mut self.agent_tabs_thread,
            AgentTabsSlot::Run => &mut self.agent_tabs_run,
        }
    }

    pub(super) fn agent_tabs_intent(
        &mut self,
        slot: AgentTabsSlot,
        owner_id: &str,
        input: AgentTabsInput,
    ) -> Vec<Effect> {
        let Some(owner) = owner_of(slot, owner_id) else {
            return Vec::new();
        };
        let model = self.agent_tabs(slot);
        let show = matches!(input, AgentTabsInput::Show { .. });
        if !show && model.owner() != Some(owner) {
            return Vec::new();
        }
        let open_pane = matches!(input, AgentTabsInput::OpenInPane);
        let commands = match input {
            AgentTabsInput::Show { scale } => model.show(owner, scale),
            input => model.update(AgentTabsEvent::Input(input)),
        };
        let mut effects = effects(slot, commands);
        // Where a thread's agent tabs show is a Browser setting, read the first time they do.
        if show && slot == AgentTabsSlot::Thread && self.settings.browser_page_defaults().is_none()
        {
            effects.push(Effect::LoadBrowserPages);
        }
        if open_pane && slot == AgentTabsSlot::Thread {
            self.agent_tabs_thread.take_pane_request();
            effects.extend(self.show_browser_pane());
        }
        effects
    }

    pub(super) fn agent_tabs_event(
        &mut self,
        slot: AgentTabsSlot,
        event: AgentTabsEvent,
    ) -> Vec<Effect> {
        let commands = self.agent_tabs(slot).update(event);
        let mut effects = effects(slot, commands);
        if slot == AgentTabsSlot::Thread && self.agent_tabs_thread.take_pane_request() {
            let on_screen = self
                .thread_on_screen()
                .then(|| self.conversation.as_ref()?.chat_id())
                .flatten()
                .map(BrowserAgentOwner::Chat);
            if on_screen.is_some() && on_screen == self.agent_tabs_thread.owner() {
                effects.extend(self.show_browser_pane());
            }
        }
        effects
    }

    /// `browser.agentTabsFloat` was read or changed.
    pub(super) fn agent_tabs_set_float(&mut self, float: bool) -> Vec<Effect> {
        let commands = self.agent_tabs_thread.set_float(float);
        effects(AgentTabsSlot::Thread, commands)
    }

    pub(super) fn agent_tabs_thread_view(&self, chat_id: Option<&str>) -> AgentTabsView {
        let owner = chat_id.and_then(|id| owner_of(AgentTabsSlot::Thread, id));
        self.agent_tabs_thread.view(owner)
    }

    pub(super) fn agent_tabs_run_view(&self, run_id: Option<&str>) -> AgentTabsView {
        let owner = run_id.and_then(|id| owner_of(AgentTabsSlot::Run, id));
        self.agent_tabs_run.view(owner)
    }
}
