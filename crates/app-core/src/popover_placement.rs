//! Where an anchored popover opens so it stays on screen. Pure geometry with no UI framework: a view
//! measures the anchor and the visible bounds, calls [`place_popover`], and applies the result.

/// A rectangle in one coordinate space (y grows downward).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn bottom(&self) -> f64 {
        self.y + self.height
    }

    fn right(&self) -> f64 {
        self.x + self.width
    }
}

/// A popover's natural size, before any cap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// Which side of the anchor the popover opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
}

/// The result of [`place_popover`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub side: Side,
    /// The tallest the popover may be on `side`: its natural height, or the room there if less.
    pub max_height: f64,
    /// Shift from the popover's left edge aligned with the anchor's: negative moves it left.
    pub offset_x: f64,
}

/// Choose a side, a height cap and a horizontal shift. `preferred` wins unless it lacks the
/// popover's natural height and the other side has more room; `margin` is kept clear of the
/// bounds' edges.
pub fn place_popover(
    anchor: Rect,
    bounds: Rect,
    natural: Size,
    preferred: Side,
    margin: f64,
) -> Placement {
    let above = (anchor.y - bounds.y - margin).max(0.0);
    let below = (bounds.bottom() - anchor.bottom() - margin).max(0.0);
    let (room_pref, room_other, other) = match preferred {
        Side::Top => (above, below, Side::Bottom),
        Side::Bottom => (below, above, Side::Top),
    };
    let (side, room) = if room_pref >= natural.height || room_pref >= room_other {
        (preferred, room_pref)
    } else {
        (other, room_other)
    };

    // Align the popover's left edge with the anchor's, then shift it back inside the bounds. A
    // popover wider than the bounds sticks to the left edge.
    let min_left = bounds.x + margin;
    let max_left = bounds.right() - margin - natural.width;
    let left = if max_left < min_left {
        min_left
    } else {
        anchor.x.clamp(min_left, max_left)
    };

    Placement {
        side,
        max_height: natural.height.min(room),
        offset_x: left - anchor.x,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1000.0,
        height: 800.0,
    };
    const NATURAL: Size = Size {
        width: 300.0,
        height: 400.0,
    };

    fn place(anchor: Rect, preferred: Side) -> Placement {
        place_popover(anchor, BOUNDS, NATURAL, preferred, 8.0)
    }

    #[test]
    fn stays_top_when_room_above() {
        let p = place(Rect::new(100.0, 600.0, 100.0, 40.0), Side::Top);
        assert_eq!(p.side, Side::Top);
        assert_eq!(p.max_height, 400.0);
        assert_eq!(p.offset_x, 0.0);
    }

    #[test]
    fn flips_to_bottom_without_room_above() {
        let p = place(Rect::new(100.0, 100.0, 100.0, 40.0), Side::Top);
        assert_eq!(p.side, Side::Bottom);
        assert_eq!(p.max_height, 400.0);
    }

    #[test]
    fn neither_fits_picks_larger_and_clamps() {
        let bounds = Rect::new(0.0, 0.0, 1000.0, 500.0);
        let p = place_popover(
            Rect::new(0.0, 200.0, 100.0, 40.0),
            bounds,
            NATURAL,
            Side::Top,
            8.0,
        );
        assert_eq!(p.side, Side::Bottom);
        assert_eq!(p.max_height, 252.0);
        let p = place_popover(
            Rect::new(0.0, 260.0, 100.0, 40.0),
            bounds,
            NATURAL,
            Side::Bottom,
            8.0,
        );
        assert_eq!(p.side, Side::Top);
        assert_eq!(p.max_height, 252.0);
    }

    #[test]
    fn clamps_at_left_edge() {
        let p = place(Rect::new(-50.0, 600.0, 100.0, 40.0), Side::Top);
        assert_eq!(p.offset_x, 58.0);
    }

    #[test]
    fn clamps_at_right_edge() {
        let p = place(Rect::new(900.0, 600.0, 80.0, 40.0), Side::Top);
        assert_eq!(p.offset_x, 692.0 - 900.0);
    }

    #[test]
    fn preferred_bottom_flips_to_top() {
        let p = place(Rect::new(100.0, 700.0, 100.0, 40.0), Side::Bottom);
        assert_eq!(p.side, Side::Top);
        assert_eq!(p.max_height, 400.0);
    }

    #[test]
    fn preferred_bottom_stays_with_room() {
        let p = place(Rect::new(100.0, 100.0, 100.0, 40.0), Side::Bottom);
        assert_eq!(p.side, Side::Bottom);
    }
}
