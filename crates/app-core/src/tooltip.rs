//! The shared tooltip's content, timing and placement, free of any UI framework so both are tested
//! headless. The Dioxus UI (`crates/ui/src/tooltip.rs`) feeds it pointer, focus and clock events and
//! draws what it answers.
//!
//! Content is structured, never markup: a title, an optional muted detail and optional shortcut key
//! caps. Timing and placement constants live here, once.

/// How long the pointer rests on a trigger before the first tip shows.
pub const SHOW_DELAY_MS: u64 = 700;
/// After a tip was visible, another trigger entered within this long shows its tip at once.
pub const WARM_MS: u64 = 500;
/// The space between the trigger and the tip, in CSS pixels (before text scaling).
pub const GAP_PX: f64 = 6.0;
/// The least space the tip keeps from a window edge, in CSS pixels.
pub const EDGE_PX: f64 = 8.0;

/// What a tooltip says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tip {
    /// The action or name, in body weight.
    pub title: String,
    /// One or two muted sentences under the title.
    pub detail: Option<String>,
    /// Key caps, one label per cap: `["⌘", "N"]`.
    pub shortcut: Vec<String>,
}

impl Tip {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: None,
            shortcut: Vec::new(),
        }
    }

    #[must_use]
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    #[must_use]
    pub fn shortcut<I, S>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.shortcut = keys.into_iter().map(Into::into).collect();
        self
    }

    /// The tip as one line of plain text, `"Title (⌘N)"`: for a surface with no key caps.
    pub fn plain(&self) -> String {
        if self.shortcut.is_empty() {
            self.title.clone()
        } else {
            let keys = self
                .shortcut
                .join(if self.shortcut.first().is_some_and(|k| k == "Ctrl") {
                    "+"
                } else {
                    ""
                });
            format!("{} ({keys})", self.title)
        }
    }
}

/// What the page should do after an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// Show the tip after this many milliseconds (0: now).
    ShowAfter(u64),
    /// Hide the tip, and drop any pending show.
    Hide,
    /// Nothing changes.
    Keep,
}

/// The show/warm/hide state machine. Times are milliseconds on any monotonic clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TipClock {
    visible: bool,
    last_hidden_at: Option<u64>,
}

impl TipClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// The pointer entered a trigger: immediate while a tip is up or was up a moment ago, else
    /// after [`SHOW_DELAY_MS`].
    pub fn pointer_enter(&mut self, now: u64) -> Cue {
        if self.visible || self.is_warm(now) {
            Cue::ShowAfter(0)
        } else {
            Cue::ShowAfter(SHOW_DELAY_MS)
        }
    }

    /// Keyboard focus (`:focus-visible`) always shows at once.
    pub fn focus(&mut self, _now: u64) -> Cue {
        Cue::ShowAfter(0)
    }

    /// The delayed show fired: the tip is now visible. A show whose trigger already lost the pointer
    /// is dropped by the caller; this only records the state.
    pub fn shown(&mut self) {
        self.visible = true;
    }

    /// The pointer left, went down, the page scrolled or Escape was pressed.
    pub fn hide(&mut self, now: u64) -> Cue {
        if self.visible {
            self.visible = false;
            self.last_hidden_at = Some(now);
        }
        Cue::Hide
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    fn is_warm(&self, now: u64) -> bool {
        self.last_hidden_at
            .is_some_and(|at| now.saturating_sub(at) <= WARM_MS)
    }
}

/// A rectangle in window coordinates (CSS pixels).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Which side of the trigger the tip sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

/// Where to put the tip: its top-left corner in window coordinates and its side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub side: Side,
}

/// Centers a tip of `tip` size above `trigger`; flips below when it would leave the top of the
/// window and shifts sideways to stay `edge` inside the left and right edges. `gap` is the space
/// to the trigger. Below wins over clipping when neither side fits.
pub fn place(trigger: Rect, tip: Rect, window: Rect, gap: f64, edge: f64) -> Placement {
    let above_y = trigger.y - gap - tip.h;
    let below_y = trigger.y + trigger.h + gap;
    let fits_above = above_y >= window.y + edge;
    let fits_below = below_y + tip.h <= window.y + window.h - edge;
    let (side, y) = if fits_above || !fits_below {
        (Side::Above, above_y.max(window.y + edge))
    } else {
        (Side::Below, below_y)
    };
    let (side, y) = if !fits_above && !fits_below {
        (
            Side::Below,
            below_y
                .min(window.y + window.h - edge - tip.h)
                .max(window.y + edge),
        )
    } else {
        (side, y)
    };
    let centered = trigger.x + trigger.w / 2.0 - tip.w / 2.0;
    let max_x = (window.x + window.w - edge - tip.w).max(window.x + edge);
    let x = centered.clamp(window.x + edge, max_x);
    Placement { x, y, side }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    };

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn the_first_tip_waits_for_the_delay() {
        let mut clock = TipClock::new();
        assert_eq!(clock.pointer_enter(0), Cue::ShowAfter(SHOW_DELAY_MS));
    }

    #[test]
    fn moving_between_triggers_while_visible_shows_at_once() {
        let mut clock = TipClock::new();
        clock.shown();
        assert_eq!(clock.pointer_enter(1000), Cue::ShowAfter(0));
    }

    #[test]
    fn a_tip_hidden_a_moment_ago_keeps_the_next_one_warm() {
        let mut clock = TipClock::new();
        clock.shown();
        assert_eq!(clock.hide(1000), Cue::Hide);
        assert_eq!(clock.pointer_enter(1000 + WARM_MS), Cue::ShowAfter(0));
    }

    #[test]
    fn the_warm_window_ends() {
        let mut clock = TipClock::new();
        clock.shown();
        clock.hide(1000);
        assert_eq!(
            clock.pointer_enter(1000 + WARM_MS + 1),
            Cue::ShowAfter(SHOW_DELAY_MS)
        );
    }

    #[test]
    fn a_hide_with_nothing_shown_does_not_warm_the_next() {
        let mut clock = TipClock::new();
        assert_eq!(clock.pointer_enter(0), Cue::ShowAfter(SHOW_DELAY_MS));
        assert_eq!(clock.hide(100), Cue::Hide);
        assert_eq!(clock.pointer_enter(200), Cue::ShowAfter(SHOW_DELAY_MS));
    }

    #[test]
    fn keyboard_focus_shows_with_no_delay() {
        let mut clock = TipClock::new();
        assert_eq!(clock.focus(0), Cue::ShowAfter(0));
    }

    #[test]
    fn hiding_clears_the_visible_state() {
        let mut clock = TipClock::new();
        clock.shown();
        assert!(clock.visible());
        clock.hide(5);
        assert!(!clock.visible());
    }

    #[test]
    fn a_tip_sits_centered_above_its_trigger() {
        let p = place(
            rect(380.0, 300.0, 40.0, 20.0),
            rect(0.0, 0.0, 100.0, 30.0),
            WINDOW,
            6.0,
            8.0,
        );
        assert_eq!(
            p,
            Placement {
                x: 350.0,
                y: 264.0,
                side: Side::Above
            }
        );
    }

    #[test]
    fn a_tip_flips_below_at_the_top_edge() {
        let p = place(
            rect(380.0, 10.0, 40.0, 20.0),
            rect(0.0, 0.0, 100.0, 30.0),
            WINDOW,
            6.0,
            8.0,
        );
        assert_eq!(p.side, Side::Below);
        assert_eq!(p.y, 36.0);
    }

    #[test]
    fn a_tip_shifts_in_from_the_side_edges() {
        let left = place(
            rect(0.0, 300.0, 20.0, 20.0),
            rect(0.0, 0.0, 100.0, 30.0),
            WINDOW,
            6.0,
            8.0,
        );
        assert_eq!(left.x, 8.0);
        let right = place(
            rect(780.0, 300.0, 20.0, 20.0),
            rect(0.0, 0.0, 100.0, 30.0),
            WINDOW,
            6.0,
            8.0,
        );
        assert_eq!(right.x, 692.0);
    }

    #[test]
    fn a_tip_wider_than_the_window_pins_to_the_left_edge() {
        let p = place(
            rect(100.0, 300.0, 20.0, 20.0),
            rect(0.0, 0.0, 900.0, 30.0),
            WINDOW,
            6.0,
            8.0,
        );
        assert_eq!(p.x, 8.0);
    }

    #[test]
    fn plain_text_joins_the_key_caps() {
        assert_eq!(
            Tip::new("New thread").shortcut(["⌘", "N"]).plain(),
            "New thread (⌘N)"
        );
        assert_eq!(
            Tip::new("New thread").shortcut(["Ctrl", "N"]).plain(),
            "New thread (Ctrl+N)"
        );
        assert_eq!(Tip::new("New group").plain(), "New group");
    }
}
