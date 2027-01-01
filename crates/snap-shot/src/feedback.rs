//! What shows that a capture happened, and where the picture flies.

use crate::Place;
use crate::window::Window;

/// The largest the picture still is as it reaches the composer, in points: about a chip.
const LANDED_WIDTH: f64 = 120.0;
const LANDED_HEIGHT: f64 = 72.0;
/// How far from the composer's left edge it lands, where the chips are.
const INSET: f64 = 12.0;

/// Shows a capture of a window. Every call returns at once and plays on its own; what cannot be
/// played is left out.
pub(crate) trait Feedback<I>: Send + 'static {
    fn sound(&self);
    /// Flash where `window` was as its frame was taken.
    fn flash(&self, window: &Window);
    /// Move `image` from `window` to the composer.
    fn fly(&self, window: &Window, image: I);
}

impl Place {
    #[cfg_attr(
        not(target_os = "macos"),
        expect(dead_code, reason = "only the macOS feedback asks for it")
    )]
    pub(crate) const fn of(window: &Window) -> Self {
        Self {
            x: window.x,
            y: window.y,
            width: window.width,
            height: window.height,
        }
    }

    fn contains_middle_of(&self, other: &Self) -> bool {
        let (x, y) = (other.x + other.width / 2.0, other.y + other.height / 2.0);
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    /// The same rectangle counted from the bottom left corner of a main display `height` tall, as
    /// `AppKit` does, and back.
    pub(crate) fn flipped(self, height: f64) -> Self {
        Self {
            y: height - self.y - self.height,
            ..self
        }
    }

    /// The smallest rectangle around both.
    pub(crate) fn around(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

/// Where a picture of `window` ends in `composer`, in its own proportions; `None` when the two are
/// not on the same one of `displays`.
pub(crate) fn landing(window: &Place, composer: &Place, displays: &[Place]) -> Option<Place> {
    let display = displays
        .iter()
        .find(|display| display.contains_middle_of(window))?;
    if !display.contains_middle_of(composer) {
        return None;
    }
    let fit = (LANDED_WIDTH / window.width)
        .min(LANDED_HEIGHT / window.height)
        .min(1.0);
    let (width, height) = (window.width * fit, window.height * fit);
    Some(Place {
        x: composer.x + INSET,
        y: composer.y + (composer.height - height) / 2.0,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn place(x: f64, y: f64, width: f64, height: f64) -> Place {
        Place {
            x,
            y,
            width,
            height,
        }
    }

    const MAIN: Place = place(0.0, 0.0, 1440.0, 900.0);
    /// Left of the main display and a little above it.
    const SIDE: Place = place(-1920.0, -100.0, 1920.0, 1080.0);

    #[test]
    fn the_picture_lands_in_the_composer_in_its_own_proportions() {
        let window = place(100.0, 50.0, 1200.0, 600.0);
        let composer = place(400.0, 700.0, 700.0, 100.0);
        assert_eq!(
            landing(&window, &composer, &[MAIN, SIDE]),
            Some(place(412.0, 720.0, 120.0, 60.0))
        );
    }

    #[test]
    fn a_picture_from_another_display_does_not_fly() {
        let window = place(-1500.0, 0.0, 800.0, 600.0);
        let composer = place(400.0, 700.0, 700.0, 100.0);
        assert_eq!(landing(&window, &composer, &[MAIN, SIDE]), None);
        let beside = place(-1000.0, 700.0, 700.0, 100.0);
        assert!(landing(&window, &beside, &[MAIN, SIDE]).is_some());
        assert_eq!(landing(&window, &beside, &[]), None);
    }

    #[test]
    fn places_flip_to_the_bottom_left_and_back() {
        let above = place(-1500.0, -100.0, 800.0, 600.0);
        let flipped = above.flipped(900.0);
        assert_eq!(flipped, place(-1500.0, 400.0, 800.0, 600.0));
        assert_eq!(flipped.flipped(900.0), above);
    }

    #[test]
    fn a_rectangle_around_two_holds_both() {
        let around = place(10.0, 20.0, 100.0, 50.0).around(&place(-5.0, 40.0, 20.0, 80.0));
        assert_eq!(around, place(-5.0, 20.0, 115.0, 100.0));
    }
}
