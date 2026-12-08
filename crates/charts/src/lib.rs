//! Chart models for OpenThrottle: the geometry is computed once, here, and every UI only draws it.
//!
//! A [`TimeSeriesChart`] is a set of series laid out in a unit viewport (`x` and `y` in `0..=1`,
//! `y` growing downwards as in SVG and SwiftUI), with nice-number y ticks on a zero baseline,
//! sparse x labels and, per series, a monotone-smoothed path as plain [`PathCommand`]s. A
//! [`ProportionBar`] is a row of segments as fractions of a width. The Dioxus UI draws them as SVG
//! and the SwiftUI app as `Path`, so the two charts match exactly. Hover is geometry too: the
//! nearest point or segment for a pointer fraction, and the side a tooltip opens on. Everything is plain owned data,
//! with no traits or callbacks, so `app-core` can carry it and `ot-ffi` can mirror it.
//!
//! No input makes a build panic: non-finite and negative values are drawn as zero.

mod bar;
mod format;
mod hover;
mod series;
mod ticks;

pub use bar::{BarSegment, MIN_SLIVER, ProportionBar, Segment};
pub use format::{compact_tokens, compact_usd, percent, usd};
pub use hover::{ChartHover, HoverPoint, TOOLTIP_FLIP_AT, TooltipSide};
pub use series::{ChartPoint, PathCommand, Series, SeriesPath, TimeSeriesChart, XLabel};
pub use ticks::{Tick, ValueFormat, nice_ticks};
