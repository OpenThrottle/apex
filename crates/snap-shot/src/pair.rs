//! When both keys of one modifier count as a press: decided from what the keyboard looks like at
//! each look at it, never from which keys were typed.

use std::time::{Duration, Instant};

/// The keyboard as one look finds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    pub left: bool,
    pub right: bool,
    /// How many keys, modifiers aside, were pressed so far: a count, which says nothing of which.
    pub typed: u32,
}

/// Both keys of a modifier, pressed together with nothing typed since both were last up.
#[derive(Debug, Default)]
pub(crate) struct Pair {
    /// The count when both keys were last seen up; `None` once that press is spent, by firing or by
    /// a typed key, and before they were first seen up.
    typed_when_up: Option<u32>,
}

impl Pair {
    /// Whether the pair was pressed as of this look.
    pub(crate) fn look(&mut self, held: Held) -> bool {
        if !held.left && !held.right {
            self.typed_when_up = Some(held.typed);
            return false;
        }
        if self.typed_when_up != Some(held.typed) {
            self.typed_when_up = None;
            return false;
        }
        let both = held.left && held.right;
        if both {
            self.typed_when_up = None;
        }
        both
    }
}

/// How long after a press another counts for nothing, so one gesture takes one picture.
const COOLDOWN: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub(crate) struct Cooldown {
    last: Option<Instant>,
}

impl Cooldown {
    /// Whether a press at `now` counts.
    pub(crate) fn allows(&mut self, now: Instant) -> bool {
        let allowed = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= COOLDOWN);
        if allowed {
            self.last = Some(now);
        }
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UP: (bool, bool) = (false, false);
    const LEFT: (bool, bool) = (true, false);
    const RIGHT: (bool, bool) = (false, true);
    const BOTH: (bool, bool) = (true, true);

    /// How often the pair fires over these looks: the keys held, and the count of typed keys.
    fn fires(looks: &[((bool, bool), u32)]) -> usize {
        let mut pair = Pair::default();
        looks
            .iter()
            .filter(|((left, right), typed)| {
                pair.look(Held {
                    left: *left,
                    right: *right,
                    typed: *typed,
                })
            })
            .count()
    }

    #[test]
    fn a_clean_press_fires_once_however_it_starts() {
        assert_eq!(fires(&[(UP, 7), (BOTH, 7), (UP, 7)]), 1);
        assert_eq!(fires(&[(UP, 7), (LEFT, 7), (BOTH, 7), (UP, 7)]), 1);
        assert_eq!(fires(&[(UP, 7), (RIGHT, 7), (BOTH, 7), (LEFT, 7)]), 1);
    }

    #[test]
    fn holding_does_not_repeat_and_both_must_come_up_first() {
        assert_eq!(fires(&[(UP, 0), (BOTH, 0), (BOTH, 0), (BOTH, 0)]), 1);
        assert_eq!(fires(&[(UP, 0), (BOTH, 0), (LEFT, 0), (BOTH, 0)]), 1);
        assert_eq!(fires(&[(UP, 0), (BOTH, 0), (UP, 0), (BOTH, 0)]), 2);
    }

    #[test]
    fn one_key_alone_does_not_fire() {
        assert_eq!(fires(&[(UP, 0), (LEFT, 0), (LEFT, 0), (UP, 0)]), 0);
        assert_eq!(fires(&[(UP, 0), (LEFT, 0), (UP, 0), (RIGHT, 0)]), 0);
        assert_eq!(fires(&[(UP, 0), (LEFT, 0), (RIGHT, 0)]), 0);
    }

    #[test]
    fn typing_capitals_with_both_shifts_does_not_fire() {
        // A capital with the left key, then the right key goes down before the left is up.
        assert_eq!(
            fires(&[(UP, 0), (LEFT, 0), (LEFT, 1), (BOTH, 1), (RIGHT, 2)]),
            0
        );
        // The letter lands between the same two looks as the second key.
        assert_eq!(fires(&[(UP, 0), (LEFT, 0), (BOTH, 1), (BOTH, 1)]), 0);
        // Clean again once both were up.
        assert_eq!(
            fires(&[(UP, 0), (LEFT, 1), (BOTH, 1), (UP, 1), (BOTH, 1)]),
            1
        );
    }

    #[test]
    fn keys_held_as_the_watch_starts_do_not_fire() {
        assert_eq!(fires(&[(BOTH, 0), (BOTH, 0), (LEFT, 0), (BOTH, 0)]), 0);
    }

    #[test]
    fn a_press_right_after_another_is_ignored() {
        let start = Instant::now();
        let mut cooldown = Cooldown::default();
        assert!(cooldown.allows(start));
        assert!(!cooldown.allows(start + COOLDOWN / 2));
        assert!(cooldown.allows(start + COOLDOWN));
    }
}
