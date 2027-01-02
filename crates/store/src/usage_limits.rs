//! What is left of each subscription, as last read (plan 01a2d21c): `usage_limits`, one row per
//! `agent_accounts` row. Who may ask, and when, is `ot-service`'s to decide.

use ot_api::domain::{
    AccountLimits, AgentAccountIdentity, LimitsGap, LimitsReading, ResetCredits, UnixMillis,
};

use crate::agent_accounts::upsert_agent_account_in;
use crate::{Store, StoreError};

impl Store {
    /// Keep a good reading of `account`, taken `at`, in place of the one before it.
    pub async fn record_usage_limits(
        &self,
        account: &AgentAccountIdentity,
        reading: &LimitsReading,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let account = AgentAccountIdentity {
            plan: reading.plan.clone().or_else(|| account.plan.clone()),
            ..account.clone()
        };
        let windows = serde_json::to_string(&reading.windows).map_err(StoreError::corrupt)?;
        let credits = reading
            .reset_credits
            .map(|credits| i64::from(credits.available));
        let expires = reading
            .reset_credits
            .and_then(|credits| credits.next_expires_at)
            .map(|at| at.0);
        let mut tx = self.begin().await?;
        let id = upsert_agent_account_in(&mut tx, &account)
            .await?
            .id
            .to_string();
        sqlx::query!(
            "INSERT INTO usage_limits (account_id, asked_at, failure, read_at, windows,
                 reset_credits, reset_credits_expire_at)
             VALUES (?1, ?2, NULL, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_id) DO UPDATE SET asked_at = excluded.asked_at, failure = NULL,
                 read_at = excluded.read_at, windows = excluded.windows,
                 reset_credits = excluded.reset_credits,
                 reset_credits_expire_at = excluded.reset_credits_expire_at",
            id,
            at.0,
            windows,
            credits,
            expires,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Record that reading `account` failed `at`, and why. Its last good reading stays as it was.
    pub async fn record_usage_limits_failure(
        &self,
        account: &AgentAccountIdentity,
        message: &str,
        at: UnixMillis,
    ) -> Result<(), StoreError> {
        let mut tx = self.begin().await?;
        let id = upsert_agent_account_in(&mut tx, account)
            .await?
            .id
            .to_string();
        sqlx::query!(
            "INSERT INTO usage_limits (account_id, asked_at, failure) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id) DO UPDATE SET asked_at = excluded.asked_at,
                 failure = excluded.failure",
            id,
            at.0,
            message,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The stored limits of `provider`'s accounts, the one asked about last first.
    pub async fn usage_limits(&self, provider: &str) -> Result<Vec<AccountLimits>, StoreError> {
        let rows = sqlx::query!(
            "SELECT a.external_account_id, a.email, a.plan, l.asked_at, l.failure, l.read_at,
                 l.windows, l.reset_credits, l.reset_credits_expire_at
             FROM usage_limits l JOIN agent_accounts a ON a.id = l.account_id
             WHERE a.provider = ?1
             ORDER BY l.asked_at DESC, a.external_account_id",
            provider,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let reset_credits = row
                    .reset_credits
                    .map(|available| {
                        Ok::<_, StoreError>(ResetCredits {
                            available: u32::try_from(available).map_err(StoreError::corrupt)?,
                            next_expires_at: row.reset_credits_expire_at.map(UnixMillis),
                        })
                    })
                    .transpose()?;
                Ok(AccountLimits {
                    provider: Some(provider.to_owned()),
                    source: None,
                    label: None,
                    account: Some(row.external_account_id),
                    email: row.email,
                    plan: row.plan,
                    read_at: row.read_at.map(UnixMillis),
                    windows: row
                        .windows
                        .map(|windows| serde_json::from_str(&windows))
                        .transpose()
                        .map_err(StoreError::corrupt)?
                        .unwrap_or_default(),
                    reset_credits,
                    gap: row.failure.map(|message| LimitsGap::Failed {
                        at: UnixMillis(row.asked_at),
                        message,
                    }),
                })
            })
            .collect()
    }
}
