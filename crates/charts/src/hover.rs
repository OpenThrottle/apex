//! Hover lookups: which point or segment sits under the pointer, and where its tooltip opens.
//!
//! The pointer arrives as an x fraction of the plot or bar width. Out-of-range fractions clamp to
//! `0..=1`, and a non-finite one clamps as well (`NaN` and `-inf` to 0, `+inf` to 1), so no input
//! panics. Both UIs call these, so they snap and flip at the same place.

use serde::{Deserialize, Serialize};

use crate::bar::ProportionBar;
use crate::series::{ChartPoint, TimeSeriesChart, x_at};

/// Past this x (a fraction of the plot) a tooltip opens to the left of the hovered point, so it
/// stays inside the chart.
pub const TOOLTIP_FLIP_AT: f64 = 0.6;

/// Which side of the hovered point a tooltip opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TooltipSide {
    Right,
    Left,
}

/// One series' point at the hovered index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoverPoint {
    /// The series' key, as [`crate::SeriesPath::key`].
    pub key: String,
    pub point: ChartPoint,
}

/// Everything a time-series hover draws: the hairline at `x`, a dot per series and the side the
/// tooltip opens on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartHover {
    pub index: u32,
    /// Where the hairline goes, `0..=1`.
    pub x: f64,
    pub side: TooltipSide,
    /// One per series, in series order.
    pub points: Vec<HoverPoint>,
}

/// `fraction` clamped into `0..=1`; `NaN` becomes 0.
fn clamp_fraction(fraction: f64) -> f64 {
    if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.0, 1.0)
    }
}

impl TimeSeriesChart {
    /// How many x positions the series span (every series spans the same ones). Zero with no
    /// series, since there is nothing to hover.
    #[must_use]
    pub fn point_count(&self) -> usize {
        self.series.first().map_or(0, |series| series.points.len())
    }

    /// The point index nearest `fraction` across the plot, or `None` for an empty chart. A lone
    /// point is hit anywhere. A fraction exactly halfway between two points picks the later one.
    #[must_use]
    pub fn nearest_index(&self, fraction: f64) -> Option<usize> {
        let count = self.point_count();
        if count == 0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)] // Chart point counts are small.
        let last = (count - 1) as f64;
        let scaled = (clamp_fraction(fraction) * last).round();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // In 0..=last.
        let index = scaled as usize;
        Some(index.min(count - 1))
    }

    /// The side a tooltip for point `index` opens on: right, or left past [`TOOLTIP_FLIP_AT`].
    /// An index past the end is treated as the last point.
    #[must_use]
    pub fn tooltip_side(&self, index: usize) -> TooltipSide {
        let count = self.point_count();
        if x_at(index.min(count.saturating_sub(1)), count) > TOOLTIP_FLIP_AT {
            TooltipSide::Left
        } else {
            TooltipSide::Right
        }
    }

    /// The hover for point `index`, or `None` if the chart has no such point.
    #[must_use]
    pub fn hover(&self, index: usize) -> Option<ChartHover> {
        let count = self.point_count();
        if index >= count {
            return None;
        }
        let points = self
            .series
            .iter()
            .filter_map(|series| {
                Some(HoverPoint {
                    key: series.key.clone(),
                    point: *series.points.get(index)?,
                })
            })
            .collect();
        Some(ChartHover {
            index: u32::try_from(index).ok()?,
            x: x_at(index, count),
            side: self.tooltip_side(index),
            points,
        })
    }

    /// The hover for the point nearest `fraction`: [`Self::nearest_index`] then [`Self::hover`].
    #[must_use]
    pub fn hover_at(&self, fraction: f64) -> Option<ChartHover> {
        self.hover(self.nearest_index(fraction)?)
    }
}

impl ProportionBar {
    /// The index of the segment drawn under `fraction` across the bar, by drawn width (so a
    /// [`crate::MIN_SLIVER`] segment is hit across its widened width), or `None` for a bar with
    /// nothing drawn. Zero-width segments are never hit; a boundary belongs to the segment that
    /// starts there, and the right edge to the last drawn segment.
    #[must_use]
    pub fn segment_at(&self, fraction: f64) -> Option<usize> {
        let fraction = clamp_fraction(fraction);
        let mut last_drawn = None;
        for (index, segment) in self.segments.iter().enumerate() {
            if segment.width <= 0.0 {
                continue;
            }
            if fraction < segment.offset + segment.width {
                return Some(index);
            }
            last_drawn = Some(index);
        }
        last_drawn
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MIN_SLIVER, Segment, Series, ValueFormat};

    fn chart(count: usize) -> TimeSeriesChart {
        let labels: Vec<String> = (0..count).map(|index| format!("d{index}")).collect();
        #[allow(clippy::cast_precision_loss)]
        let values: Vec<f64> = (0..count).map(|index| index as f64 + 1.0).collect();
        let series = [
            Series {
                key: "claude".to_owned(),
                values: values.clone(),
            },
            Series {
                key: "codex".to_owned(),
                values: values.iter().map(|value| value * 2.0).collect(),
            },
        ];
        TimeSeriesChart::build(&series, &labels, ValueFormat::Usd)
    }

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

    #[test]
    fn an_empty_chart_has_nothing_to_hover() {
        let empty = chart(0);
        assert_eq!(empty.nearest_index(0.5), None);
        assert_eq!(empty.hover(0), None);
        assert_eq!(empty.hover_at(0.5), None);
        assert_eq!(empty.tooltip_side(3), TooltipSide::Right);
        let no_series = TimeSeriesChart::build(&[], &["d0".to_owned()], ValueFormat::Usd);
        assert_eq!(no_series.hover_at(0.5), None);
    }

    #[test]
    fn a_lone_point_is_hit_anywhere_and_sits_in_the_middle() {
        let single = chart(1);
        for fraction in [0.0, 0.3, 1.0, f64::NAN, -4.0] {
            assert_eq!(single.nearest_index(fraction), Some(0));
        }
        let hover = single.hover_at(0.9).expect("a hover");
        assert_eq!(hover.x, 0.5);
        assert_eq!(hover.side, TooltipSide::Right);
        assert_eq!(hover.points.len(), 2);
    }

    #[test]
    fn the_ends_snap_to_the_first_and_last_index() {
        let chart = chart(5);
        assert_eq!(chart.nearest_index(0.0), Some(0));
        assert_eq!(chart.nearest_index(0.1), Some(0));
        assert_eq!(chart.nearest_index(1.0), Some(4));
        assert_eq!(chart.nearest_index(0.95), Some(4));

        let first = chart.hover(0).expect("first");
        assert_eq!(
            (first.index, first.x, first.side),
            (0, 0.0, TooltipSide::Right)
        );
        let last = chart.hover(4).expect("last");
        assert_eq!((last.index, last.x, last.side), (4, 1.0, TooltipSide::Left));
        assert_eq!(last.points[0].key, "claude");
        assert_eq!(last.points[0].point.value, 5.0);
        assert_eq!(last.points[1].key, "codex");
        assert_eq!(last.points[1].point.value, 10.0);
        assert_eq!(chart.hover(5), None);
    }

    #[test]
    fn halfway_between_two_points_picks_the_later_one() {
        let chart = chart(5); // Points at 0, 0.25, 0.5, 0.75, 1.
        assert_eq!(chart.nearest_index(0.125), Some(1));
        assert_eq!(chart.nearest_index(0.124), Some(0));
        assert_eq!(chart.nearest_index(0.625), Some(3));
    }

    #[test]
    fn bad_fractions_clamp() {
        let chart = chart(5);
        assert_eq!(chart.nearest_index(f64::NAN), Some(0));
        assert_eq!(chart.nearest_index(f64::NEG_INFINITY), Some(0));
        assert_eq!(chart.nearest_index(f64::INFINITY), Some(4));
        assert_eq!(chart.nearest_index(-0.5), Some(0));
        assert_eq!(chart.nearest_index(7.0), Some(4));
        assert_eq!(chart.tooltip_side(usize::MAX), TooltipSide::Left);
    }

    #[test]
    fn the_tooltip_flips_left_past_the_threshold() {
        let chart = chart(11); // Points every 0.1.
        let sides: Vec<TooltipSide> = (0..11).map(|index| chart.tooltip_side(index)).collect();
        assert!(sides[..=6].iter().all(|side| *side == TooltipSide::Right));
        assert!(sides[7..].iter().all(|side| *side == TooltipSide::Left));
    }

    #[test]
    fn a_boundary_belongs_to_the_segment_that_starts_there() {
        let bar = bar(&[1.0, 3.0]); // 0..0.25, 0.25..1.
        assert_eq!(bar.segment_at(0.0), Some(0));
        assert_eq!(bar.segment_at(0.2499), Some(0));
        assert_eq!(bar.segment_at(0.25), Some(1));
        assert_eq!(bar.segment_at(1.0), Some(1));
        assert_eq!(bar.segment_at(f64::NAN), Some(0));
        assert_eq!(bar.segment_at(-1.0), Some(0));
        assert_eq!(bar.segment_at(f64::INFINITY), Some(1));
    }

    #[test]
    fn a_sliver_is_hit_across_its_widened_width_and_zeros_never_are() {
        let bar = bar(&[999.0, 0.0, 0.0001, 0.0]);
        let sliver = &bar.segments[2];
        assert!((sliver.width - MIN_SLIVER).abs() < 1e-9);
        assert_eq!(bar.segment_at(sliver.offset - 1e-6), Some(0));
        assert_eq!(bar.segment_at(sliver.offset), Some(2));
        assert_eq!(bar.segment_at(sliver.offset + MIN_SLIVER / 2.0), Some(2));
        // The right edge goes to the last drawn segment, not the trailing zero.
        assert_eq!(bar.segment_at(1.0), Some(2));
        assert!((0..=100).all(|step| bar.segment_at(f64::from(step) / 100.0) != Some(1)));
    }

    #[test]
    fn an_empty_bar_has_nothing_to_hover() {
        assert_eq!(bar(&[]).segment_at(0.5), None);
        assert_eq!(bar(&[0.0, f64::NAN]).segment_at(0.5), None);
    }
}
