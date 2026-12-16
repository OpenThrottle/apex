//! The app's wiring of a thread's Browser pane (plan 01a27bad): which thread the one model
//! follows, what reaches it, and the view. The model is [`crate::browser_pane`].
//!
//! The UI says when the pane is on screen: `Show` from the thread it is drawn for moves the model
//! to that thread (hiding the one before), and `Hide` from a thread the model no longer follows is
//! dropped, so a pane drawn for the next thread before the last one's is gone keeps streaming.

use ot_client::domain::ChatId;

use super::App;
use crate::WidthClass;
use crate::browser_pane::{
    BrowserPaneCommand, BrowserPaneEvent, BrowserPaneInput, BrowserPaneModel, BrowserPaneView,
};
use crate::chat_changes::{ChangesInput, SidePane};
use crate::conversation;
use crate::effect::Effect;

impl App {
    /// The pane's commands as effects; a picked element goes to the composer instead, when it is
    /// the pane's thread's.
    fn effects(&mut self, commands: Vec<BrowserPaneCommand>) -> Vec<Effect> {
        let mut effects = Vec::new();
        for command in commands {
            match command {
                BrowserPaneCommand::AttachPageChip(chip) => {
                    if self.composer.chat_id().is_some()
                        && self.composer.chat_id() == self.browser_pane.chat_id()
                    {
                        effects.extend(
                            self.composer
                                .update(crate::composer::Event::PageChipAdded(chip)),
                        );
                    }
                }
                BrowserPaneCommand::AttachRecording { chat_id, path } => {
                    if self.composer.chat_id() == Some(chat_id) {
                        effects.extend(
                            self.composer
                                .update(crate::composer::Event::PathMentioned(path)),
                        );
                    }
                }
                command => effects.push(Effect::BrowserPane(command)),
            }
        }
        effects
    }

    pub(super) fn browser_pane_intent(
        &mut self,
        chat_id: Option<String>,
        input: BrowserPaneInput,
    ) -> Vec<Effect> {
        let mut commands = Vec::new();
        // The page defaults are read the first time a pane shows, if Settings has not yet.
        let mut extra = Vec::new();
        if matches!(input, BrowserPaneInput::Show { .. })
            && !self.browser_pane.visible()
            && self.settings.browser_page_defaults().is_none()
        {
            extra.push(Effect::LoadBrowserPages);
        }
        // Where pages may be drawn holds for every thread's pane.
        if matches!(
            input,
            BrowserPaneInput::NativeEngine { .. } | BrowserPaneInput::TunnelEngine { .. }
        ) {
            let commands = self.browser_pane.update(BrowserPaneEvent::Input(input));
            return self.effects(commands);
        }
        if let Some(text) = chat_id {
            let Ok(chat_id) = text.parse::<ChatId>() else {
                return Vec::new();
            };
            if self.browser_pane.chat_id() != Some(chat_id) {
                if !matches!(input, BrowserPaneInput::Show { .. }) {
                    return Vec::new();
                }
                commands = self.browser_pane.retarget(Some(chat_id));
            }
        } else if !self.browser_pane.visible() {
            // A shortcut acts on the pane on screen only.
            return Vec::new();
        }
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Input(input)));
        let mut effects = self.effects(commands);
        effects.extend(extra);
        effects
    }

    /// `Intent::OpenInBrowserPane`: show the Browser pane of the thread on screen (beside the
    /// chat in a wide window, unless the pane already shows) and open `url` in a new tab there.
    /// With no started thread on screen, the system browser opens it.
    pub(super) fn open_in_browser_pane(&mut self, url: String) -> Vec<Effect> {
        let chat_id = self
            .thread_on_screen()
            .then(|| self.conversation.as_ref()?.chat_id())
            .flatten();
        let Some(chat_id) = chat_id else {
            return if crate::markdown::is_safe_link(&url) {
                vec![Effect::OpenUrl { url }]
            } else {
                Vec::new()
            };
        };
        let mut effects = self.show_browser_pane();
        let mut commands = self.browser_pane.retarget(Some(chat_id));
        commands.extend(
            self.browser_pane
                .update(BrowserPaneEvent::Input(BrowserPaneInput::OpenUrl { url })),
        );
        effects.extend(self.effects(commands));
        effects
    }

    /// Show the Browser pane of the thread on screen, beside the chat in a wide window, unless it
    /// already shows.
    pub(super) fn show_browser_pane(&mut self) -> Vec<Effect> {
        let pane = self
            .conversation
            .as_ref()
            .map(conversation::ConversationScreen::changes_pane)
            .unwrap_or_default();
        let mut effects = Vec::new();
        if pane.side() != Some(SidePane::Browser) {
            let pane = if self.width == WidthClass::Wide && pane.shows_chat() {
                SidePane::Browser.split()
            } else {
                SidePane::Browser.alone()
            };
            effects.extend(self.conversation_intent(conversation::Event::Changes {
                chat_id: None,
                event: crate::chat_changes::Event::Input(ChangesInput::SetPane { pane }),
            }));
            self.remember_thread_pane();
        }
        effects
    }

    pub(super) fn browser_pane_event(&mut self, event: BrowserPaneEvent) -> Vec<Effect> {
        let commands = self.browser_pane.update(event);
        self.effects(commands)
    }

    /// The pane of thread `chat_id`: the model's when it follows that thread, else an empty one
    /// (its tabs come once the pane shows).
    pub(super) fn browser_pane_view(&self, chat_id: Option<&str>) -> BrowserPaneView {
        let chat_id = chat_id.and_then(|id| id.parse::<ChatId>().ok());
        if chat_id.is_some() && self.browser_pane.chat_id() == chat_id {
            self.browser_pane.view()
        } else {
            BrowserPaneModel::new(chat_id).view()
        }
    }
}
