//! How much of a side's background colour lies over a theme's background image, so that text on it
//! still reads.

use crate::derive::TEXT_CONTRAST;
use crate::{Color, Side};

/// The least the default covers of an image: with less, a busy one draws the eye from the text.
const LEAST_DEFAULT: u8 = 85;
/// The most: an image under a side whose text hardly reads anyway is still seen.
const MOST_DEFAULT: u8 = 96;
/// The least contrast of secondary text at the default (WCAG's for large text).
const MUTED_CONTRAST: f64 = 3.0;

impl Side {
    /// The least contrast `token`'s colour has on an image of any colours that `percent` of the
    /// surface colour covers; none when there is no such token.
    #[must_use]
    pub fn contrast_over_image(&self, token: &str, percent: u8) -> Option<f64> {
        let color = self.color(token)?;
        let surface = self.color("surface")?;
        // Every pixel ends up between what a black one and a white one do.
        let darkest = Color::BLACK.mix(surface, percent);
        let lightest = Color::WHITE.mix(surface, percent);
        let own = color.luminance();
        if (darkest.luminance()..=lightest.luminance()).contains(&own) {
            return Some(1.0);
        }
        Some(color.contrast(darkest).min(color.contrast(lightest)))
    }

    /// Whether text reads at 4.5:1 on any image that `percent` of the surface colour covers.
    #[must_use]
    pub fn reads_over_image(&self, percent: u8) -> bool {
        self.contrast_over_image("text", percent)
            .is_some_and(|contrast| contrast >= TEXT_CONTRAST)
    }

    /// The percentage used when a theme names none: the least from 85 at which text reads on any
    /// image, and secondary text at 3:1 when it does on the surface itself.
    #[must_use]
    pub fn default_image_overlay(&self) -> u8 {
        let muted = |percent| {
            self.contrast_over_image("text-muted", percent)
                .is_some_and(|contrast| contrast >= MUTED_CONTRAST)
        };
        let muted_reads = muted(100);
        (LEAST_DEFAULT..MOST_DEFAULT)
            .find(|percent| self.reads_over_image(*percent) && (!muted_reads || muted(*percent)))
            .unwrap_or(MOST_DEFAULT)
    }
}
