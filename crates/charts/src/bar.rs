//! A single stacked bar of proportions, such as cost by type.

use serde::{Deserialize, Serialize};

use crate::format::sane;

/// The narrowest a non-zero segment is drawn, as a fraction of the bar, so a tiny share stays
/// visible.
pub const MIN_SLIVER: f64 = 0.01;

/// One input segment.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    /// What it is, such as `cacheRead`; carried through for colour.
    pub key: String,
    pub label: String,
    pub value: f64,
}

/// One segment ready to draw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BarSegment {
    pub key: String,
    pub label: String,
    pub value: f64,
    /// Its true share of the total, `0..=1`.
    pub share: f64,
    /// Where it starts across the bar, `0..=1`.
    pub offset: f64,
    /// How wide it is drawn, `0..=1`. Non-zero segments are at least [`MIN_SLIVER`] wide, and the
    /// widths of a bar with any value sum to 1.
    pub width: f64,
}

/// Segments laid end to end across one bar, in input order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProportionBar {
    pub total: f64,
    pub segments: Vec<BarSegment>,
}

impl ProportionBar {
    /// Lay out `segments`. Non-finite and negative values count as zero; an all-zero bar has
    /// every width zero.
    #[must_use]
    pub fn build(segments: &[Segment]) -> Self {
        let values: Vec<f64> = segments.iter().map(|segment| sane(segment.value)).collect();
        let total: f64 = values.iter().sum();
        let shares: Vec<f64> = values
            .iter()
            .map(|value| if total > 0.0 { value / total } else { 0.0 })
            .collect();
        let widths = widths(&shares);
        let mut offset = 0.0;
        let segments = segments
            .iter()
            .zip(values)
            .zip(shares.iter().zip(widths))
            .map(|((segment, value), (share, width))| {
                let drawn = BarSegment {
                    key: segment.key.clone(),
                    label: segment.label.clone(),
                    value,
                    share: *share,
                    offset,
                    width,
                };
                offset += width;
                drawn
            })
            .collect();
        Self { total, segments }
    }
}

/// Shares widened to at least [`MIN_SLIVER`] where non-zero, taking the room from the wider ones
/// in proportion, so the widths still sum to 1.
fn widths(shares: &[f64]) -> Vec<f64> {
    let slivers: f64 = shares
        .iter()
        .filter(|share| **share > 0.0 && **share < MIN_SLIVER)
        .map(|_| MIN_SLIVER)
        .sum();
    let wide: f64 = shares.iter().filter(|share| **share >= MIN_SLIVER).sum();
    if wide <= 0.0 {
        // Only slivers (or nothing): share the bar evenly between them.
        #[allow(clippy::cast_precision_loss)] // A handful of segments.
        let nonzero = shares.iter().filter(|share| **share > 0.0).count() as f64;
        return shares
            .iter()
            .map(|share| if *share > 0.0 { 1.0 / nonzero } else { 0.0 })
            .collect();
    }
    let scale = (1.0 - slivers).max(0.0) / wide;
    shares
        .iter()
        .map(|share| {
            if *share <= 0.0 {
                0.0
            } else if *share < MIN_SLIVER {
                MIN_SLIVER
            } else {
                share * scale
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(values: &[f64]) -> ProportionBar {
        let segments: Vec<Segment> = values
            .iter()
            .enumerate()
            .map(|(index, value)| Segment {
                key: format!("k{index}"),
                label: format!("l{index}"),
                value: *value,
            })
            .collect();
        ProportionBar::build(&segments)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn widths_are_shares_laid_end_to_end() {
        let bar = bar(&[1.0, 3.0]);
        assert_eq!(bar.total, 4.0);
        assert!(close(bar.segments[0].width, 0.25));
        assert!(close(bar.segments[1].offset, 0.25));
        assert!(close(bar.segments[1].width, 0.75));
    }

    #[test]
    fn a_tiny_share_stays_visible_and_the_bar_stays_full() {
        let bar = bar(&[0.0001, 0.0, 999.0, 1.0]);
        assert!(close(bar.segments[0].width, MIN_SLIVER));
        assert!(bar.segments[0].share < MIN_SLIVER);
        assert_eq!(bar.segments[1].width, 0.0);
        let sum: f64 = bar.segments.iter().map(|segment| segment.width).sum();
        assert!(close(sum, 1.0));
    }

    #[test]
    fn an_empty_bar_draws_nothing() {
        let bar = bar(&[0.0, f64::NAN, -1.0]);
        assert_eq!(bar.total, 0.0);
        assert!(bar.segments.iter().all(|segment| segment.width == 0.0));
        assert!(ProportionBar::build(&[]).segments.is_empty());
    }
}
