//! A generic toast queue with injected time: pure, synchronous, no I/O, no async.
//!
//! The queue decides which toasts show, in what order, and when each one is due; a UI draws
//! [`ToastQueue::visible`] and owns the real timers. `now` is a [`Duration`] since an arbitrary
//! start (the caller's clock), so tests drive time by hand.
//!
//! # Rules
//!
//! - At most [`MAX_VISIBLE`] toasts show, newest first; the rest are queued ([`ToastQueue::overflow`],
//!   "+N more") and become visible as visible ones are dismissed or expire.
//! - A toast's timer runs only while it is visible and not hovered. A queued toast has no timer;
//!   one pushed out of view by newer toasts pauses with its remaining time kept.
//! - Pushing a spec whose `key` matches an existing toast (visible or queued) replaces it in
//!   place: same id and position, new content, timer restarted.
//! - Hovering pauses and stores the remaining time; leaving resumes from it. A toast pushed out
//!   of view loses its hover (its view never sends the leave), so it resumes when promoted.
//! - Every toast has a *generation* that bumps whenever its timer is (re)started or paused, so a
//!   timer scheduled for an older generation is a no-op ([`ToastQueue::expire`] returns `false`).
//!
//! # Driving timers
//!
//! After any mutation (`push`, `dismiss`, `set_hovered`, `expire`) call [`ToastQueue::take_timers`]
//! with the current time and schedule each returned [`Timer`] once; when it fires, call
//! `expire(id, generation, now)`. `take_timers` is also where a toast promoted from the queue
//! starts its clock, so call it with the real current time. For a progress bar use
//! [`ToastQueue::remaining`] against [`Toast::total`].

use std::time::Duration;

/// How many toasts are visible at once; the rest wait in the queue.
pub const MAX_VISIBLE: usize = 3;

/// How many actions a toast keeps; extra ones are dropped in [`ToastQueue::push`].
pub const MAX_ACTIONS: usize = 2;

const SHORT: Duration = Duration::from_secs(4);
const LONG: Duration = Duration::from_secs(6);

/// A toast's identity, stable for its life (a keyed replacement keeps it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ToastId(pub u64);

/// An action's index within its toast's actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ToastActionId(pub u8);

/// What a toast is about; picks the default duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastTone {
    /// Neutral information.
    Info,
    /// Something finished.
    Success,
    /// Something needs attention.
    Warning,
    /// Something failed.
    Error,
}

/// How long a toast stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastDuration {
    /// By tone: info and success 4 s, warning 6 s, error sticky.
    #[default]
    Auto,
    /// Until dismissed.
    Sticky,
    /// Exactly this long.
    After(Duration),
}

impl ToastDuration {
    /// The time a toast of `tone` stays, `None` when sticky.
    fn resolve(self, tone: ToastTone) -> Option<Duration> {
        match self {
            Self::Sticky => None,
            Self::After(d) => Some(d),
            Self::Auto => match tone {
                ToastTone::Info | ToastTone::Success => Some(SHORT),
                ToastTone::Warning => Some(LONG),
                ToastTone::Error => None,
            },
        }
    }
}

/// A button on a toast carrying the caller's action value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastAction<A> {
    /// The button text.
    pub label: String,
    /// What the caller does when it is pressed.
    pub action: A,
    /// Whether the caller should dismiss the toast after running it.
    pub dismiss_on_run: bool,
}

/// What to show; build with [`ToastSpec::new`] and the `with_*` methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastSpec<A> {
    /// Drives the default duration and the look.
    pub tone: ToastTone,
    /// The headline.
    pub title: String,
    /// Optional detail under the title.
    pub body: Option<String>,
    /// Text a "copy" button puts on the clipboard.
    pub copy_text: Option<String>,
    /// Up to [`MAX_ACTIONS`] buttons; [`ToastQueue::push`] drops the rest.
    pub actions: Vec<ToastAction<A>>,
    /// How long it stays.
    pub duration: ToastDuration,
    /// A spec with the same key replaces the toast that has it.
    pub key: Option<String>,
    /// Whether the UI offers a close button. [`ToastQueue::dismiss`] works either way.
    pub dismissible: bool,
}

impl<A> ToastSpec<A> {
    /// A dismissible toast with an automatic duration and nothing else.
    pub fn new(tone: ToastTone, title: impl Into<String>) -> Self {
        Self {
            tone,
            title: title.into(),
            body: None,
            copy_text: None,
            actions: Vec::new(),
            duration: ToastDuration::Auto,
            key: None,
            dismissible: true,
        }
    }

    /// Sets the detail text.
    #[must_use]
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Sets the text the copy button copies.
    #[must_use]
    pub fn with_copy_text(mut self, text: impl Into<String>) -> Self {
        self.copy_text = Some(text.into());
        self
    }

    /// Adds an action button. A third one is dropped when the toast is pushed.
    #[must_use]
    pub fn with_action(
        mut self,
        label: impl Into<String>,
        action: A,
        dismiss_on_run: bool,
    ) -> Self {
        self.actions.push(ToastAction {
            label: label.into(),
            action,
            dismiss_on_run,
        });
        self
    }

    /// Sets the duration.
    #[must_use]
    pub fn with_duration(mut self, duration: ToastDuration) -> Self {
        self.duration = duration;
        self
    }

    /// Sets the replacement key.
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Sets whether the UI offers a close button.
    #[must_use]
    pub fn with_dismissible(mut self, dismissible: bool) -> Self {
        self.dismissible = dismissible;
        self
    }
}

/// A timer for the caller to schedule: call `expire(id, generation, now)` after `after`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timer {
    /// The toast.
    pub id: ToastId,
    /// The generation to hand back to [`ToastQueue::expire`].
    pub generation: u64,
    /// The delay from the `now` given to [`ToastQueue::take_timers`].
    pub after: Duration,
}

/// A toast in the queue.
#[derive(Debug, Clone)]
pub struct Toast<A> {
    id: ToastId,
    spec: ToastSpec<A>,
    /// The full duration, `None` when sticky.
    total: Option<Duration>,
    /// Time left as of `started`, or as of now when `started` is `None`.
    remaining: Duration,
    /// When the running timer began; `None` while paused, queued or sticky.
    started: Option<Duration>,
    generation: u64,
    /// Whether the current generation was handed out by `take_timers`.
    scheduled: bool,
    hovered: bool,
}

impl<A> Toast<A> {
    fn new(id: ToastId, mut spec: ToastSpec<A>) -> Self {
        spec.actions.truncate(MAX_ACTIONS);
        let total = spec.duration.resolve(spec.tone);
        Self {
            id,
            spec,
            total,
            remaining: total.unwrap_or_default(),
            started: None,
            generation: 0,
            scheduled: false,
            hovered: false,
        }
    }

    /// Its id.
    pub fn id(&self) -> ToastId {
        self.id
    }

    /// What it shows.
    pub fn spec(&self) -> &ToastSpec<A> {
        &self.spec
    }

    /// Its full duration, `None` when sticky.
    pub fn total(&self) -> Option<Duration> {
        self.total
    }

    /// Bumps on every timer restart or pause.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The time left as of the moment the current timer started or paused (the start of its
    /// [`Self::generation`]), `None` when sticky. Unlike [`ToastQueue::remaining`] it does not
    /// move with the clock, so a view built from it is stable until the generation changes.
    pub fn remaining_at_generation_start(&self) -> Option<Duration> {
        self.total?;
        Some(self.remaining)
    }

    /// Whether the pointer is over it.
    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    fn remaining_at(&self, now: Duration) -> Option<Duration> {
        self.total?;
        Some(match self.started {
            Some(start) => self.remaining.saturating_sub(now.saturating_sub(start)),
            None => self.remaining,
        })
    }
}

/// The queue. `A` is the caller's action type.
#[derive(Debug, Clone)]
pub struct ToastQueue<A> {
    /// Newest first; the first [`MAX_VISIBLE`] are visible.
    toasts: Vec<Toast<A>>,
    next_id: u64,
}

impl<A> Default for ToastQueue<A> {
    fn default() -> Self {
        Self {
            toasts: Vec::new(),
            next_id: 0,
        }
    }
}

impl<A> ToastQueue<A> {
    /// An empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a toast at the front, or replaces the one with the same `key` in place (keeping its
    /// id and position) and restarts its timer. Keeps the first [`MAX_ACTIONS`] actions.
    pub fn push(&mut self, spec: ToastSpec<A>, now: Duration) -> ToastId {
        let existing = spec.key.as_ref().and_then(|key| {
            self.toasts
                .iter()
                .position(|t| t.spec.key.as_ref() == Some(key))
        });
        let id = if let Some(index) = existing {
            let old = &self.toasts[index];
            let mut fresh = Toast::new(old.id, spec);
            fresh.generation = old.generation + 1;
            fresh.hovered = old.hovered;
            let id = fresh.id;
            self.toasts[index] = fresh;
            id
        } else {
            let id = ToastId(self.next_id);
            self.next_id += 1;
            self.toasts.insert(0, Toast::new(id, spec));
            id
        };
        self.settle(now);
        id
    }

    /// Removes a toast, visible or queued. Returns whether it existed. A queued toast it
    /// promotes starts its clock at the next [`Self::take_timers`].
    pub fn dismiss(&mut self, id: ToastId) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        self.toasts.len() != before
    }

    /// Removes the toast with `key`, visible or queued. Returns whether there was one.
    pub fn dismiss_key(&mut self, key: &str) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.spec.key.as_deref() != Some(key));
        self.toasts.len() != before
    }

    /// Pauses (`true`) or resumes (`false`) a toast's timer. Pausing keeps the time left. A
    /// queued toast cannot be hovered (it has no view), so `true` is ignored for it. No-op when
    /// nothing changes or the id is unknown.
    pub fn set_hovered(&mut self, id: ToastId, hovered: bool, now: Duration) {
        let Some(index) = self.toasts.iter().position(|t| t.id == id) else {
            return;
        };
        let toast = &mut self.toasts[index];
        if (hovered && index >= MAX_VISIBLE) || toast.hovered == hovered {
            return;
        }
        toast.hovered = hovered;
        if hovered {
            pause(toast, now);
        }
        self.settle(now);
    }

    /// A timer fired: removes the toast and returns `true` only when `generation` is current and
    /// its time is up. A stale generation or an unknown id is a no-op (`false`). A current
    /// generation that fires early (the caller's clock and its timer disagree by a few ms) also
    /// returns `false`, but re-arms: the next [`Self::take_timers`] hands out a timer for the
    /// time left, so the toast never sticks.
    pub fn expire(&mut self, id: ToastId, generation: u64, now: Duration) -> bool {
        let Some(index) = self
            .toasts
            .iter()
            .position(|t| t.id == id && t.generation == generation && t.started.is_some())
        else {
            return false;
        };
        if self.toasts[index].remaining_at(now) == Some(Duration::ZERO) {
            self.toasts.remove(index);
            self.settle(now);
            true
        } else {
            self.toasts[index].scheduled = false;
            false
        }
    }

    /// The visible toasts, newest first.
    pub fn visible(&self) -> impl Iterator<Item = &Toast<A>> {
        self.toasts.iter().take(MAX_VISIBLE)
    }

    /// How many toasts wait behind the visible ones ("+N more").
    pub fn overflow(&self) -> usize {
        self.toasts.len().saturating_sub(MAX_VISIBLE)
    }

    /// A toast by id, visible or queued.
    pub fn get(&self, id: ToastId) -> Option<&Toast<A>> {
        self.toasts.iter().find(|t| t.id == id)
    }

    /// Its current generation.
    pub fn generation(&self, id: ToastId) -> Option<u64> {
        self.get(id).map(Toast::generation)
    }

    /// Time left, for a progress bar. `None` when sticky or unknown. Frozen while hovered or
    /// queued.
    pub fn remaining(&self, id: ToastId, now: Duration) -> Option<Duration> {
        self.get(id)?.remaining_at(now)
    }

    /// The delay from `now` to schedule an `expire` for, `None` when sticky, hovered, queued
    /// (no timer yet) or unknown.
    pub fn next_deadline(&self, id: ToastId, now: Duration) -> Option<Duration> {
        let toast = self.get(id)?;
        toast.started?;
        toast.remaining_at(now)
    }

    /// Starts the clock of every visible, unhovered, non-sticky toast that has none (new,
    /// promoted or resumed) and returns the timers not yet handed out, newest first. Each timer
    /// is returned once; call this after every mutation.
    pub fn take_timers(&mut self, now: Duration) -> Vec<Timer> {
        self.settle(now);
        let mut timers = Vec::new();
        for toast in &mut self.toasts {
            if toast.started.is_some()
                && !toast.scheduled
                && let Some(after) = toast.remaining_at(now)
            {
                toast.scheduled = true;
                timers.push(Timer {
                    id: toast.id,
                    generation: toast.generation,
                    after,
                });
            }
        }
        timers
    }

    /// The action `action_id` of toast `id`. The caller runs it, then dismisses the toast when
    /// `dismiss_on_run` says so.
    pub fn action(&self, id: ToastId, action_id: ToastActionId) -> Option<&ToastAction<A>> {
        self.get(id)?.spec.actions.get(usize::from(action_id.0))
    }

    /// Pauses toasts pushed out of view (clearing their hover: a view that is gone never sends
    /// mouseleave), starts those that should run.
    fn settle(&mut self, now: Duration) {
        for (index, toast) in self.toasts.iter_mut().enumerate() {
            if index >= MAX_VISIBLE {
                toast.hovered = false;
                pause(toast, now);
            } else if toast.total.is_some() && toast.started.is_none() && !toast.hovered {
                toast.started = Some(now);
                toast.generation += 1;
                toast.scheduled = false;
            }
        }
    }
}

/// Stops a running timer, keeping the time left; a stale timer for it becomes a no-op.
fn pause<A>(toast: &mut Toast<A>, now: Duration) {
    if toast.started.is_some() {
        toast.remaining = toast.remaining_at(now).unwrap_or_default();
        toast.started = None;
        toast.generation += 1;
        toast.scheduled = false;
    }
}

#[cfg(test)]
mod tests;
