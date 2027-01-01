//! The values of the secrets that are in a thread's private files now (plan 01a2c5bb), in memory
//! only, so that nothing otd stores, publishes or logs repeats one.
//!
//! A value belongs to its thread, and counts for every thread whose agent can know it too: the
//! threads below it (its subagents and the ones it delegated to) and its forks.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use ot_api::domain::{ChatId, ChatSecretId};

use crate::scrub::Scrubber;

struct Live {
    id: ChatSecretId,
    chat: ChatId,
    name: String,
    value: String,
    /// Its file is gone, but an agent that read it is still running.
    retired: bool,
}

#[derive(Default)]
struct State {
    live: Vec<Live>,
    /// The threads each thread's agent can know the secrets of.
    sources: HashMap<ChatId, Vec<ChatId>>,
    /// Made on first use, dropped on every change.
    scrubbers: HashMap<ChatId, Option<Arc<Scrubber>>>,
    /// Every thread's, for the log.
    all: Option<Arc<Scrubber>>,
}

impl State {
    fn changed(&mut self) {
        self.scrubbers.clear();
        let every = self
            .live
            .iter()
            .map(|s| (s.name.as_str(), s.value.as_str()));
        self.all = Scrubber::new(every).map(Arc::new);
        if self.live.is_empty() {
            self.sources.clear();
        }
    }

    /// `chat` and every thread whose secrets its agent can know.
    fn reaches(&self, chat: ChatId) -> HashSet<ChatId> {
        let mut found = HashSet::from([chat]);
        let mut next = vec![chat];
        while let Some(chat) = next.pop() {
            for source in self.sources.get(&chat).into_iter().flatten() {
                if found.insert(*source) {
                    next.push(*source);
                }
            }
        }
        found
    }
}

/// The registry. Clones share it: the store scrubs by it, and otd's log does.
#[derive(Clone, Default)]
pub struct LiveSecrets(Arc<Inner>);

#[derive(Default)]
struct Inner {
    /// Whether there is any: all that a thread without a secret is ever asked, when no thread has
    /// one.
    any: AtomicBool,
    state: RwLock<State>,
}

impl std::fmt::Debug for LiveSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSecrets")
            .field("any", &self.any())
            .finish_non_exhaustive()
    }
}

// Nothing may be logged while the lock is held: the log reads the registry.
impl LiveSecrets {
    fn read(&self) -> RwLockReadGuard<'_, State> {
        self.0.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, State> {
        self.0.state.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether any thread has a live value.
    #[must_use]
    pub fn any(&self) -> bool {
        self.0.any.load(Ordering::Acquire)
    }

    /// Start looking for `value` in `chat` and the threads of `heirs`, each with the thread it got
    /// the secret from.
    pub fn add(
        &self,
        id: ChatSecretId,
        chat: ChatId,
        name: &str,
        value: &str,
        heirs: impl IntoIterator<Item = (ChatId, ChatId)>,
    ) {
        let mut state = self.write();
        state.live.retain(|live| live.id != id);
        state.live.push(Live {
            id,
            chat,
            name: name.to_owned(),
            value: value.to_owned(),
            retired: false,
        });
        for (heir, source) in heirs {
            let sources = state.sources.entry(heir).or_default();
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        state.changed();
        self.0.any.store(true, Ordering::Release);
    }

    /// Whether the value of `id` is known.
    #[must_use]
    pub fn has(&self, id: ChatSecretId) -> bool {
        self.any() && self.read().live.iter().any(|live| live.id == id)
    }

    /// The file of `id` is gone. Its value is still looked for until [`Self::forget`].
    pub fn retire(&self, id: ChatSecretId) {
        for live in &mut self.write().live {
            if live.id == id {
                live.retired = true;
            }
        }
    }

    /// The secrets whose files are gone and whose values are still looked for, each with its thread.
    #[must_use]
    pub fn retired(&self) -> Vec<(ChatSecretId, ChatId)> {
        if !self.any() {
            return Vec::new();
        }
        let state = self.read();
        let retired = state.live.iter().filter(|live| live.retired);
        retired.map(|live| (live.id, live.chat)).collect()
    }

    /// Stop looking for the value of `id`.
    pub fn forget(&self, id: ChatSecretId) {
        let mut state = self.write();
        state.live.retain(|live| live.id != id);
        state.changed();
        self.0.any.store(!state.live.is_empty(), Ordering::Release);
    }

    /// The new thread `chat` comes from `source` (its parent, or what it is a fork of).
    pub(crate) fn inherit(&self, chat: ChatId, source: ChatId) {
        if self.any() {
            let mut state = self.write();
            state.sources.entry(chat).or_default().push(source);
            state.scrubbers.remove(&chat);
        }
    }

    /// What removes the live values from `chat`'s text; `None` when it has none to remove.
    #[must_use]
    pub fn scrubber(&self, chat: ChatId) -> Option<Arc<Scrubber>> {
        if !self.any() {
            return None;
        }
        if let Some(made) = self.read().scrubbers.get(&chat) {
            return made.clone();
        }
        let mut state = self.write();
        let reaches = state.reaches(chat);
        let known = state
            .live
            .iter()
            .filter(|live| reaches.contains(&live.chat));
        let made = Scrubber::new(known.map(|s| (s.name.as_str(), s.value.as_str()))).map(Arc::new);
        state.scrubbers.insert(chat, made.clone());
        made
    }

    /// `text` without any thread's values, for what belongs to no thread: a plan's output, which
    /// an agent writes to through its tools.
    #[must_use]
    pub fn text_of_any<'t>(&self, text: &'t str) -> Cow<'t, str> {
        if !self.any() {
            return Cow::Borrowed(text);
        }
        let all = self.read().all.clone();
        match all {
            Some(all) => Cow::Owned(all.text(text).into_owned()),
            None => Cow::Borrowed(text),
        }
    }

    /// A line of otd's log without any thread's values.
    #[must_use]
    pub fn log_line<'t>(&self, line: &'t [u8]) -> Cow<'t, [u8]> {
        if !self.any() {
            return Cow::Borrowed(line);
        }
        let all = self.read().all.clone();
        match all {
            Some(all) => Cow::Owned(all.bytes(line).into_owned()),
            None => Cow::Borrowed(line),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_counts_for_its_thread_and_the_ones_that_come_from_it() {
        let secrets = LiveSecrets::default();
        let [chat, child, fork, grandchild, other] = std::array::from_fn(|_| ChatId::new_v7());
        secrets.inherit(other, chat);
        assert!(secrets.scrubber(chat).is_none());

        let id = ChatSecretId::new_v7();
        secrets.add(id, chat, "KEY", "hunter2-hunter2", [(child, chat)]);
        secrets.inherit(fork, chat);
        secrets.inherit(grandchild, child);
        for chat in [chat, child, fork, grandchild] {
            let scrubber = secrets.scrubber(chat).expect("it has the secret");
            assert_eq!(scrubber.text("hunter2-hunter2"), "[secret KEY]");
        }
        assert!(secrets.scrubber(other).is_none());
        assert_eq!(
            &*secrets.log_line(b"\xff hunter2-hunter2"),
            b"\xff [secret KEY]"
        );

        assert_eq!(secrets.text_of_any("hunter2-hunter2."), "[secret KEY].");

        secrets.retire(id);
        assert!(secrets.scrubber(chat).is_some());
        assert_eq!(secrets.retired(), [(id, chat)]);
        secrets.forget(id);
        assert!(!secrets.any());
        assert!(secrets.scrubber(chat).is_none());
        assert_eq!(&*secrets.log_line(b"hunter2-hunter2"), b"hunter2-hunter2");
    }

    #[test]
    fn debug_output_has_no_value() {
        let secrets = LiveSecrets::default();
        secrets.add(
            ChatSecretId::new_v7(),
            ChatId::new_v7(),
            "KEY",
            "hunter2-hunter2",
            [],
        );
        assert!(!format!("{secrets:?}").contains("hunter2"));
    }
}
