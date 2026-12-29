//! Asking `otd` to make a new thread's worktree while its first message is typed (OT plan
//! 01a2bf4f, decision 13). The composer asks each time typing pauses for [`PAUSE`]; `otd` decides
//! (the setting is off by default), makes it, and answers with a token the send carries. Choosing
//! another worktree, or none, or leaving the draft gives it back.
//!
//! Like the drafts, this looks at the composer after every app event
//! ([`ComposerScreen::sync_prepared`]), so its other effects stay what they were.

use std::time::Duration;

use ot_client::NewWorktree;
use ot_client::domain::PreparedWorktreeId;

use super::ComposerScreen;
use crate::effect::Effect;

/// How long typing rests before the worktree is asked for.
const PAUSE: Duration = Duration::from_millis(700);

/// What `otd` has prepared for the message being typed.
#[derive(Debug)]
struct Held {
    worktree: NewWorktree,
    token: PreparedWorktreeId,
    /// The linked environment it is on; `None` is the app's own daemon.
    environment: Option<String>,
}

#[derive(Debug)]
pub(super) struct Preparing {
    /// This unsent message's id at `otd`. A new one once it is sent or its worktree given back,
    /// so a late answer about the old one is recognised.
    draft: String,
    /// The text and choice at the last look: a change (re)starts the pause.
    seen: Option<(String, NewWorktree)>,
    /// The running pause.
    pause: u64,
    /// The request on its way. One at a time, so `otd` sees them in order.
    asked: Option<NewWorktree>,
    /// Typing paused again while one was on its way.
    again: bool,
    held: Option<Held>,
}

impl Default for Preparing {
    fn default() -> Self {
        Self {
            draft: new_draft(),
            seen: None,
            pause: 0,
            asked: None,
            again: false,
            held: None,
        }
    }
}

fn new_draft() -> String {
    uuid::Uuid::now_v7().to_string()
}

impl Preparing {
    /// Whatever comes next is another message.
    fn rotate(&mut self) {
        self.draft = new_draft();
        self.asked = None;
        self.again = false;
        self.held = None;
    }

    fn give_back(&mut self, environment: Option<String>) -> Effect {
        let effect = Effect::PrepareWorktree {
            draft: self.draft.clone(),
            worktree: None,
            environment,
        };
        self.rotate();
        effect
    }

    fn ask(&mut self, worktree: NewWorktree) -> Option<Effect> {
        if self.asked.is_some() {
            self.again = true;
            return None;
        }
        self.asked = Some(worktree.clone());
        Some(Effect::PrepareWorktree {
            draft: self.draft.clone(),
            worktree: Some(worktree),
            // The app routes it as it would the send.
            environment: None,
        })
    }
}

impl ComposerScreen {
    /// The worktree the message would start in, while it can still be sent as a new thread.
    fn preparable(&self) -> Option<NewWorktree> {
        if self.sending.is_some() {
            return None;
        }
        self.new_worktree()
    }

    /// Bring what is prepared in line with the draft. The app calls this after every event.
    pub(crate) fn sync_prepared(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = Vec::new();
        let choice = self.preparable();
        if let Some(held) = &self.preparing.held
            && choice.as_ref() != Some(&held.worktree)
        {
            let environment = held.environment.clone();
            effects.push(self.preparing.give_back(environment));
        }
        let now = choice
            .filter(|_| !self.draft.trim().is_empty())
            .map(|worktree| (self.draft.clone(), worktree));
        if now != self.preparing.seen {
            self.preparing.seen = now;
            self.preparing.pause += 1;
            if self.preparing.seen.is_some() {
                effects.push(Effect::PrepareDebounce {
                    token: self.preparing.pause,
                    delay: PAUSE,
                });
            }
        }
        effects
    }

    /// Typing paused.
    pub(super) fn prepare_due(&mut self, token: u64) -> Vec<Effect> {
        if self.preparing.pause != token || !self.online {
            return Vec::new();
        }
        match &self.preparing.seen {
            Some((_, worktree)) => {
                let worktree = worktree.clone();
                self.preparing.ask(worktree).into_iter().collect()
            }
            None => Vec::new(),
        }
    }

    /// `otd` answered for `draft`.
    pub(super) fn worktree_prepared(
        &mut self,
        draft: String,
        token: Option<PreparedWorktreeId>,
        environment: Option<String>,
    ) -> Vec<Effect> {
        if draft != self.preparing.draft {
            // Sent, or given up, before the answer came: nobody will take it over.
            return token
                .map(|_| Effect::PrepareWorktree {
                    draft,
                    worktree: None,
                    environment,
                })
                .into_iter()
                .collect();
        }
        let asked = self.preparing.asked.take();
        let again = std::mem::take(&mut self.preparing.again);
        let mut effects = Vec::new();
        self.preparing.held = None;
        if let (Some(token), Some(worktree)) = (token, asked) {
            if self.preparable().as_ref() == Some(&worktree) {
                self.preparing.held = Some(Held {
                    worktree,
                    token,
                    environment,
                });
            } else {
                effects.push(self.preparing.give_back(environment));
            }
        }
        if again && let Some((_, worktree)) = self.preparing.seen.clone() {
            effects.extend(self.preparing.ask(worktree));
        }
        effects
    }

    /// The worktree a send starts in, with what was prepared for it.
    pub(super) fn worktree_to_send(&mut self) -> Option<NewWorktree> {
        let mut worktree = self.new_worktree()?;
        worktree.prepared = self
            .preparing
            .held
            .as_ref()
            .filter(|held| held.worktree == worktree)
            .map(|held| held.token);
        self.preparing.rotate();
        Some(worktree)
    }
}

#[cfg(test)]
mod tests;
