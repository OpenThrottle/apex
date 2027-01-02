//! The demo daemon's model prices and mappings (plan 01a2d21c): applied when usage is read, and
//! refused, the way `otd` does it.

use std::borrow::Cow;
use std::collections::BTreeMap;

use ot_client::domain::{
    UsageEntry, UsageListPrice, UsageListRates, UsageModelPricing, UsagePrice, UsageTokens,
};

use super::usage::MODELS;
use crate::client::{ClientFailure, FailureKind, Fallible};

/// A provider and one of its models.
type Key = (String, String);

#[derive(Debug, Default)]
pub(super) struct ModelPrices {
    prices: BTreeMap<Key, UsagePrice>,
    targets: BTreeMap<Key, String>,
}

fn key_of(entry: &UsageEntry) -> Key {
    (entry.provider.clone(), entry.model.clone())
}

impl ModelPrices {
    pub(super) fn set_price(&mut self, key: Key, price: Option<UsagePrice>) -> Fallible<()> {
        match price {
            Some(price) => {
                price
                    .check()
                    .map_err(|why| ClientFailure::new(FailureKind::Invalid, why))?;
                self.prices.insert(key, price);
            }
            None => {
                self.prices.remove(&key);
            }
        }
        Ok(())
    }

    pub(super) fn set_target(&mut self, key: Key, target: Option<String>) -> Fallible<()> {
        let Some(target) = target else {
            self.targets.remove(&key);
            return Ok(());
        };
        if let Some(onward) = self.targets.get(&(key.0.clone(), target.clone())) {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                format!("{target} is itself mapped to {onward}"),
            ));
        }
        self.targets.insert(key, target);
        Ok(())
    }

    /// The user's price for the model of this name; each demo model is one provider's.
    pub(super) fn custom(&self, model: &str) -> Option<UsagePrice> {
        self.prices
            .iter()
            .find(|((_, priced), _)| priced == model)
            .map(|(_, price)| *price)
    }

    /// The models counted as `model`.
    pub(super) fn merged(&self, model: &str) -> Vec<String> {
        self.targets
            .iter()
            .filter(|(_, target)| *target == model)
            .map(|((_, source), _)| source.clone())
            .collect()
    }

    /// `entries` with their costs at the user's prices, and each counted as the model it is mapped to.
    pub(super) fn apply<'e>(&self, entries: &'e [UsageEntry]) -> Cow<'e, [UsageEntry]> {
        if self.prices.is_empty() && self.targets.is_empty() {
            return Cow::Borrowed(entries);
        }
        let mut entries = entries.to_vec();
        for entry in &mut entries {
            let target = self.targets.get(&key_of(entry));
            let price = self.custom(&entry.model).or_else(|| {
                let target = target.filter(|_| entry.cost_usd.is_none())?;
                self.custom(target).or_else(|| shipped(target))
            });
            if let Some(price) = price {
                entry.cost_usd = Some(price.cost(UsageTokens {
                    input: entry.input,
                    output: entry.output,
                    cache_read: entry.cache_read,
                    cache_write: entry.cache_write,
                }));
                entry.cost_estimated = true;
            }
            if let Some(target) = target {
                entry.model.clone_from(target);
            }
        }
        Cow::Owned(entries)
    }

    /// The demo's `usage.prices.list`.
    pub(super) fn list(&self, entries: &[UsageEntry]) -> Vec<UsageModelPricing> {
        let mut models: Vec<UsageModelPricing> = MODELS
            .iter()
            .map(|demo| {
                let key = (demo.provider.to_owned(), demo.id.to_owned());
                let calls = entries.iter().filter(|e| key_of(e) == key).count();
                UsageModelPricing {
                    calls: u64::try_from(calls).unwrap_or(u64::MAX),
                    shipped: shipped(demo.id).map(|price| UsageListPrice {
                        rates: UsageListRates {
                            input: price.input,
                            output: price.output,
                            cache_read: price.cache_read,
                            cache_write_5m: price.cache_write,
                            cache_write_1h: price.cache_write,
                        },
                        long_prompt: None,
                    }),
                    custom: self.prices.get(&key).copied(),
                    mapped_to: self.targets.get(&key).cloned(),
                    provider: key.0,
                    model: key.1,
                }
            })
            .collect();
        models.sort_by(|a, b| {
            (a.provider.cmp(&b.provider))
                .then_with(|| b.calls.cmp(&a.calls))
                .then_with(|| a.model.cmp(&b.model))
        });
        models
    }
}

fn shipped(model: &str) -> Option<UsagePrice> {
    let [input, output, cache_read, cache_write] =
        MODELS.iter().find(|demo| demo.id == model)?.rates?;
    Some(UsagePrice {
        input,
        output,
        cache_read,
        cache_write,
    })
}
