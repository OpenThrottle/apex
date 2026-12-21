//! What a screen reader is told about the thread: the text of its one polite live region
//! ([`super::StatusStripView::announcement`]).
//!
//! Only what arrives while the thread is open speaks. The stored turns a load brings (opening a
//! thread, earlier turns, the offline cache) say nothing, and neither does streaming text: a
//! message is heard once, whole, when its stored `text` event arrives. A permission request, a
//! question and an error are spoken at every level. What lands close together is joined into one
//! announcement, [`JOIN_DELAY`] after the first of it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::common::clip;

/// How long what was heard first waits for what follows, to be said together.
pub const JOIN_DELAY: Duration = Duration::from_millis(750);

/// The most tool calls and failures one announcement names; the rest are counted.
const MAX_STEPS: usize = 4;

/// The longest one thing named in a request, an error or a step.
const NAME_MAX: usize = 300;

/// How much of the thread a screen reader is told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnnouncementLevel {
    /// Each change of state, and what needs the user.
    #[default]
    StatusOnly,
    /// Also each finished message from the agent.
    Messages,
    /// Also each tool call as it starts, and its failure.
    Everything,
}

impl AnnouncementLevel {
    pub const ALL: [Self; 3] = [Self::StatusOnly, Self::Messages, Self::Everything];

    /// What Settings calls it.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::StatusOnly => "Status only",
            Self::Messages => "Status and messages",
            Self::Everything => "Everything",
        }
    }

    /// The stable name in a script step.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::StatusOnly => "status",
            Self::Messages => "messages",
            Self::Everything => "everything",
        }
    }
}

/// One thing to say.
#[derive(Debug)]
pub(super) enum Phrase {
    /// The state the thread moved to. Only the newest one is said.
    State(String),
    /// A permission request or question, by `key`: not said once it is answered first.
    Request { key: String, text: String },
    /// A finished message.
    Message(String),
    /// A tool call that started or failed.
    Step(String),
    /// An error.
    Error(String),
}

/// The live region's text and what is waiting to go into it.
#[derive(Debug, Default)]
pub(super) struct Announcer {
    pub level: AnnouncementLevel,
    text: String,
    queued: Vec<Phrase>,
    /// The state label last taken in; none until the thread has finished opening.
    state: Option<String>,
    /// The waiting state a queued request stands in for, taken in once the request is said.
    waiting: Option<String>,
    /// A flush is on its way.
    armed: bool,
}

impl Announcer {
    /// The thread has finished opening: a state has been taken in.
    pub(super) const fn listening(&self) -> bool {
        self.state.is_some()
    }

    /// What the live region holds.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn push(&mut self, phrase: Phrase) {
        self.queued.push(phrase);
    }

    /// Request `key` was answered: no longer worth saying.
    pub(super) fn answered(&mut self, key: &str) {
        self.queued
            .retain(|p| !matches!(p, Phrase::Request { key: k, .. } if k == key));
    }

    /// The thread is in state `label`. The first one seen is where the thread stood when it was
    /// opened, and is not said. A later change is said at once, or with what is already waiting.
    /// `waiting` says the state is that the thread waits on the user, which a queued request says
    /// better.
    pub(super) fn state(&mut self, label: &str, said: String, waiting: bool) {
        let requested = self
            .queued
            .iter()
            .any(|p| matches!(p, Phrase::Request { .. }));
        if waiting && requested && self.state.is_some() {
            self.waiting = Some(label.to_owned());
            return;
        }
        self.waiting = None;
        let Some(last) = self.state.replace(label.to_owned()) else {
            return;
        };
        if last == label {
            return;
        }
        self.queued.retain(|p| !matches!(p, Phrase::State(_)));
        if self.queued.is_empty() {
            self.say(said);
        } else {
            self.queued.push(Phrase::State(said));
        }
    }

    /// Whether a flush has to be scheduled; true at most once until [`Self::flush`].
    pub(super) fn arm(&mut self) -> bool {
        let arm = !self.armed && !self.queued.is_empty();
        self.armed |= arm;
        arm
    }

    /// Say everything waiting, as one announcement.
    pub(super) fn flush(&mut self) {
        self.armed = false;
        let queued = std::mem::take(&mut self.queued);
        if queued.iter().any(|p| matches!(p, Phrase::Request { .. }))
            && let Some(waiting) = self.waiting.take()
        {
            self.state = Some(waiting);
        }
        let steps = queued
            .iter()
            .filter(|p| matches!(p, Phrase::Step(_)))
            .count();
        let mut parts = Vec::new();
        let mut named = 0;
        for phrase in queued {
            match phrase {
                Phrase::Step(text) => {
                    named += 1;
                    if named <= MAX_STEPS {
                        parts.push(sentence(&text));
                    }
                    if named == steps && steps > MAX_STEPS {
                        let more = steps - MAX_STEPS;
                        let plural = if more == 1 { "" } else { "s" };
                        parts.push(format!("And {more} more step{plural}."));
                    }
                }
                Phrase::State(text)
                | Phrase::Message(text)
                | Phrase::Error(text)
                | Phrase::Request { text, .. } => parts.push(sentence(&text)),
            }
        }
        if !parts.is_empty() {
            self.say(parts.join(" "));
        }
    }

    /// A screen reader speaks a change: the same words twice differ by a trailing space it does
    /// not read.
    fn say(&mut self, mut text: String) {
        if text == self.text {
            text.push('\u{a0}');
        }
        self.text = text;
    }
}

/// `text`, ending as a sentence, so what is joined to it is not read as one with it.
fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?', ':', '\u{2026}']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

/// One line of at most [`NAME_MAX`] characters.
pub(super) fn line(text: &str) -> String {
    clip(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        NAME_MAX,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_waits_is_joined_and_many_steps_are_counted() {
        let mut a = Announcer::default();
        for n in 1..=6 {
            a.push(Phrase::Step(format!("Reading {n}")));
        }
        assert!(a.arm() && !a.arm());
        assert_eq!(a.text(), "");
        a.flush();
        assert_eq!(
            a.text(),
            "Reading 1. Reading 2. Reading 3. Reading 4. And 2 more steps."
        );
    }

    #[test]
    fn the_first_state_is_silent_and_the_same_words_are_heard_again() {
        let mut a = Announcer::default();
        a.state("Done", "Done".to_owned(), false);
        assert_eq!(a.text(), "");
        a.state("Working", "Working".to_owned(), false);
        assert_eq!(a.text(), "Working");
        a.push(Phrase::Step("Working".to_owned()));
        a.flush();
        assert_eq!(a.text(), "Working.");
        a.push(Phrase::Step("Working".to_owned()));
        a.flush();
        assert_eq!(a.text(), "Working.\u{a0}");
    }

    #[test]
    fn an_answered_request_is_not_said() {
        let mut a = Announcer::default();
        a.push(Phrase::Request {
            key: "r1".to_owned(),
            text: "Permission needed".to_owned(),
        });
        a.answered("r1");
        a.flush();
        assert_eq!(a.text(), "");
    }
}
