//! Recalling sent prompts (plan 01a29437): in an empty composer Up shows the last prompt the user
//! sent in this thread, further Ups go back and Down comes forward to the empty composer again.
//! A thread with no turns recalls the user's most recent prompts across threads
//! (`composer.prompts.recent`). Editing a recalled prompt ends the cycling.
//!
//! The thread's prompts are the conversation's loaded turns, so each step is handed them
//! ([`RecallSource`]). Past the oldest loaded one the step waits while the app loads earlier
//! turns ([`ComposerScreen::recall_wants_earlier`]).

use crate::client::ClientFailure;
use crate::effect::Effect;

use super::ComposerScreen;

/// Where the prompts to recall come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecallSource {
    /// The thread on screen: the user's prompts in its loaded turns, newest first, identical
    /// neighbours once. `has_earlier` while there are turns not loaded yet.
    Thread {
        prompts: Vec<String>,
        has_earlier: bool,
    },
    /// A thread with no turns: the user's recent prompts across threads.
    Recent,
    /// The thread's turns are still loading.
    Loading,
}

/// What recalling last put in the composer: the page puts it in the field whenever `seq` changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecalledPromptView {
    pub seq: u64,
    /// The recalled prompt, or empty once Down has gone past the newest one.
    pub text: String,
}

/// What a step that could not be taken yet waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waiting {
    Earlier,
    Recent,
}

#[derive(Debug, Default)]
pub(super) struct Recall {
    /// Which prompt is shown, 0 being the newest; `None` while not cycling.
    at: Option<usize>,
    shown: Option<RecalledPromptView>,
    seq: u64,
    /// The prompts across threads, read when a cycle through them starts.
    recent: Vec<String>,
    waiting: Option<Waiting>,
}

impl Recall {
    /// Forget everything about the composer that was on screen. `seq` goes on, so the page takes
    /// the next recall as new.
    pub(super) fn reset(&mut self) {
        *self = Self {
            seq: self.seq,
            ..Self::default()
        };
    }

    /// The draft became `text`: anything but what was recalled is an edit, which ends the cycling.
    pub(super) fn edited(&mut self, text: &str) {
        if self.shown.as_ref().is_some_and(|shown| shown.text != text) {
            self.at = None;
            self.shown = None;
        }
    }
}

/// `prompts` with each run of identical neighbours as one.
pub(crate) fn without_repeats<'a>(prompts: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for prompt in prompts {
        if out.last().is_none_or(|last| last != prompt) {
            out.push(prompt.to_owned());
        }
    }
    out
}

impl ComposerScreen {
    /// Whether the draft is still what recalling put there.
    fn holds_recalled(&self) -> bool {
        self.attachments.is_empty()
            && self
                .recall
                .shown
                .as_ref()
                .is_some_and(|shown| shown.text == self.draft)
    }

    /// A recalled prompt is on screen. The caret menus stay closed then, so that a prompt ending
    /// in an `@` or `/` word does not take the next Up.
    pub(super) fn cycling(&self) -> bool {
        self.recall.at.is_some() && self.holds_recalled()
    }

    pub(super) fn recalled_view(&self) -> Option<RecalledPromptView> {
        self.recall.shown.clone().filter(|_| self.holds_recalled())
    }

    /// The next step back needs turns that are not loaded.
    pub(crate) fn recall_wants_earlier(&self) -> bool {
        self.recall.waiting == Some(Waiting::Earlier)
    }

    /// Up (`older`) or Down. Does nothing in a draft that was typed or edited.
    pub(super) fn recall_step(&mut self, older: bool, source: RecallSource) -> Vec<Effect> {
        if self.sending.is_some() || self.read_only() {
            return Vec::new();
        }
        if !self.cycling() {
            self.recall.at = None;
            if !older || !self.draft.is_empty() || !self.attachments.is_empty() {
                self.recall.waiting = None;
                return Vec::new();
            }
        }
        if !older {
            self.recall.waiting = None;
            match self.recall.at {
                Some(0) => {
                    self.show_recalled(None, String::new());
                }
                Some(at) => return self.recall_to(at - 1, source),
                None => {}
            }
            return Vec::new();
        }
        if self.recall.waiting.is_some() {
            return Vec::new();
        }
        match self.recall.at {
            Some(at) => self.recall_to(at + 1, source),
            // Read again for every cycle: prompts were sent since.
            None if source == RecallSource::Recent => {
                if !self.online {
                    return Vec::new();
                }
                self.recall.waiting = Some(Waiting::Recent);
                vec![Effect::LoadRecentPrompts]
            }
            None => self.recall_to(0, source),
        }
    }

    fn recall_to(&mut self, target: usize, source: RecallSource) -> Vec<Effect> {
        match source {
            RecallSource::Thread {
                prompts,
                has_earlier,
            } => match prompts.into_iter().nth(target) {
                Some(prompt) => self.show_recalled(Some(target), prompt),
                None if has_earlier && self.online => {
                    self.recall.waiting = Some(Waiting::Earlier);
                }
                None => {}
            },
            RecallSource::Recent => {
                if let Some(prompt) = self.recall.recent.get(target).cloned() {
                    self.show_recalled(Some(target), prompt);
                }
            }
            RecallSource::Loading => {}
        }
        Vec::new()
    }

    fn show_recalled(&mut self, at: Option<usize>, text: String) {
        self.draft.clone_from(&text);
        self.caret = None;
        self.error = None;
        self.recall.at = at;
        self.recall.seq += 1;
        self.recall.shown = Some(RecalledPromptView {
            seq: self.recall.seq,
            text,
        });
    }

    /// Earlier turns were loaded: take the step that waited for them.
    pub(super) fn recall_resumed(&mut self, source: RecallSource) -> Vec<Effect> {
        if self.recall.waiting != Some(Waiting::Earlier) {
            return Vec::new();
        }
        self.recall.waiting = None;
        self.recall_step(true, source)
    }

    /// The earlier turns could not be loaded.
    pub(super) fn recall_failed(&mut self) {
        self.recall.waiting = None;
    }

    pub(super) fn recent_prompts_loaded(&mut self, result: Result<Vec<String>, ClientFailure>) {
        if self.recall.waiting != Some(Waiting::Recent) {
            return;
        }
        self.recall.waiting = None;
        match result {
            Ok(prompts) => {
                self.recall.recent = without_repeats(prompts.iter().map(String::as_str));
                // Typed into while it was being read: that draft is left alone.
                if self.draft.is_empty() && self.attachments.is_empty() {
                    self.recall_to(0, RecallSource::Recent);
                }
            }
            Err(failure) => self.error = Some(failure.message),
        }
    }
}

#[cfg(test)]
mod tests;
