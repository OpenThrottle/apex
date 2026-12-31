//! SnapShots in the app: the settings are the composer's preferences, the rest is
//! [`SnapShots`](crate::snap_shot::SnapShots).
//!
//! Where a capture goes ([`App::snap_shots_due`]): the draft on screen, a thread's, a new thread's
//! or a plan's dock. With none on screen, or one that cannot take it (sending, read-only, archived
//! or at the attachment limit), a new thread opens in a tab of its own, with a draft nothing else
//! shares. Captures are placed in the order they came, so the ones after the first follow it
//! there. A thread still being read keeps them waiting, as its answer decides. Nothing here sends.

use super::{App, Route, WindowTabInput};
use crate::chat_changes::ThreadPane;
use crate::chat_prefs::WidthClass;
use crate::commander;
use crate::composer::{LinkChoice, LinkDraft};
use crate::conversation::ConversationScreen;
use crate::effect::Effect;
use crate::settings::SettingsPage;
use crate::snap_shot::{Capture, Event, SnapShotInput, SnapShots};
use crate::toasts::Toast;

impl App {
    /// Watch the shortcut from the start, when SnapShots are on.
    pub(crate) fn start_snap_shots(&self) -> Vec<Effect> {
        self.snap_shots.start(self.composer.snap_shots())
    }

    pub(super) fn snap_shot_input(&mut self, input: SnapShotInput) -> Vec<Effect> {
        let (prefs, then) = self.snap_shots.input(self.composer.snap_shots(), input);
        // Saved first: a window group watches what its newest settings say.
        let mut effects = self.composer.remember_snap_shots(prefs);
        effects.extend(then);
        effects
    }

    pub(super) fn snap_shot_event(&mut self, event: Event) -> Vec<Effect> {
        let fallen_back = SnapShots::fallen_back(self.composer.snap_shots(), &event);
        let mut effects = self.snap_shots.update(self.composer.snap_shots(), event);
        if let Some(prefs) = fallen_back {
            let shortcut = prefs.enabled.then(|| prefs.shortcut.clone());
            effects.extend(self.composer.remember_snap_shots(prefs));
            // The engine already does: this tells the window group.
            effects.push(Effect::WatchSnapShots { shortcut });
        }
        effects
    }

    /// After an event: Settings › SnapShots' recorder and test capture last only while it shows.
    pub(super) fn snap_shot_page_sync(&mut self) -> Vec<Effect> {
        if self.tab.stack.last() == Some(&Route::Settings(SettingsPage::SnapShots)) {
            return Vec::new();
        }
        self.snap_shots.page_left(self.composer.snap_shots())
    }

    /// `Intent::AttachWindow`: `window` goes where a capture goes.
    pub(super) fn attach_window(&mut self, window: Capture) -> Vec<Effect> {
        self.snap_shots.add_capture(window);
        Vec::new()
    }

    /// After an event: put the waiting captures in a draft, with the keyboard in its composer.
    pub(super) fn snap_shots_due(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        // A draft made here is on screen, empty and known, though the event's end has not noted it.
        let mut made = false;
        while self.snap_shots.has_capture() {
            let on_screen = made || self.composer_on_screen();
            if on_screen && !made && !self.composer.knows_draft() {
                break;
            }
            let Some(mut capture) = self.snap_shots.take_capture() else {
                break;
            };
            if on_screen {
                match self.composer.add_window(capture) {
                    Ok(added) => {
                        effects.extend(added);
                        effects.extend(self.show_composer());
                        continue;
                    }
                    Err(refused) => {
                        effects.push(Effect::Toast(
                            Toast::info("SnapShot added to a new thread")
                                .with_body(refused.reason.message())
                                .with_key("snap-shot-moved"),
                        ));
                        capture = refused.capture;
                    }
                }
            }
            effects.extend(self.open_capture_draft());
            made = true;
            match self.composer.add_window(capture) {
                Ok(added) => {
                    effects.extend(added);
                    effects.extend(self.show_composer());
                }
                // A new draft takes any window; if it ever does not, the loss is said.
                Err(refused) => effects.push(Effect::Toast(
                    Toast::error("SnapShot dropped", refused.reason.message())
                        .with_key("snap-shot-failed"),
                )),
            }
        }
        effects
    }

    /// Whether the screen has a composer a message can be written in: a thread's or a new thread's
    /// (beside the list on a wide window), or a plan's dock.
    fn composer_on_screen(&self) -> bool {
        let shown = match self.tab.stack.last() {
            Some(Route::Chat) => true,
            Some(Route::Chats) => self.width == WidthClass::Wide,
            Some(Route::Detail(_) | Route::Task { .. }) => self.dock_on_screen().is_some(),
            _ => false,
        };
        shown
            && self
                .conversation
                .as_ref()
                .is_some_and(ConversationScreen::has_composer)
    }

    /// A new thread in a tab of its own, on an empty draft of its own, as a prompt link opens.
    fn open_capture_draft(&mut self) -> Vec<Effect> {
        self.link_slot += 1;
        self.composer.start_link_draft(
            self.link_slot,
            LinkDraft {
                prompt: String::new(),
                choice: LinkChoice::default(),
                notice: Vec::new(),
                pick_targets: None,
                pull_request: None,
            },
        );
        self.window_tab_intent(WindowTabInput::New)
    }

    /// Give the composer on screen the keyboard, with nothing drawn over it.
    fn show_composer(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.theme_picker = false;
        if self.commander.is_open() {
            effects.extend(self.commander_event(commander::Event::Closed));
        }
        let covered = self.conversation.as_ref().is_some_and(|conversation| {
            !matches!(
                conversation.changes_pane(),
                ThreadPane::Chat | ThreadPane::Split { .. }
            )
        });
        if covered && self.conversation_plan.is_none() {
            effects.extend(self.set_thread_pane(ThreadPane::Chat));
        }
        self.composer_focus += 1;
        self.composer_focus_epoch = self.conversation_epoch;
        effects
    }
}

#[cfg(test)]
mod tests;
