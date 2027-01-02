//! List-price estimates from the table in `pricing.toml`.

use std::sync::OnceLock;

use ot_store::domain::{UsageBilling, UsageListPrice, UsageListRates, UsageLongPrompt};
use serde::Deserialize;

use crate::claude::CLAUDE;

const TOKENS_PER_MILLION: f64 = 1_000_000.0;
/// Trims float noise (0.30000000000000004) without losing sub-cent precision.
const COST_DECIMALS: f64 = 1e10;
/// A dated model id is `<id>-<at least this many digits>`, such as `-20261101`. Shorter digit
/// suffixes are versions (`claude-opus-5` is not `claude-opus-5-5`).
const MIN_DATE_DIGITS: usize = 6;

/// The usage mode the table models; any other `speed` or `service_tier` is unpriced.
const STANDARD: &str = "standard";
/// `inference_geo` values billed at the global price.
const STANDARD_GEOGRAPHIES: [&str; 2] = ["global", "not_available"];
/// US-only inference is billed at 1.1× every token kind.
const US_GEOGRAPHY: &str = "us";
const US_GEOGRAPHY_MULTIPLIER: f64 = 1.1;

/// The shipped table, as text.
const SHIPPED: &str = include_str!("pricing.toml");

/// USD per million tokens for each billed token kind.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write_5m: f64,
    pub cache_write_1h: f64,
}

impl From<Rates> for UsageListRates {
    fn from(rates: Rates) -> Self {
        Self {
            input: rates.input,
            output: rates.output,
            cache_read: rates.cache_read,
            cache_write_5m: rates.cache_write_5m,
            cache_write_1h: rates.cache_write_1h,
        }
    }
}

/// One model's prices.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ModelPrice {
    pub id: String,
    /// The provider whose calls these prices apply to, such as `claude`.
    pub provider: String,
    #[serde(flatten)]
    pub rates: Rates,
    /// With [`Self::above`]: a call whose prompt is over this many tokens pays `above`.
    #[serde(default)]
    pub threshold_tokens: Option<u64>,
    #[serde(default)]
    pub above: Option<Rates>,
}

impl From<&ModelPrice> for UsageListPrice {
    fn from(price: &ModelPrice) -> Self {
        Self {
            rates: price.rates.into(),
            long_prompt: price
                .threshold_tokens
                .zip(price.above)
                .map(|(over_tokens, rates)| UsageLongPrompt {
                    over_tokens,
                    rates: rates.into(),
                }),
        }
    }
}

/// One call's tokens, split the way they are billed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallTokens {
    /// Uncached input.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
}

impl CallTokens {
    /// The prompt size that picks a tier: input, cache reads and cache writes.
    #[must_use]
    pub const fn prompt(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write_5m)
            .saturating_add(self.cache_write_1h)
    }
}

/// One call's tokens as they are stored, its cache writes not split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallCounts {
    /// Uncached input.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl CallCounts {
    /// The counts split the way they are billed, or `None` when the recorded split is missing or
    /// does not add up.
    fn split(self, billing: &UsageBilling) -> Option<CallTokens> {
        let (cache_write_5m, cache_write_1h) =
            match (billing.cache_write_5m, billing.cache_write_1h) {
                (None, None) if self.cache_write > 0 => return None,
                (short, long) => (short.unwrap_or(0), long.unwrap_or(0)),
            };
        (cache_write_5m.saturating_add(cache_write_1h) == self.cache_write).then_some(CallTokens {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write_5m,
            cache_write_1h,
        })
    }
}

/// The billing details assumed for a stored call that has none recorded and no transcript left to
/// read them from. The one place that says what an approximate cost assumes:
///
/// - standard speed and tier, and global geography;
/// - Claude cache writes at the 1-hour rate, the top of the range the call can have cost. A blend of
///   the two rates would be one user's average;
/// - any other provider's (Codex) at the short, `cache_write_5m` rate, as its reader books them all.
fn assumed_billing(provider: &str, cache_write: u64) -> UsageBilling {
    let (cache_write_5m, cache_write_1h) = if provider == CLAUDE {
        (0, cache_write)
    } else {
        (cache_write, 0)
    };
    UsageBilling {
        cache_write_5m: Some(cache_write_5m),
        cache_write_1h: Some(cache_write_1h),
        ..UsageBilling::default()
    }
}

/// A `speed` or `service_tier` the table models: none named, or `standard`.
fn is_standard(value: Option<&str>) -> bool {
    value.is_none_or(|value| value == STANDARD)
}

/// The price multiplier for `inference_geo`, or `None` for one the table does not model.
fn geography(value: Option<&str>) -> Option<f64> {
    match value {
        None => Some(1.0),
        Some(US_GEOGRAPHY) => Some(US_GEOGRAPHY_MULTIPLIER),
        Some(geo) if STANDARD_GEOGRAPHIES.contains(&geo) => Some(1.0),
        Some(_) => None,
    }
}

#[derive(Debug, Deserialize)]
struct Table {
    models: Vec<ModelPrice>,
}

/// The pricing table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pricing {
    models: Vec<ModelPrice>,
}

#[allow(clippy::cast_precision_loss)] // Token counts are far below 2^52.
fn per_million(tokens: u64, rate: f64) -> f64 {
    tokens as f64 * rate
}

fn fingerprint(text: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let hash = text.bytes().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    });
    format!("{hash:016x}")
}

impl Pricing {
    /// Parse a table in the `pricing.toml` format.
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        let table: Table = toml::from_str(text)?;
        Ok(Self {
            models: table.models,
        })
    }

    /// The table shipped with the crate. A table that fails to parse (caught by a test) prices
    /// nothing rather than failing the scan.
    pub fn standard() -> &'static Self {
        static STANDARD: OnceLock<Pricing> = OnceLock::new();
        STANDARD.get_or_init(|| {
            Self::parse(SHIPPED).unwrap_or_else(|err| {
                tracing::error!(%err, "the built-in pricing table does not parse");
                Self::default()
            })
        })
    }

    /// A fingerprint of the shipped table (FNV-1a over its text), the same on every build and
    /// platform. It changes with any edit, a comment included: the cost is one needless check.
    #[must_use]
    pub fn standard_fingerprint() -> String {
        fingerprint(SHIPPED)
    }

    /// The prices for `model` from `provider`: an exact id, else the undated id of a dated one.
    #[must_use]
    pub fn lookup(&self, provider: &str, model: &str) -> Option<&ModelPrice> {
        let of_provider = || self.models.iter().filter(|m| m.provider == provider);
        of_provider().find(|m| m.id == model).or_else(|| {
            of_provider().find(|m| {
                model
                    .strip_prefix(m.id.as_str())
                    .and_then(|rest| rest.strip_prefix('-'))
                    .is_some_and(|date| {
                        date.len() >= MIN_DATE_DIGITS && date.bytes().all(|b| b.is_ascii_digit())
                    })
            })
        })
    }

    /// Every model the table prices, in its order.
    pub fn models(&self) -> impl Iterator<Item = &ModelPrice> {
        self.models.iter()
    }

    /// The estimated list price of one call, or `None` when the model has no price.
    #[must_use]
    pub fn estimate(&self, provider: &str, model: &str, tokens: &CallTokens) -> Option<f64> {
        let price = self.lookup(provider, model)?;
        let rates = match (price.threshold_tokens, price.above) {
            (Some(threshold), Some(above)) if tokens.prompt() > threshold => above,
            _ => price.rates,
        };
        let usd = (per_million(tokens.input, rates.input)
            + per_million(tokens.output, rates.output)
            + per_million(tokens.cache_read, rates.cache_read)
            + per_million(tokens.cache_write_5m, rates.cache_write_5m)
            + per_million(tokens.cache_write_1h, rates.cache_write_1h))
            / TOKENS_PER_MILLION;
        Some((usd * COST_DECIMALS).round() / COST_DECIMALS)
    }

    /// The list price of one call from what its transcript recorded, or `None` when it cannot be
    /// priced exactly: an unknown model, a non-standard speed or tier, an unknown geography, or
    /// cache writes without a split that adds up. The one rule for a line just read and for a
    /// stored call, so the two never differ.
    #[must_use]
    pub fn price_call(
        &self,
        provider: &str,
        model: &str,
        counts: CallCounts,
        billing: &UsageBilling,
    ) -> Option<f64> {
        if !is_standard(billing.speed.as_deref()) || !is_standard(billing.service_tier.as_deref()) {
            return None;
        }
        let multiplier = geography(billing.inference_geo.as_deref())?;
        let usd = self.estimate(provider, model, &counts.split(billing)?)?;
        Some(usd * multiplier)
    }

    /// The approximate list price of one call from its token counts alone, for a call whose billing
    /// details nobody recorded (`assumed_billing` says what is assumed instead). `None` when the
    /// model has no price.
    #[must_use]
    pub fn approximate_call(&self, provider: &str, model: &str, counts: CallCounts) -> Option<f64> {
        let billing = assumed_billing(provider, counts.cache_write);
        self.price_call(provider, model, counts, &billing)
    }

    /// What reading `cache_read` tokens from the cache saved over sending them as input, at the
    /// base rates: `cache_read × (input rate − cache-read rate)`. `None` for an unpriced model.
    #[must_use]
    pub fn cache_savings(&self, provider: &str, model: &str, cache_read: u64) -> Option<f64> {
        let rates = self.lookup(provider, model)?.rates;
        let usd = per_million(cache_read, rates.input - rates.cache_read) / TOKENS_PER_MILLION;
        Some((usd * COST_DECIMALS).round() / COST_DECIMALS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_shipped_table_parses_and_lists_each_model_once() -> Result<(), toml::de::Error> {
        let pricing = Pricing::parse(include_str!("pricing.toml"))?;
        assert!(!pricing.models.is_empty());
        let mut ids: Vec<_> = pricing
            .models
            .iter()
            .map(|m| (&m.provider, &m.id))
            .collect();
        ids.sort();
        let before = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), before);
        assert_eq!(Pricing::standard(), &pricing);
        Ok(())
    }

    #[test]
    fn the_fingerprint_is_stable_and_follows_the_text() {
        // Published FNV-1a 64-bit test vectors.
        assert_eq!(fingerprint(""), "cbf29ce484222325");
        assert_eq!(fingerprint("a"), "af63dc4c8601ec8c");
        assert_ne!(fingerprint("input = 4.0"), fingerprint("input = 4.1"));
    }

    #[test]
    fn an_estimate_is_each_token_kind_at_its_rate() {
        let pricing = Pricing::standard();
        // claude-opus-5-5: $4 in, $20 out, $0.20 cache read, $5 / $8 cache writes.
        let tokens = CallTokens {
            input: 1_000_000,
            output: 100_000,
            cache_read: 2_000_000,
            cache_write_5m: 100_000,
            cache_write_1h: 50_000,
        };
        let usd = pricing.estimate("claude", "claude-opus-5-5", &tokens);
        assert!(usd.is_some_and(|usd| close(usd, 4.0 + 2.0 + 0.4 + 0.5 + 0.4)));
    }

    #[test]
    fn a_long_prompt_pays_the_upper_tier() {
        let pricing = Pricing::standard();
        let short = CallTokens {
            input: 100_000,
            ..CallTokens::default()
        };
        let long = CallTokens {
            input: 100_001,
            ..CallTokens::default()
        };
        let short = pricing.estimate("claude", "claude-haiku-5-5", &short);
        let long = pricing.estimate("claude", "claude-haiku-5-5", &long);
        assert!(short.is_some_and(|usd| close(usd, 0.01)));
        assert!(long.is_some_and(|usd| close(usd, 0.0500005)));
    }

    #[test]
    fn fable_5_2_and_the_codex_models_are_priced() {
        let pricing = Pricing::standard();
        let tokens = CallTokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
        };
        let usd = |provider: &str, model: &str| pricing.estimate(provider, model, &tokens);
        // $8 in, $40 out, $0.20 cache read, $10 / $16 cache writes.
        assert!(usd("claude", "claude-fable-5-2").is_some_and(|usd| close(usd, 74.2)));
        // Over 272K prompt tokens, so the upper tier: $4 in, $18 out, $0.40 read, $5 / $10 writes.
        assert!(usd("codex", "gpt-5.6-terra").is_some_and(|usd| close(usd, 37.4)));
        // Upper tier too: $0.20 in, $0.75 out, $0.02 read, $0.25 / $0.50 writes.
        assert!(usd("codex", "gpt-6-luna").is_some_and(|usd| close(usd, 1.72)));
        // A different model, not a dated gpt-6-luna.
        assert_eq!(usd("codex", "gpt-6-luna-mini"), None);
    }

    #[test]
    fn the_5_6_and_older_claude_models_are_priced() {
        let pricing = Pricing::standard();
        let tokens = CallTokens {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
        };
        // Input + output + cache read + 5-minute write + 1-hour write.
        for (model, expected) in [
            ("claude-opus-5-6", 4.0 + 20.0 + 0.2 + 5.0 + 8.0),
            ("claude-sonnet-5-6", 2.0 + 10.0 + 0.1 + 2.5 + 4.0),
            ("claude-opus-4-8", 5.0 + 25.0 + 0.5 + 6.25 + 10.0),
            ("claude-fable-5", 10.0 + 50.0 + 1.0 + 12.5 + 20.0),
            ("claude-haiku-4-5-20251001", 1.0 + 5.0 + 0.1 + 1.25 + 2.0),
        ] {
            let usd = pricing.estimate("claude", model, &tokens);
            assert!(
                usd.is_some_and(|usd| close(usd, expected)),
                "{model}: {usd:?}"
            );
        }
    }

    #[test]
    fn a_codex_prompt_over_272k_tokens_pays_the_upper_tier() {
        let pricing = Pricing::standard();
        let at = |input: u64, cache_read: u64| CallTokens {
            input,
            cache_read,
            output: 10_000,
            ..CallTokens::default()
        };
        // 272K exactly: $2 in, $12 out, $0.20 cached.
        let short = pricing.estimate("codex", "gpt-5.6-terra", &at(72_000, 200_000));
        assert!(short.is_some_and(|usd| close(usd, 0.144 + 0.12 + 0.04)));
        // One token over: every token of the call at $4 in, $18 out, $0.40 cached.
        let long = pricing.estimate("codex", "gpt-5.6-terra", &at(72_001, 200_000));
        assert!(long.is_some_and(|usd| close(usd, 0.288_004 + 0.18 + 0.08)));
    }

    #[test]
    fn a_luna_5_6_call_is_priced_in_both_tiers() {
        let pricing = Pricing::standard();
        let priced = |tokens: CallTokens, expected: f64| {
            let usd = pricing.estimate("codex", "gpt-5.6-luna", &tokens);
            assert!(
                usd.is_some_and(|usd| close(usd, expected)),
                "{tokens:?}: {usd:?}, expected {expected}"
            );
        };
        let read = |input: u64| CallTokens {
            input,
            cache_read: 200_000,
            output: 10_000,
            ..CallTokens::default()
        };
        // 272K exactly: $0.20 in, $1.20 out, $0.02 cached.
        priced(read(72_000), 0.0144 + 0.012 + 0.004);
        // One token over: every token of the call at $0.40 in, $1.80 out, $0.04 cached.
        priced(read(72_001), 0.028_800_4 + 0.018 + 0.008);

        let short_write = |cache_write_5m: u64| CallTokens {
            cache_write_5m,
            ..CallTokens::default()
        };
        let long_write = |cache_write_1h: u64| CallTokens {
            cache_write_1h,
            ..CallTokens::default()
        };
        // Cache writes: $0.25 / $0.50, then $0.50 / $1.00 over 272K.
        priced(short_write(272_000), 0.068);
        priced(long_write(272_000), 0.136);
        priced(short_write(272_001), 0.136_000_5);
        priced(long_write(272_001), 0.272_001);
    }

    #[test]
    fn an_approximate_cost_assumes_each_providers_cache_write_rate_and_keeps_the_tiers() {
        let pricing = Pricing::standard();
        let writes = |cache_write: u64| CallCounts {
            cache_write,
            ..CallCounts::default()
        };
        for (provider, model, cache_write, expected) in [
            // $8/M for an hour, not $5/M.
            ("claude", "claude-opus-5-6", 1_000_000, 8.0),
            // The short write: $0.25/M up to 272K prompt tokens, $0.50/M over.
            ("codex", "gpt-5.6-luna", 272_000, 0.068),
            ("codex", "gpt-5.6-luna", 272_001, 0.136_000_5),
        ] {
            let usd = pricing.approximate_call(provider, model, writes(cache_write));
            assert!(
                usd.is_some_and(|usd| close(usd, expected)),
                "{model}, {cache_write}: {usd:?}"
            );
        }
        assert_eq!(
            pricing.approximate_call("codex", "gpt-fixture", writes(1)),
            None
        );
    }

    #[test]
    fn dated_ids_match_but_versions_do_not() {
        let pricing = Pricing::standard();
        let id = |model: &str| pricing.lookup("claude", model).map(|m| m.id.as_str());
        assert_eq!(id("claude-opus-5-5"), Some("claude-opus-5-5"));
        assert_eq!(id("claude-opus-5-5-20261101"), Some("claude-opus-5-5"));
        assert_eq!(id("claude-opus-5"), Some("claude-opus-5"));
        assert_eq!(id("claude-opus-5-9"), None, "a version is not a date");
        assert_eq!(id("claude-opus-5-5-beta"), None);
        assert_eq!(pricing.lookup("codex", "claude-opus-5-5"), None);
    }

    #[test]
    fn an_unknown_model_is_unpriced_not_free() {
        let pricing = Pricing::standard();
        let tokens = CallTokens {
            input: 10,
            ..CallTokens::default()
        };
        assert_eq!(pricing.estimate("codex", "gpt-unknown", &tokens), None);
        assert_eq!(pricing.cache_savings("codex", "gpt-unknown", 10), None);
    }

    #[test]
    fn cache_savings_are_reads_at_input_minus_read_rate() {
        let pricing = Pricing::standard();
        // claude-sonnet-5-5: $2 input, $0.10 cache read: 1M reads save $1.90.
        let saved = pricing.cache_savings("claude", "claude-sonnet-5-5", 1_000_000);
        assert!(saved.is_some_and(|usd| close(usd, 1.9)));
        assert_eq!(
            pricing.cache_savings("claude", "claude-sonnet-5-5", 0),
            Some(0.0)
        );
    }
}
