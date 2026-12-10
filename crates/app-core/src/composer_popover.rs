//! The composer's caret-anchored popover, shared by its menus (the `@` file menu, and the `/`
//! command menu once it moves here): which token at the caret it belongs to, its entries, the
//! highlighted one, and what the keyboard does to it (ADR-22: both UIs draw it, neither decides).
//!
//! The popover is anchored to the trigger character (`@`, `/`) of the token the caret is in, as a
//! UTF-16 offset of the draft, the unit both text fields count in (see [`crate::composer_editor`]).
//! A UI positions the menu there; the model uses it to tell one token from another.
//!
//! Keys: **Up** and **Down** move the highlight, wrapping at either end; **Accept** (Enter or Tab)
//! picks the highlighted entry; **Dismiss** (Esc) closes the popover, and it stays closed while
//! the caret is still in the same token ([`PopoverSlot`]).

/// A key an open popover takes over; the UI sends it instead of the key's usual effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverKey {
    /// The previous entry (wraps to the last).
    Up,
    /// The next entry (wraps to the first).
    Down,
    /// Enter or Tab: pick the highlighted entry.
    Accept,
    /// Esc: close the popover until the caret leaves this token.
    Dismiss,
}

/// What a key asks the popover's owner to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverAction {
    /// Nothing beyond the popover's own state (the highlight moved, or there was nothing to do).
    None,
    /// Pick the entry at this index.
    Accept(usize),
    /// The popover was closed.
    Dismissed,
}

/// An open popover: its anchor, entries and highlighted entry, and whatever else its menu keeps
/// about the token (`extra`: the `@` menu's query and the checkouts it searches).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Popover<T, X = ()> {
    anchor: u32,
    entries: Vec<T>,
    highlighted: usize,
    pub extra: X,
}

impl<T, X> Popover<T, X> {
    /// An empty popover anchored at `anchor` (UTF-16), its first entry highlighted once it has one.
    #[must_use]
    pub const fn new(anchor: u32, extra: X) -> Self {
        Self {
            anchor,
            entries: Vec::new(),
            highlighted: 0,
            extra,
        }
    }

    /// The token was typed on: keep the entries (until the next search answers, so the menu does
    /// not flicker) and highlight the first again.
    pub const fn restart(&mut self) {
        self.highlighted = 0;
    }

    /// The UTF-16 offset of the token's trigger character.
    #[must_use]
    pub const fn anchor(&self) -> u32 {
        self.anchor
    }

    #[must_use]
    pub fn entries(&self) -> &[T] {
        &self.entries
    }

    /// The highlighted entry's index; meaningless while there are no entries.
    #[must_use]
    pub const fn highlighted(&self) -> usize {
        self.highlighted
    }

    /// Replace the entries (a new search answered): the first is highlighted again.
    pub fn set_entries(&mut self, entries: Vec<T>) {
        self.entries = entries;
        self.highlighted = 0;
    }

    /// Up and Down move the highlight; Accept picks it, when there is an entry. Dismiss is the
    /// slot's ([`PopoverSlot::key`]), so here it does nothing.
    pub fn key(&mut self, key: PopoverKey) -> PopoverAction {
        let Some(last) = self.entries.len().checked_sub(1) else {
            return PopoverAction::None;
        };
        match key {
            PopoverKey::Up => {
                self.highlighted = if self.highlighted == 0 || self.highlighted > last {
                    last
                } else {
                    self.highlighted - 1
                };
                PopoverAction::None
            }
            PopoverKey::Down => {
                self.highlighted = if self.highlighted >= last {
                    0
                } else {
                    self.highlighted + 1
                };
                PopoverAction::None
            }
            PopoverKey::Accept => PopoverAction::Accept(self.highlighted.min(last)),
            PopoverKey::Dismiss => PopoverAction::None,
        }
    }
}

/// A popover that may be open, and the token the user closed it on, so it stays closed while the
/// caret is still in that token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PopoverSlot<T, X = ()> {
    open: Option<Popover<T, X>>,
    dismissed: Option<u32>,
}

impl<T, X> Default for PopoverSlot<T, X> {
    fn default() -> Self {
        Self {
            open: None,
            dismissed: None,
        }
    }
}

impl<T, X> PopoverSlot<T, X> {
    #[must_use]
    pub const fn get(&self) -> Option<&Popover<T, X>> {
        self.open.as_ref()
    }

    pub const fn get_mut(&mut self) -> Option<&mut Popover<T, X>> {
        self.open.as_mut()
    }

    /// Whether a popover for a token anchored at `anchor` may open: not while the user has
    /// dismissed that token. Seeing a different token (or none, [`Self::clear`]) forgets the
    /// dismissal.
    pub fn allows(&mut self, anchor: u32) -> bool {
        if self.dismissed == Some(anchor) {
            return false;
        }
        self.dismissed = None;
        true
    }

    /// Open (or replace) the popover.
    pub fn open(&mut self, popover: Popover<T, X>) {
        self.open = Some(popover);
    }

    /// Close and return the popover, if one was open.
    pub const fn take(&mut self) -> Option<Popover<T, X>> {
        self.open.take()
    }

    /// The caret is in no token: close the popover and forget any dismissal.
    pub fn clear(&mut self) -> Option<Popover<T, X>> {
        self.dismissed = None;
        self.open.take()
    }

    /// Apply a key to the open popover. Dismiss closes it and remembers its token.
    pub fn key(&mut self, key: PopoverKey) -> PopoverAction {
        let Some(open) = &mut self.open else {
            return PopoverAction::None;
        };
        if key == PopoverKey::Dismiss {
            self.dismissed = Some(open.anchor);
            self.open = None;
            return PopoverAction::Dismissed;
        }
        open.key(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popover(n: usize) -> Popover<usize> {
        let mut p = Popover::new(3, ());
        p.set_entries((0..n).collect());
        p
    }

    #[test]
    fn up_and_down_wrap() {
        let mut p = popover(3);
        assert_eq!(p.highlighted(), 0);
        assert_eq!(p.key(PopoverKey::Up), PopoverAction::None);
        assert_eq!(p.highlighted(), 2);
        p.key(PopoverKey::Down);
        assert_eq!(p.highlighted(), 0);
        p.key(PopoverKey::Down);
        p.key(PopoverKey::Down);
        assert_eq!(p.highlighted(), 2);
        p.key(PopoverKey::Up);
        assert_eq!(p.highlighted(), 1);
    }

    #[test]
    fn accept_picks_the_highlight_and_new_entries_reset_it() {
        let mut p = popover(3);
        p.key(PopoverKey::Down);
        assert_eq!(p.key(PopoverKey::Accept), PopoverAction::Accept(1));
        p.set_entries(vec![7, 8]);
        assert_eq!(p.highlighted(), 0);
        assert_eq!(p.key(PopoverKey::Accept), PopoverAction::Accept(0));
    }

    #[test]
    fn keys_on_an_empty_popover_do_nothing() {
        let mut p = popover(0);
        for key in [PopoverKey::Up, PopoverKey::Down, PopoverKey::Accept] {
            assert_eq!(p.key(key), PopoverAction::None);
        }
        assert_eq!(p.highlighted(), 0);
    }

    #[test]
    fn dismiss_keeps_the_token_closed_until_the_caret_leaves_it() {
        let mut slot = PopoverSlot::default();
        assert!(slot.allows(3));
        slot.open(popover(2));
        assert_eq!(slot.key(PopoverKey::Dismiss), PopoverAction::Dismissed);
        assert!(slot.get().is_none());
        assert!(!slot.allows(3), "the same token stays closed");
        assert!(slot.allows(9), "another token opens");
        assert!(slot.allows(3), "and the first one may open again after");

        slot.open(popover(2));
        slot.key(PopoverKey::Dismiss);
        slot.clear();
        assert!(slot.allows(3), "leaving every token forgets the dismissal");
    }

    #[test]
    fn keys_reach_the_open_popover_only() {
        let mut slot: PopoverSlot<usize> = PopoverSlot::default();
        assert_eq!(slot.key(PopoverKey::Accept), PopoverAction::None);
        assert_eq!(slot.key(PopoverKey::Dismiss), PopoverAction::None);
        slot.open(popover(2));
        slot.key(PopoverKey::Down);
        assert_eq!(slot.key(PopoverKey::Accept), PopoverAction::Accept(1));
    }
}
