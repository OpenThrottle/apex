//! Nice-number y ticks on a zero baseline.

use serde::{Deserialize, Serialize};

use crate::format::{compact, compact_usd, sane};

/// How a chart's values read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ValueFormat {
    /// Dollars: `$0`, `$2.5`, `$1.5K`.
    Usd,
    /// Token counts: `0`, `623K`, `14.4M`.
    Tokens,
    /// A share of a whole in percent: `0%`, `25%`.
    Percent,
    /// Gibibytes: `0 GB`, `2.5 GB`.
    Gigabytes,
}

impl ValueFormat {
    /// A value as a tick label.
    #[must_use]
    pub fn tick_label(self, value: f64) -> String {
        match self {
            Self::Usd => compact_usd(value),
            Self::Tokens => compact(value),
            Self::Percent => format!("{value}%"),
            Self::Gigabytes => format!("{value} GB"),
        }
    }
}

/// One horizontal grid line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tick {
    pub value: f64,
    /// Where it sits in the unit viewport: `1` is the baseline, `0` the top.
    pub y: f64,
    pub label: String,
}

/// Steps between ticks that read well, as a multiple of a power of ten.
const NICE_STEPS: [f64; 5] = [1.0, 2.0, 2.5, 5.0, 10.0];

/// The tick values for data up to `max`: `0` first, evenly spaced by a nice step, the last at or
/// just above `max`, and about `target` intervals. An empty or all-zero chart gets `[0, 1]`.
#[must_use]
pub fn nice_ticks(max: f64, target: usize) -> Vec<f64> {
    let max = sane(max);
    let target = target.max(1);
    if max == 0.0 {
        return vec![0.0, 1.0];
    }
    #[allow(clippy::cast_precision_loss)] // A handful of ticks.
    let rough = max / target as f64;
    let magnitude = 10f64.powf(rough.log10().floor());
    let step = NICE_STEPS
        .iter()
        .map(|nice| nice * magnitude)
        .find(|step| *step >= rough)
        .unwrap_or(10.0 * magnitude);
    let count = (max / step).ceil().max(1.0);
    // At most a few dozen ticks even for a perverse `target`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = count.min(64.0) as usize;
    #[allow(clippy::cast_precision_loss)]
    (0..=count).map(|index| step * index as f64).collect()
}

/// [`nice_ticks`] as labelled [`Tick`]s in a unit viewport whose top is the last tick.
pub(crate) fn ticks(max: f64, target: usize, format: ValueFormat) -> Vec<Tick> {
    let values = nice_ticks(max, target);
    let top = values.last().copied().unwrap_or(1.0);
    values
        .into_iter()
        .map(|value| Tick {
            value,
            y: 1.0 - value / top,
            label: format.tick_label(value),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_start_at_zero_and_cover_the_maximum_in_nice_steps() {
        assert_eq!(nice_ticks(1364.93, 4), [0.0, 500.0, 1000.0, 1500.0]);
        assert_eq!(nice_ticks(100.0, 4), [0.0, 25.0, 50.0, 75.0, 100.0]);
        assert_eq!(nice_ticks(7.0, 4), [0.0, 2.0, 4.0, 6.0, 8.0]);
        let cents: Vec<_> = nice_ticks(0.03, 3)
            .into_iter()
            .map(|value| ValueFormat::Usd.tick_label(value))
            .collect();
        assert_eq!(cents, ["$0", "$0.01", "$0.02", "$0.03"]);
        let tokens = nice_ticks(3_540_000_000.0, 4);
        assert_eq!(tokens.first(), Some(&0.0));
        assert!(tokens.last().is_some_and(|top| *top >= 3_540_000_000.0));
    }

    #[test]
    fn an_empty_chart_still_has_an_axis() {
        assert_eq!(nice_ticks(0.0, 4), [0.0, 1.0]);
        assert_eq!(nice_ticks(f64::NAN, 4), [0.0, 1.0]);
        assert_eq!(nice_ticks(-5.0, 4), [0.0, 1.0]);
    }

    #[test]
    fn labelled_ticks_run_from_the_baseline_up() {
        let ticks = ticks(1364.93, 4, ValueFormat::Usd);
        let labels: Vec<_> = ticks.iter().map(|tick| tick.label.as_str()).collect();
        assert_eq!(labels, ["$0", "$500", "$1K", "$1.5K"]);
        assert_eq!(ticks.first().map(|tick| tick.y), Some(1.0));
        assert_eq!(ticks.last().map(|tick| tick.y), Some(0.0));
    }
}
