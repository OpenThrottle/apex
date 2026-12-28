//! Which way up a simulator's picture is. The framebuffer always stands as the device does upright; an
//! app that turns draws itself sideways in it. Frames are turned so that the app is upright, and input,
//! which comes in fractions of the frame, is turned back.

#![allow(unsafe_code)] // A call to a class with no headers.

use objc2::runtime::AnyObject;
use objc2::sel;

use super::objc::{get, needs, send};

/// How the device is held for what it shows to be upright.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Turn {
    #[default]
    Upright,
    /// A quarter turn to the left (counterclockwise).
    Left,
    UpsideDown,
    Right,
}

impl Turn {
    /// By quarter turns to the left.
    const ALL: [Self; 4] = [Self::Upright, Self::Left, Self::UpsideDown, Self::Right];

    /// What the screen with this descriptor shows. An older Xcode that does not say is upright.
    pub(super) fn of(descriptor: &AnyObject) -> Self {
        let Ok(Some(properties)) = get(descriptor, sel!(screenProperties)) else {
            return Self::Upright;
        };
        if needs(&properties, sel!(uiOrientation)).is_err() {
            return Self::Upright;
        }
        // `UIInterfaceOrientation`, whose left is the device's right.
        match send!(&*properties, sel!(uiOrientation); u32) {
            2 => Self::UpsideDown,
            3 => Self::Right,
            4 => Self::Left,
            _ => Self::Upright,
        }
    }

    /// One quarter turn further.
    pub(super) fn then(self, left: bool) -> Self {
        let by = if left { 1 } else { 3 };
        Self::ALL[(self as usize + by) % 4]
    }

    /// As `UIDeviceOrientation`.
    pub(super) fn device_orientation(self) -> u32 {
        match self {
            Self::Upright => 1,
            Self::UpsideDown => 2,
            Self::Left => 3,
            Self::Right => 4,
        }
    }

    /// The EXIF orientation that turns the framebuffer the way the device is.
    pub(super) fn exif(self) -> i32 {
        match self {
            Self::Upright => 1,
            Self::UpsideDown => 3,
            Self::Right => 6,
            Self::Left => 8,
        }
    }

    pub(super) fn is_sideways(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    /// SimulatorKit's number of the device's edge that is at the bottom of the frame.
    pub(super) fn bottom_edge(self) -> u32 {
        match self {
            Self::UpsideDown => 1,
            Self::Left => 2,
            Self::Upright => 3,
            Self::Right => 4,
        }
    }

    /// Where in the framebuffer a point of the frame is, both as fractions.
    pub(super) fn point(self, x: f64, y: f64) -> (f64, f64) {
        match self {
            Self::Upright => (x, y),
            Self::Left => (1.0 - y, x),
            Self::UpsideDown => (1.0 - x, 1.0 - y),
            Self::Right => (y, 1.0 - x),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_of_a_turned_frame_is_found_in_the_framebuffer() {
        // The frame's top-left corner is where the device's own corner went.
        for (turn, corner) in [
            (Turn::Upright, (0.0, 0.0)),
            (Turn::Left, (1.0, 0.0)),
            (Turn::UpsideDown, (1.0, 1.0)),
            (Turn::Right, (0.0, 1.0)),
        ] {
            assert_eq!(turn.point(0.0, 0.0), corner, "{turn:?}");
            assert_eq!(turn.point(0.5, 0.5), (0.5, 0.5));
        }
        // Turned left, the device's top is on the left: near it, halfway down.
        assert_eq!(Turn::Left.point(0.125, 0.5), (0.5, 0.125));
        assert_eq!(Turn::Right.point(0.125, 0.5), (0.5, 0.875));
    }

    #[test]
    fn four_quarter_turns_come_back() {
        for left in [true, false] {
            let mut turn = Turn::Upright;
            let mut seen = Vec::new();
            for _ in 0..4 {
                turn = turn.then(left);
                seen.push(turn);
            }
            let first = if left { Turn::Left } else { Turn::Right };
            let last = if left { Turn::Right } else { Turn::Left };
            assert_eq!(seen, [first, Turn::UpsideDown, last, Turn::Upright]);
        }
    }
}
