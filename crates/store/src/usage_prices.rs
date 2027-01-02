//! The user's own model prices and mappings (plan 01a2d21c): `usage_model_prices` and
//! `usage_model_mappings`. They apply when usage is read (`usage.rs`), never to a stored call.

use std::collections::BTreeMap;

use ot_api::domain::{UnixMillis, UsageModelPricing, UsagePrice};
use sqlx::SqliteConnection;

use crate::{Store, StoreError};

/// Every price and mapping, by provider and model.
#[derive(Debug, Default)]
pub(crate) struct ModelPrices {
    prices: BTreeMap<String, BTreeMap<String, UsagePrice>>,
    targets: BTreeMap<String, BTreeMap<String, String>>,
}

impl ModelPrices {
    pub(crate) async fn read(conn: &mut SqliteConnection) -> Result<Self, StoreError> {
        let mut read = Self::default();
        let prices = sqlx::query!(
            "SELECT provider, model, input, output, cache_read, cache_write FROM usage_model_prices"
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in prices {
            read.prices.entry(row.provider).or_default().insert(
                row.model,
                UsagePrice {
                    input: row.input,
                    output: row.output,
                    cache_read: row.cache_read,
                    cache_write: row.cache_write,
                },
            );
        }
        let mappings = sqlx::query!("SELECT provider, model, target FROM usage_model_mappings")
            .fetch_all(&mut *conn)
            .await?;
        for row in mappings {
            read.targets
                .entry(row.provider)
                .or_default()
                .insert(row.model, row.target);
        }
        Ok(read)
    }

    pub(crate) fn has_mappings(&self) -> bool {
        !self.targets.is_empty()
    }

    /// The user's price for exactly `model`.
    pub(crate) fn custom(&self, provider: &str, model: &str) -> Option<UsagePrice> {
        self.prices.get(provider)?.get(model).copied()
    }

    /// The model `model` counts as, when it is mapped.
    pub(crate) fn target(&self, provider: &str, model: &str) -> Option<&str> {
        self.targets.get(provider)?.get(model).map(String::as_str)
    }
}

fn named(what: &str, value: &str) -> Result<(), StoreError> {
    if value.trim().is_empty() {
        return Err(StoreError::Invalid(format!("name the {what}")));
    }
    Ok(())
}

impl Store {
    /// Every model with stored calls, a custom price or a part in a mapping, with its price and
    /// mapping: by provider, then most calls first, then by model. `shipped` is always `None`: the
    /// table is not in this crate.
    pub async fn usage_model_pricing(&self) -> Result<Vec<UsageModelPricing>, StoreError> {
        let mut tx = self.pool.begin().await?;
        let prices = ModelPrices::read(&mut tx).await?;
        let rows = sqlx::query!(
            r#"SELECT provider AS "provider!: String", model AS "model!: String",
                   SUM(calls) AS "calls!: i64"
               FROM (
                   SELECT provider, model, COUNT(*) AS calls FROM usage_entries
                   GROUP BY provider, model
                   UNION ALL SELECT provider, model, 0 FROM usage_model_prices
                   UNION ALL SELECT provider, model, 0 FROM usage_model_mappings
                   UNION ALL SELECT provider, target, 0 FROM usage_model_mappings
               )
               GROUP BY provider, model
               ORDER BY provider, SUM(calls) DESC, model"#,
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        rows.into_iter()
            .map(|row| {
                Ok(UsageModelPricing {
                    calls: u64::try_from(row.calls).map_err(StoreError::corrupt)?,
                    shipped: None,
                    custom: prices.custom(&row.provider, &row.model),
                    mapped_to: prices.target(&row.provider, &row.model).map(str::to_owned),
                    provider: row.provider,
                    model: row.model,
                })
            })
            .collect()
    }

    /// Price `model`'s calls at `price`, in place of any price set before. Refused (`Invalid`) for a
    /// rate that is negative or not finite.
    pub async fn set_usage_model_price(
        &self,
        provider: &str,
        model: &str,
        price: UsagePrice,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        named("provider", provider)?;
        named("model", model)?;
        price.check().map_err(StoreError::Invalid)?;
        let mut tx = self.begin().await?;
        sqlx::query!(
            "INSERT INTO usage_model_prices (provider, model, input, output, cache_read,
                 cache_write, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (provider, model) DO UPDATE SET input = excluded.input,
                 output = excluded.output, cache_read = excluded.cache_read,
                 cache_write = excluded.cache_write, updated_at = excluded.updated_at",
            provider,
            model,
            price.input,
            price.output,
            price.cache_read,
            price.cache_write,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Forget the user's price for `model`. Returns whether there was one.
    pub async fn remove_usage_model_price(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "DELETE FROM usage_model_prices WHERE provider = ?1 AND model = ?2",
            provider,
            model,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected() > 0)
    }

    /// Count `model`'s calls as `target`'s, in place of any mapping it had. A mapping is one step, so
    /// it is refused (`Invalid`) to the model itself, to a model that is mapped, and from a model
    /// others are mapped to.
    pub async fn set_usage_model_mapping(
        &self,
        provider: &str,
        model: &str,
        target: &str,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        named("provider", provider)?;
        named("model", model)?;
        named("model to map it to", target)?;
        if model == target {
            return Err(StoreError::Invalid(format!(
                "{model} cannot be mapped to itself"
            )));
        }
        let mut tx = self.begin().await?;
        let onward = sqlx::query_scalar!(
            "SELECT target FROM usage_model_mappings WHERE provider = ?1 AND model = ?2",
            provider,
            target,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(onward) = onward {
            return Err(StoreError::Invalid(format!(
                "{target} is itself mapped to {onward}: map {model} to {onward} instead"
            )));
        }
        let source = sqlx::query_scalar!(
            "SELECT model FROM usage_model_mappings WHERE provider = ?1 AND target = ?2
             ORDER BY model LIMIT 1",
            provider,
            model,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(source) = source {
            return Err(StoreError::Invalid(format!(
                "{source} is mapped to {model}, so {model} cannot be mapped to another model"
            )));
        }
        sqlx::query!(
            "INSERT INTO usage_model_mappings (provider, model, target, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (provider, model) DO UPDATE SET target = excluded.target,
                 updated_at = excluded.updated_at",
            provider,
            model,
            target,
            at.0,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Count `model`'s calls as its own again. Returns whether it was mapped.
    pub async fn remove_usage_model_mapping(
        &self,
        provider: &str,
        model: &str,
    ) -> Result<bool, StoreError> {
        let mut tx = self.begin().await?;
        let done = sqlx::query!(
            "DELETE FROM usage_model_mappings WHERE provider = ?1 AND model = ?2",
            provider,
            model,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done.rows_affected() > 0)
    }
}
