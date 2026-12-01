//! Number formatting shared by charts and the views around them, so both UIs print the same text.

/// Magnitude suffixes, smallest first.
const UNITS: [(f64, &str); 4] = [(1e3, "K"), (1e6, "M"), (1e9, "B"), (1e12, "T")];

/// A finite, non-negative value, or zero.
pub(crate) fn sane(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// `value` to three significant figures with a magnitude suffix (`623K`, `14.4M`, `3.54B`);
/// below 1,000 it is the plain number, to at most two decimals.
pub(crate) fn compact(value: f64) -> String {
    let value = sane(value);
    let Some(mut unit) = UNITS.iter().rposition(|(size, _)| value >= *size) else {
        return trimmed(value, 2);
    };
    loop {
        let (size, suffix) = UNITS[unit];
        let scaled = value / size;
        let decimals = if scaled >= 100.0 {
            0
        } else if scaled >= 10.0 {
            1
        } else {
            2
        };
        let text = trimmed(scaled, decimals);
        // 999,950 rounds to "1000K": say "1M" instead.
        if text.parse::<f64>().is_ok_and(|shown| shown >= 1000.0) && unit + 1 < UNITS.len() {
            unit += 1;
            continue;
        }
        return format!("{text}{suffix}");
    }
}

/// `value` rounded to `decimals`, without trailing zeros or a trailing point.
fn trimmed(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// A token count, compact: `623`, `623K`, `14.4M`, `3.54B`.
#[must_use]
pub fn compact_tokens(tokens: u64) -> String {
    #[allow(clippy::cast_precision_loss)] // Display only: three significant figures.
    compact(tokens as f64)
}

/// A dollar amount for an axis or a tight label: `$0`, `$2.5`, `$350`, `$1.5K`, `$2.25M`.
#[must_use]
pub fn compact_usd(value: f64) -> String {
    format!("${}", compact(value))
}

/// A dollar amount to the cent with thousands separators: `$1,364.93`, `$0.00`, and `<$0.01` for
/// an amount that would round to nothing but is not nothing.
#[must_use]
pub fn usd(value: f64) -> String {
    let value = sane(value);
    if value > 0.0 && value < 0.01 {
        return "<$0.01".to_owned();
    }
    let cents = format!("{value:.2}");
    let (whole, fraction) = cents.split_once('.').unwrap_or((cents.as_str(), "00"));
    format!("${}.{fraction}", grouped(whole))
}

/// Digits with a comma every three from the right.
fn grouped(digits: &str) -> String {
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A share in `0..=1` as a whole percentage: `0%`, `<1%`, `45%`, `100%`.
#[must_use]
pub fn percent(share: f64) -> String {
    let share = sane(share).min(1.0);
    if share == 0.0 {
        "0%".to_owned()
    } else if share < 0.01 {
        "<1%".to_owned()
    } else {
        format!("{:.0}%", share * 100.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_compact_to_three_significant_figures() {
        assert_eq!(compact_tokens(0), "0");
        assert_eq!(compact_tokens(999), "999");
        assert_eq!(compact_tokens(1_000), "1K");
        assert_eq!(compact_tokens(1_234), "1.23K");
        assert_eq!(compact_tokens(623_000), "623K");
        assert_eq!(compact_tokens(14_400_000), "14.4M");
        assert_eq!(compact_tokens(3_540_000_000), "3.54B");
        assert_eq!(
            compact_tokens(999_950),
            "1M",
            "rounding up moves to the next unit"
        );
        assert_eq!(compact_tokens(u64::MAX), "18446744T");
    }

    #[test]
    fn dollars_are_to_the_cent_with_separators() {
        assert_eq!(usd(1364.93), "$1,364.93");
        assert_eq!(usd(1_234_567.891), "$1,234,567.89");
        assert_eq!(usd(0.0), "$0.00");
        assert_eq!(usd(0.004), "<$0.01");
        assert_eq!(usd(0.01), "$0.01");
        assert_eq!(usd(999.999), "$1,000.00");
        assert_eq!(usd(f64::NAN), "$0.00");
        assert_eq!(usd(-3.0), "$0.00");
    }

    #[test]
    fn compact_dollars_suit_an_axis() {
        assert_eq!(compact_usd(0.0), "$0");
        assert_eq!(compact_usd(2.5), "$2.5");
        assert_eq!(compact_usd(0.25), "$0.25");
        assert_eq!(compact_usd(350.0), "$350");
        assert_eq!(compact_usd(1500.0), "$1.5K");
    }

    #[test]
    fn percentages_never_round_a_share_to_nothing() {
        assert_eq!(percent(0.0), "0%");
        assert_eq!(percent(0.001), "<1%");
        assert_eq!(percent(0.454), "45%");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(7.0), "100%");
    }
}
