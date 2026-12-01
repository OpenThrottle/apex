//! The text size the user picked with Cmd+ / Cmd− / Cmd 0 (Ctrl on Linux and Windows).
//!
//! Both view layers (SwiftUI and Dioxus) step through the same ladder from here, so they agree on
//! the sizes, the limits and what a stored value means. Font sizes, spacing, line heights and the
//! widths that hold text all scale; radii, hairlines and shadows stay put (ADR-26). The value is a
//! per-device display preference: each app stores [`TextScale::percent`] locally and never sends it
//! to the daemon.

/// The steps, in percent of the design tokens' font sizes. 100 is the default.
pub const TEXT_SCALE_STEPS: [u16; 7] = [85, 100, 115, 130, 150, 175, 200];

const DEFAULT_PERCENT: u16 = 100;

/// One step on [`TEXT_SCALE_STEPS`]. Always holds a value from the ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TextScale {
    /// The size in percent of the design tokens' font sizes: one of [`TEXT_SCALE_STEPS`].
    pub percent: u16,
}

impl Default for TextScale {
    fn default() -> Self {
        Self {
            percent: DEFAULT_PERCENT,
        }
    }
}

impl TextScale {
    /// The scale for a stored percentage. Anything off the ladder (a value an older or newer
    /// version wrote, or a hand-edited file) becomes the nearest step, ties going to the smaller.
    #[must_use]
    pub fn from_percent(percent: i64) -> Self {
        let nearest = TEXT_SCALE_STEPS
            .iter()
            .copied()
            .min_by_key(|step| (i64::from(*step) - percent).unsigned_abs())
            .unwrap_or(DEFAULT_PERCENT);
        Self { percent: nearest }
    }

    /// The scale for a stored string, as [`TextScale::to_stored`] writes it. Unparseable text is
    /// the default.
    #[must_use]
    pub fn from_stored(stored: &str) -> Self {
        stored
            .trim()
            .parse::<i64>()
            .map_or_else(|_| Self::default(), Self::from_percent)
    }

    /// The stored form: the percentage as decimal text.
    #[must_use]
    pub fn to_stored(self) -> String {
        self.percent.to_string()
    }

    /// The multiplier for a font size: 1.0 at the default.
    #[must_use]
    pub fn factor(self) -> f32 {
        f32::from(self.percent) / 100.0
    }

    fn index(self) -> usize {
        TEXT_SCALE_STEPS
            .iter()
            .position(|step| *step == self.percent)
            .unwrap_or(1)
    }

    /// One step bigger, or the same at the largest step.
    #[must_use]
    pub fn increased(self) -> Self {
        let next = (self.index() + 1).min(TEXT_SCALE_STEPS.len() - 1);
        Self {
            percent: TEXT_SCALE_STEPS[next],
        }
    }

    /// One step smaller, or the same at the smallest step.
    #[must_use]
    pub fn decreased(self) -> Self {
        let previous = self.index().saturating_sub(1);
        Self {
            percent: TEXT_SCALE_STEPS[previous],
        }
    }

    /// Back to the default size (Cmd 0, "Actual Size").
    #[must_use]
    pub fn reset(self) -> Self {
        Self::default()
    }

    /// Whether [`TextScale::increased`] would change anything: disables "Increase Text Size".
    #[must_use]
    pub fn can_increase(self) -> bool {
        self.index() + 1 < TEXT_SCALE_STEPS.len()
    }

    /// Whether [`TextScale::decreased`] would change anything: disables "Decrease Text Size".
    #[must_use]
    pub fn can_decrease(self) -> bool {
        self.index() > 0
    }

    /// Whether this is already the default: disables "Actual Size".
    #[must_use]
    pub fn is_default(self) -> bool {
        self.percent == DEFAULT_PERCENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_one_hundred_percent() {
        let scale = TextScale::default();
        assert_eq!(scale.percent, 100);
        assert!((scale.factor() - 1.0).abs() < f32::EPSILON);
        assert!(scale.is_default());
    }

    #[test]
    fn steps_up_and_stops_at_the_largest() {
        let mut scale = TextScale::default();
        let mut seen = vec![scale.percent];
        while scale.can_increase() {
            scale = scale.increased();
            seen.push(scale.percent);
        }
        assert_eq!(seen, [100, 115, 130, 150, 175, 200]);
        assert_eq!(scale.increased(), scale);
    }

    #[test]
    fn steps_down_and_stops_at_the_smallest() {
        let scale = TextScale::default().decreased();
        assert_eq!(scale.percent, 85);
        assert!(!scale.can_decrease());
        assert_eq!(scale.decreased(), scale);
        assert!(scale.can_increase());
    }

    #[test]
    fn reset_returns_to_the_default() {
        let scale = TextScale::default().increased().increased();
        assert!(!scale.is_default());
        assert_eq!(scale.reset(), TextScale::default());
    }

    #[test]
    fn stored_values_round_trip() {
        for step in TEXT_SCALE_STEPS {
            let scale = TextScale { percent: step };
            assert_eq!(TextScale::from_stored(&scale.to_stored()), scale);
        }
    }

    #[test]
    fn off_ladder_values_snap_to_the_nearest_step() {
        assert_eq!(TextScale::from_percent(120).percent, 115);
        assert_eq!(TextScale::from_percent(140).percent, 130);
        assert_eq!(TextScale::from_percent(10).percent, 85);
        assert_eq!(TextScale::from_percent(-5).percent, 85);
        assert_eq!(TextScale::from_percent(1_000).percent, 200);
        assert_eq!(TextScale::from_percent(i64::MAX).percent, 200);
    }

    #[test]
    fn unreadable_stored_text_is_the_default() {
        assert_eq!(TextScale::from_stored(""), TextScale::default());
        assert_eq!(TextScale::from_stored("big"), TextScale::default());
        assert_eq!(TextScale::from_stored(" 150 \n").percent, 150);
    }
}
