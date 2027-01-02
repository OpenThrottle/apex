//! Where an anchored popover opens so it stays on screen. Pure geometry with no UI framework: a view
//! measures the anchor and the visible bounds, calls [`place_popover`], and applies the result.
//!
//! The model selector has a size of its own and a layout per amount of room: [`place_panel`] says
//! where it goes and whether it is the tight layout, and [`sheet_max_height`] how tall it may be as a
//! bottom sheet. The numbers are here once; the webview's mirror of the rule takes them from
//! [`PanelSizes`] and the constants below.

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

/// What every popover keeps clear of the visible pane's edges, at the normal text size.
pub const EDGE: f64 = 8.0;
/// What is between a button and the popover it opened, at the normal text size.
pub const GAP: f64 = 4.0;
/// The widest window in which the model selector is a bottom sheet.
pub const SHEET_MAX_WINDOW: f64 = 700.0;
/// The widest window in which a touch screen gets the selector's larger rows.
pub const TOUCH_MAX_WINDOW: f64 = 1023.0;
/// How much of the visible height a sheet may take.
pub const SHEET_SHARE: f64 = 0.85;
/// An on-screen keyboard is taller than this. The bar iPadOS shows in its place, with a hardware
/// keyboard, is not.
pub const KEYBOARD_MIN: f64 = 190.0;

/// The model selector's size, and the least height its full layout is useful at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSizes {
    pub width: f64,
    pub height: f64,
    pub min_height: f64,
    /// Kept clear of the pane's edges.
    pub edge: f64,
    /// Between the button and the panel.
    pub gap: f64,
}

impl PanelSizes {
    pub const POINTER: Self = Self {
        width: 440.0,
        height: 400.0,
        min_height: 325.0,
        edge: EDGE,
        gap: GAP,
    };
    /// On a touch screen up to [`TOUCH_MAX_WINDOW`] wide: its rows are taller.
    pub const TOUCH: Self = Self {
        height: 460.0,
        min_height: 365.0,
        ..Self::POINTER
    };

    /// The sizes at a text size (`1.0` is the normal one).
    #[must_use]
    pub fn scaled(self, scale: f64) -> Self {
        Self {
            width: self.width * scale,
            height: self.height * scale,
            min_height: self.min_height * scale,
            edge: self.edge * scale,
            gap: self.gap * scale,
        }
    }
}

/// Where the model selector is, seen from its button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelSide {
    Below,
    Above,
    Right,
    Left,
    /// Over the composer: there is no room on any side.
    Over,
}

/// The result of [`place_panel`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelPlacement {
    pub side: PanelSide,
    pub rect: Rect,
    /// The pane is too short for the full layout, wherever the panel goes.
    pub tight: bool,
}

/// Where the model selector opens from `anchor`, its button, in `pane`, the visible part of the page
/// under its top bar.
///
/// - At its full height below the button, else above it.
/// - Else on the larger of those sides, as tall as the room, while that is at least `min_height`.
/// - Else beside the button, right then left, moved up or down to fit.
/// - Else over the composer.
#[must_use]
pub fn place_panel(anchor: Rect, pane: Rect, sizes: PanelSizes) -> PanelPlacement {
    let inner = Rect::new(
        pane.x + sizes.edge,
        pane.y + sizes.edge,
        (pane.width - 2.0 * sizes.edge).max(0.0),
        (pane.height - 2.0 * sizes.edge).max(0.0),
    );
    // A button scrolled out of the pane counts as being at its edge.
    let below = (inner.bottom() - anchor.bottom() - sizes.gap).clamp(0.0, inner.height);
    let above = (anchor.y - inner.y - sizes.gap).clamp(0.0, inner.height);
    let width = sizes.width.min(inner.width);
    let larger = if below >= above {
        (PanelSide::Below, below)
    } else {
        (PanelSide::Above, above)
    };
    let (side, height) = if below >= sizes.height {
        (PanelSide::Below, sizes.height)
    } else if above >= sizes.height {
        (PanelSide::Above, sizes.height)
    } else if larger.1 >= sizes.min_height {
        larger
    } else {
        let side = if inner.right() - anchor.right() - sizes.gap >= sizes.width {
            PanelSide::Right
        } else if anchor.x - inner.x - sizes.gap >= sizes.width {
            PanelSide::Left
        } else {
            PanelSide::Over
        };
        (side, sizes.height.min(inner.height))
    };
    let x = match side {
        PanelSide::Right => anchor.right() + sizes.gap,
        PanelSide::Left => anchor.x - sizes.gap - width,
        PanelSide::Below | PanelSide::Above | PanelSide::Over => anchor.x,
    };
    let y = match side {
        PanelSide::Below => anchor.bottom() + sizes.gap,
        PanelSide::Above => anchor.y - sizes.gap - height,
        PanelSide::Right | PanelSide::Left | PanelSide::Over => {
            anchor.y + (anchor.height - height) / 2.0
        }
    };
    PanelPlacement {
        side,
        rect: Rect::new(
            x.min(inner.right() - width).max(inner.x),
            y.min(inner.bottom() - height).max(inner.y),
            width,
            height,
        ),
        tight: inner.height < sizes.min_height,
    }
}

/// The tallest the selector may be as a bottom sheet: a share of the visible height or, on top of an
/// on-screen keyboard, all of it but the edge.
#[must_use]
pub fn sheet_max_height(visible_height: f64, keyboard: bool, scale: f64) -> f64 {
    if keyboard {
        (visible_height - EDGE * scale).max(0.0)
    } else {
        visible_height * SHEET_SHARE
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

    /// A composer's model chip.
    fn chip(x: f64, y: f64) -> Rect {
        Rect::new(x, y, 60.0, 28.0)
    }

    fn panel(anchor: Rect, pane: Rect) -> PanelPlacement {
        place_panel(anchor, pane, PanelSizes::POINTER)
    }

    /// The panel is in the pane, 8 px from its edges, and off its button unless it is over it.
    fn assert_fits(p: PanelPlacement, anchor: Rect, pane: Rect, edge: f64) {
        assert!(p.rect.x >= pane.x + edge, "{p:?}");
        assert!(p.rect.y >= pane.y + edge, "{p:?}");
        assert!(p.rect.right() <= pane.right() - edge, "{p:?}");
        assert!(p.rect.bottom() <= pane.bottom() - edge, "{p:?}");
        let apart = p.rect.x >= anchor.right()
            || p.rect.right() <= anchor.x
            || p.rect.y >= anchor.bottom()
            || p.rect.bottom() <= anchor.y;
        assert!(apart || p.side == PanelSide::Over, "{p:?}");
    }

    #[test]
    fn the_panel_opens_below_with_its_full_height_free() {
        // 400 px and the 4 px gap under the chip, to 8 px from the edge.
        let pane = Rect::new(0.0, 50.0, 1000.0, 600.0);
        let anchor = chip(300.0, 650.0 - 8.0 - 400.0 - 4.0 - 28.0);
        let p = panel(anchor, pane);
        assert_eq!(p.side, PanelSide::Below);
        assert_eq!(
            p.rect,
            Rect::new(300.0, anchor.bottom() + 4.0, 440.0, 400.0)
        );
        assert!(!p.tight);
        assert_fits(p, anchor, pane, 8.0);
        // Below wins even when there is more room above.
        let pane = Rect::new(0.0, 0.0, 1000.0, 1400.0);
        assert_eq!(panel(chip(300.0, 900.0), pane).side, PanelSide::Below);
    }

    #[test]
    fn the_panel_opens_above_in_a_thread() {
        let pane = Rect::new(0.0, 50.0, 1000.0, 650.0);
        let anchor = chip(300.0, 640.0);
        let p = panel(anchor, pane);
        assert_eq!(p.side, PanelSide::Above);
        assert_eq!(p.rect, Rect::new(300.0, 236.0, 440.0, 400.0));
        // Exactly 400 above, and one less: as tall as the room.
        let p = panel(chip(300.0, 50.0 + 8.0 + 400.0 + 4.0), pane);
        assert_eq!((p.side, p.rect.height), (PanelSide::Above, 400.0));
        let p = panel(chip(300.0, 50.0 + 8.0 + 399.0 + 4.0), pane);
        assert_eq!((p.side, p.rect.height), (PanelSide::Above, 399.0));
    }

    #[test]
    fn the_larger_side_is_used_down_to_the_minimum() {
        let pane = Rect::new(0.0, 0.0, 1000.0, 500.0);
        // 325 px under the chip.
        let anchor = chip(300.0, 500.0 - 8.0 - 325.0 - 4.0 - 28.0);
        let p = panel(anchor, pane);
        assert_eq!((p.side, p.rect.height), (PanelSide::Below, 325.0));
        assert_fits(p, anchor, pane, 8.0);
        // One px less: beside it, at its full height.
        let anchor = chip(300.0, anchor.y + 1.0);
        let p = panel(anchor, pane);
        assert_eq!((p.side, p.rect.height), (PanelSide::Right, 400.0));
        assert_fits(p, anchor, pane, 8.0);
    }

    #[test]
    fn a_short_window_on_a_new_thread_opens_beside_the_chip() {
        // 930 x 440, the tab strip and the top bar above the pane, the chip as in the report.
        let pane = Rect::new(0.0, 87.0, 930.0, 353.0);
        let anchor = chip(269.0, 165.0);
        let p = panel(anchor, pane);
        assert_eq!(p.side, PanelSide::Right);
        assert_eq!(p.rect, Rect::new(333.0, 95.0, 440.0, 337.0));
        assert!(!p.tight, "every control, and four rows, fit in 325");
        assert_fits(p, anchor, pane, 8.0);
        // Without the tab strip there is more.
        let p = panel(anchor, Rect::new(0.0, 50.0, 930.0, 390.0));
        assert_eq!((p.side, p.rect.height), (PanelSide::Right, 374.0));
    }

    #[test]
    fn beside_needs_452_px_right_then_left_then_it_covers() {
        let pane = |width| Rect::new(0.0, 0.0, width, 420.0);
        // The chip ends at 660: 452 to the pane's edge.
        let anchor = chip(600.0, 200.0);
        let p = panel(anchor, pane(1112.0));
        assert_eq!((p.side, p.rect.x), (PanelSide::Right, 664.0));
        let p = panel(anchor, pane(1111.0));
        assert_eq!((p.side, p.rect.right()), (PanelSide::Left, 596.0));
        assert_fits(p, anchor, pane(1111.0), 8.0);
        let p = panel(chip(452.0, 200.0), pane(900.0));
        assert_eq!((p.side, p.rect.x), (PanelSide::Left, 8.0));
        let p = panel(chip(451.0, 200.0), pane(900.0));
        assert_eq!((p.side, p.rect.x), (PanelSide::Over, 451.0));
        assert_fits(p, chip(451.0, 200.0), pane(900.0), 8.0);
        let p = panel(chip(400.0, 200.0), pane(800.0));
        assert_eq!((p.side, p.rect.x), (PanelSide::Over, 352.0));
        assert_eq!((p.rect.y, p.rect.height), (12.0, 400.0));
    }

    #[test]
    fn under_325_px_the_layout_is_tight() {
        let anchor = chip(300.0, 150.0);
        // 8 px at each end are not the panel's.
        let p = panel(anchor, Rect::new(0.0, 50.0, 930.0, 341.0));
        assert_eq!((p.tight, p.rect.height), (false, 325.0));
        let p = panel(anchor, Rect::new(0.0, 50.0, 930.0, 340.0));
        assert_eq!((p.tight, p.rect.height), (true, 324.0));
        assert_eq!(p.side, PanelSide::Right);
        let pane = Rect::new(0.0, 50.0, 720.0, 150.0);
        let p = panel(anchor, pane);
        assert_eq!((p.side, p.tight), (PanelSide::Over, true));
        assert_eq!(p.rect, Rect::new(272.0, 58.0, 440.0, 134.0));
        assert_fits(p, anchor, pane, 8.0);
    }

    #[test]
    fn touch_has_taller_sizes() {
        let place = |anchor, pane| place_panel(anchor, pane, PanelSizes::TOUCH);
        let pane = Rect::new(0.0, 50.0, 768.0, 900.0);
        let p = place(chip(200.0, 850.0), pane);
        assert_eq!((p.side, p.rect.height), (PanelSide::Above, 460.0));
        // 365 above, then 364.
        let p = place(chip(200.0, 427.0), Rect::new(0.0, 50.0, 768.0, 420.0));
        assert_eq!((p.side, p.rect.height), (PanelSide::Above, 365.0));
        let p = place(chip(200.0, 426.0), Rect::new(0.0, 50.0, 768.0, 420.0));
        assert_eq!((p.side, p.rect.height), (PanelSide::Right, 404.0));
        assert!(place(chip(200.0, 200.0), Rect::new(0.0, 0.0, 768.0, 380.0)).tight);
    }

    #[test]
    fn every_size_follows_the_text_size() {
        let sizes = PanelSizes::POINTER.scaled(1.5);
        assert_eq!((sizes.width, sizes.height), (660.0, 600.0));
        assert_eq!(
            (sizes.min_height, sizes.edge, sizes.gap),
            (487.5, 12.0, 6.0)
        );
        let pane = Rect::new(0.0, 0.0, 1000.0, 500.0);
        assert!(place_panel(chip(100.0, 100.0), pane, sizes).tight);
        let anchor = chip(100.0, 800.0);
        let p = place_panel(anchor, Rect::new(0.0, 0.0, 1000.0, 1000.0), sizes);
        assert_eq!(p.rect, Rect::new(100.0, 194.0, 660.0, 600.0));
    }

    #[test]
    fn the_panel_stays_in_the_pane_wherever_its_button_is() {
        for height in [60.0, 150.0, 330.0, 344.0, 420.0, 700.0, 1200.0] {
            for width in [300.0, 480.0, 701.0, 930.0, 1500.0] {
                let pane = Rect::new(200.0, 50.0, width, height);
                for x in [0.0, 200.0, 450.0, 900.0, 1690.0] {
                    for y in [-100.0, 50.0, 200.0, 600.0, 1300.0] {
                        let p = panel(chip(x, y), pane);
                        assert!(
                            p.rect.x >= 208.0 && p.rect.right() <= 192.0 + width,
                            "{p:?}"
                        );
                        assert!(
                            p.rect.y >= 58.0 && p.rect.bottom() <= 42.0 + height,
                            "{p:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_sheet_takes_85_percent_or_sits_on_the_keyboard() {
        assert_eq!(sheet_max_height(800.0, false, 1.0), 680.0);
        assert_eq!(sheet_max_height(500.0, true, 1.0), 492.0);
        assert_eq!(sheet_max_height(500.0, true, 1.5), 488.0);
    }
}
