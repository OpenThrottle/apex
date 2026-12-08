//! Time series laid out in a unit viewport with monotone-smoothed paths.

use serde::{Deserialize, Serialize};

use crate::format::sane;
use crate::ticks::{Tick, ValueFormat, ticks};

/// About how many intervals the y axis is cut into.
const TARGET_TICKS: usize = 4;

/// One input series: a value per x position, all series the same length as the x labels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Series {
    /// What the series is, such as a provider id; carried through to [`SeriesPath::key`].
    pub key: String,
    pub values: Vec<f64>,
}

/// One drawing command in the unit viewport (`x` right, `y` down, both `0..=1`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PathCommand {
    MoveTo {
        x: f64,
        y: f64,
    },
    LineTo {
        x: f64,
        y: f64,
    },
    /// A cubic Bézier from the current point through two control points to `(x, y)`.
    CubicTo {
        c1x: f64,
        c1y: f64,
        c2x: f64,
        c2y: f64,
        x: f64,
        y: f64,
    },
    Close,
}

/// One data point, where it is drawn and its raw value (for hover).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartPoint {
    pub x: f64,
    pub y: f64,
    pub value: f64,
}

/// One series ready to draw.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeriesPath {
    pub key: String,
    /// The smoothed line, to stroke.
    pub line: Vec<PathCommand>,
    /// The line closed down to the baseline, to fill. Empty with fewer than two points.
    pub area: Vec<PathCommand>,
    pub points: Vec<ChartPoint>,
}

/// An x-axis label at an x position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XLabel {
    /// The index of the point it labels.
    pub index: u32,
    pub x: f64,
    pub label: String,
}

/// Series over shared x positions, overlaid (not stacked) on one zero-based y axis.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeSeriesChart {
    /// The value at the top of the viewport (the last tick).
    pub y_max: f64,
    /// Grid lines, from the baseline up.
    pub y_ticks: Vec<Tick>,
    /// First, middle and last, without repeats.
    pub x_labels: Vec<XLabel>,
    pub series: Vec<SeriesPath>,
}

impl TimeSeriesChart {
    /// Lay out `series` against `x_labels` (one per point). A series shorter than the labels is
    /// padded with zeros, and a longer one is cut, so every series spans the same x positions.
    #[must_use]
    pub fn build(series: &[Series], x_labels: &[String], format: ValueFormat) -> Self {
        let count = x_labels.len();
        let max = series
            .iter()
            .flat_map(|series| series.values.iter().take(count))
            .map(|value| sane(*value))
            .fold(0.0, f64::max);
        let y_ticks = ticks(max, TARGET_TICKS, format);
        let y_max = y_ticks.last().map_or(1.0, |tick| tick.value);
        let series = series
            .iter()
            .map(|series| {
                let values: Vec<f64> = (0..count)
                    .map(|index| sane(series.values.get(index).copied().unwrap_or(0.0)))
                    .collect();
                path(&series.key, &values, y_max)
            })
            .collect();
        Self {
            y_max,
            y_ticks,
            x_labels: sparse_labels(x_labels),
            series,
        }
    }
}

/// Where point `index` of `count` sits across: spread edge to edge, a lone point in the middle.
pub(crate) fn x_at(index: usize, count: usize) -> f64 {
    if count < 2 {
        return 0.5;
    }
    #[allow(clippy::cast_precision_loss)] // Chart point counts are small.
    let x = index as f64 / (count - 1) as f64;
    x
}

fn sparse_labels(labels: &[String]) -> Vec<XLabel> {
    let count = labels.len();
    if count == 0 {
        return Vec::new();
    }
    let mut indices = vec![0, count / 2, count - 1];
    indices.dedup();
    if count == 2 {
        indices = vec![0, 1];
    }
    indices
        .into_iter()
        .filter_map(|index| {
            Some(XLabel {
                index: u32::try_from(index).ok()?,
                x: x_at(index, count),
                label: labels.get(index)?.clone(),
            })
        })
        .collect()
}

/// A series' points, its monotone line and its area, scaled so `y_max` is the top.
fn path(key: &str, values: &[f64], y_max: f64) -> SeriesPath {
    let count = values.len();
    let y_of = |value: f64| (1.0 - value / y_max).clamp(0.0, 1.0);
    let points: Vec<ChartPoint> = values
        .iter()
        .enumerate()
        .map(|(index, value)| ChartPoint {
            x: x_at(index, count),
            y: y_of(*value),
            value: *value,
        })
        .collect();
    let Some(first) = points.first() else {
        return SeriesPath {
            key: key.to_owned(),
            line: Vec::new(),
            area: Vec::new(),
            points,
        };
    };
    let mut line = vec![PathCommand::MoveTo {
        x: first.x,
        y: first.y,
    }];
    let tangents = monotone_tangents(&points);
    for (index, pair) in points.windows(2).enumerate() {
        let (p0, p1) = (pair[0], pair[1]);
        let third = (p1.x - p0.x) / 3.0;
        let (t0, t1) = (tangents[index], tangents[index + 1]);
        // Control points stay inside the viewport, so a curve can never dip below the baseline.
        line.push(PathCommand::CubicTo {
            c1x: p0.x + third,
            c1y: (p0.y + third * t0).clamp(0.0, 1.0),
            c2x: p1.x - third,
            c2y: (p1.y - third * t1).clamp(0.0, 1.0),
            x: p1.x,
            y: p1.y,
        });
    }
    let area = match points.last() {
        Some(last) if count >= 2 => {
            let mut area = line.clone();
            area.push(PathCommand::LineTo { x: last.x, y: 1.0 });
            area.push(PathCommand::LineTo { x: first.x, y: 1.0 });
            area.push(PathCommand::Close);
            area
        }
        _ => Vec::new(),
    };
    SeriesPath {
        key: key.to_owned(),
        line,
        area,
        points,
    }
}

/// Tangents (dy/dx) for a monotone cubic through `points` (Steffen's method, as d3's
/// `curveMonotoneX`): between two points the curve never overshoots either one.
fn monotone_tangents(points: &[ChartPoint]) -> Vec<f64> {
    let count = points.len();
    if count < 2 {
        return vec![0.0; count];
    }
    let secants: Vec<f64> = points
        .windows(2)
        .map(|pair| {
            let dx = pair[1].x - pair[0].x;
            if dx == 0.0 {
                0.0
            } else {
                (pair[1].y - pair[0].y) / dx
            }
        })
        .collect();
    let mut tangents = vec![0.0; count];
    for index in 1..count - 1 {
        let (s0, s1) = (secants[index - 1], secants[index]);
        let h0 = points[index].x - points[index - 1].x;
        let h1 = points[index + 1].x - points[index].x;
        let p = (s0 * h1 + s1 * h0) / (h0 + h1);
        tangents[index] = if s0 * s1 <= 0.0 {
            0.0
        } else {
            s0.signum() * s0.abs().min(s1.abs()).min(0.5 * p.abs()) * 2.0
        };
    }
    // The ends: the one-sided three-point estimate, which keeps the end segments monotone.
    let end = |secant: f64, inner: f64| {
        let tangent = (3.0 * secant - inner) / 2.0;
        if tangent * secant <= 0.0 {
            0.0
        } else {
            tangent
        }
    };
    tangents[0] = end(secants[0], tangents[1]);
    tangents[count - 1] = end(secants[count - 2], tangents[count - 2]);
    tangents
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(count: usize) -> Vec<String> {
        (0..count).map(|index| format!("d{index}")).collect()
    }

    fn series(values: &[f64]) -> Series {
        Series {
            key: "claude".to_owned(),
            values: values.to_vec(),
        }
    }

    /// Every y the path visits, control points included.
    fn ys(commands: &[PathCommand]) -> Vec<f64> {
        commands
            .iter()
            .flat_map(|command| match *command {
                PathCommand::MoveTo { y, .. } | PathCommand::LineTo { y, .. } => vec![y],
                PathCommand::CubicTo { c1y, c2y, y, .. } => vec![c1y, c2y, y],
                PathCommand::Close => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn smoothing_never_dips_below_the_baseline() {
        let spiky = [0.0, 0.0, 120.0, 0.0, 3.0, 0.0, 0.0, 80.0, 79.0, 0.0];
        let chart = TimeSeriesChart::build(&[series(&spiky)], &labels(10), ValueFormat::Usd);
        let path = &chart.series[0];
        assert!(ys(&path.line).iter().all(|y| (0.0..=1.0).contains(y)));
        // A flat run at zero stays exactly on the baseline.
        let PathCommand::CubicTo { c1y, c2y, y, .. } = path.line[1] else {
            panic!("expected a curve");
        };
        assert_eq!((c1y, c2y, y), (1.0, 1.0, 1.0));
    }

    #[test]
    fn the_curve_passes_through_every_point() {
        let values = [1.0, 4.0, 2.0, 8.0];
        let chart = TimeSeriesChart::build(&[series(&values)], &labels(4), ValueFormat::Tokens);
        let path = &chart.series[0];
        let ends: Vec<(f64, f64)> = path
            .line
            .iter()
            .filter_map(|command| match *command {
                PathCommand::MoveTo { x, y } | PathCommand::CubicTo { x, y, .. } => Some((x, y)),
                _ => None,
            })
            .collect();
        let points: Vec<(f64, f64)> = path.points.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(ends, points);
        assert_eq!(chart.y_max, 8.0);
        assert_eq!(path.points[3].y, 0.0);
        assert_eq!(path.area.last(), Some(&PathCommand::Close));
    }

    #[test]
    fn empty_and_single_point_series_draw_safely() {
        let empty = TimeSeriesChart::build(&[series(&[])], &[], ValueFormat::Usd);
        assert!(empty.series[0].line.is_empty());
        assert!(empty.x_labels.is_empty());
        assert_eq!(empty.y_max, 1.0);

        let none = TimeSeriesChart::build(&[], &labels(3), ValueFormat::Usd);
        assert!(none.series.is_empty());
        assert_eq!(none.x_labels.len(), 3);

        let single = TimeSeriesChart::build(&[series(&[5.0])], &labels(1), ValueFormat::Usd);
        let path = &single.series[0];
        assert_eq!(path.line.len(), 1);
        assert!(matches!(path.line[0], PathCommand::MoveTo { x, .. } if x == 0.5));
        assert!(path.area.is_empty());
        assert_eq!(single.x_labels.len(), 1);
    }

    #[test]
    fn short_and_bad_values_become_zeros() {
        let chart =
            TimeSeriesChart::build(&[series(&[f64::NAN, -2.0])], &labels(3), ValueFormat::Usd);
        let values: Vec<f64> = chart.series[0].points.iter().map(|p| p.value).collect();
        assert_eq!(values, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn x_labels_are_first_middle_and_last() {
        let chart = TimeSeriesChart::build(&[], &labels(30), ValueFormat::Usd);
        let shown: Vec<_> = chart.x_labels.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(shown, ["d0", "d15", "d29"]);
        assert_eq!(chart.x_labels[2].x, 1.0);
        let two = TimeSeriesChart::build(&[], &labels(2), ValueFormat::Usd);
        assert_eq!(two.x_labels.len(), 2);
    }
}
