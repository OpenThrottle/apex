//! `usage.limits.*` (plan 01a2d21c): what is left of each subscription, asked of the agents' own CLIs.
//!
//! An agent is asked only while the user allows it, only when a client looks, and at most once per
//! [`FRESH`]. What its CLI answers is kept per account; a failed try keeps the last good reading.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ot_agents::{LimitsAnswer, LimitsSource};
use ot_api::UsageLimits;
use ot_api::domain::{AccountLimits, LimitsGap, UnixMillis};
use ot_store::StoreError;

use crate::Service;

/// How long an answer, or a failure to get one, is used before the CLI is asked again.
const FRESH: Duration = Duration::from_secs(5 * 60);
/// How long `usage.limits.refresh` waits. Claude Code may take a minute, which is as long as a client
/// waits for any call.
const REFRESH_WAIT: Duration = Duration::from_secs(45);

/// What is known of each agent's or HTTP quota source's reads besides the stored readings. Shared by every clone.
#[derive(Clone, Debug, Default)]
pub(crate) struct LimitReads(Arc<Mutex<BTreeMap<String, Arc<AgentReads>>>>);

#[derive(Debug, Default)]
pub(crate) struct AgentReads {
    /// Held while the agent is asked, so callers at once share the one answer.
    pub(crate) turn: tokio::sync::Mutex<()>,
    /// Why the last try has no account to be stored with.
    gap: Mutex<Option<LimitsGap>>,
}

impl LimitReads {
    /// `key` is an agent, or [`source_key`](crate::usage_sources::source_key).
    pub(crate) fn of(&self, key: &str) -> Arc<AgentReads> {
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(reads.entry(key.to_owned()).or_default())
    }
}

impl AgentReads {
    fn gap(&self) -> Option<LimitsGap> {
        let gap = self.gap.lock().unwrap_or_else(PoisonError::into_inner);
        gap.clone()
    }

    fn set_gap(&self, gap: Option<LimitsGap>) {
        *self.gap.lock().unwrap_or_else(PoisonError::into_inner) = gap;
    }
}

/// Whether an agent last asked at `asked` may be asked at `now`. A time still to come is a clock that
/// was set back.
pub(crate) fn due(asked: Option<UnixMillis>, now: UnixMillis) -> bool {
    asked.is_none_or(|asked| {
        u128::try_from(now.0.saturating_sub(asked.0)).map_or(true, |age| age >= FRESH.as_millis())
    })
}

impl Service {
    fn limits_source(&self, agent: &str) -> LimitsSource {
        self.drivers
            .get(agent)
            .map_or(LimitsSource::Unsupported, |driver| driver.limits_source())
    }

    async fn limits_allowed(&self, agent: &str) -> Result<bool, StoreError> {
        Ok(self.store.usage_consent(agent).await?.limits.is_allowed())
    }

    /// Everything stored, and why anything is missing. Starts no CLI.
    pub(crate) async fn stored_usage_limits(&self) -> Result<UsageLimits, StoreError> {
        let mut limits = UsageLimits::default();
        for agent in self.drivers.capabilities().into_iter().map(|caps| caps.id) {
            if self.limits_source(&agent) == LimitsSource::Unsupported {
                if self.drivers.available(&agent) {
                    limits.accounts.push(AccountLimits::of_agent(
                        &agent,
                        Some(LimitsGap::NotReported),
                    ));
                }
                continue;
            }
            let reads = self.limit_reads.of(&agent);
            if reads.turn.try_lock().is_err() {
                limits.reading.push(agent.clone());
            }
            let mut stored = self.store.usage_limits(&agent).await?;
            let gap = if self.limits_allowed(&agent).await? {
                reads.gap()
            } else {
                for account in &mut stored {
                    account.gap = Some(LimitsGap::NotAllowed);
                }
                stored.is_empty().then_some(LimitsGap::NotAllowed)
            };
            if gap.is_some() || stored.is_empty() {
                limits.accounts.push(AccountLimits::of_agent(&agent, gap));
            }
            limits.accounts.append(&mut stored);
        }
        self.stored_source_limits(&mut limits).await?;
        Ok(limits)
    }

    /// Ask `agent`, or every agent and HTTP quota source, that is allowed and due, and return what is then stored. One that
    /// takes longer than [`REFRESH_WAIT`] carries on.
    pub(crate) async fn refresh_usage_limits(
        &self,
        agent: Option<&str>,
    ) -> Result<UsageLimits, StoreError> {
        let deadline = tokio::time::Instant::now() + REFRESH_WAIT;
        // Tasks of their own: a client that goes away does not stop a read others may wait for.
        let mut reads: Vec<_> = self
            .usage
            .agents()
            .filter(|known| agent.is_none_or(|agent| agent == *known))
            .filter(|known| self.limits_source(known) != LimitsSource::Unsupported)
            .map(|known| {
                let (service, known) = (self.clone(), known.to_owned());
                tokio::spawn(async move { service.read_usage_limits(&known).await })
            })
            .collect();
        if agent.is_none() {
            for row in self.store.usage_sources().await? {
                let (service, id) = (self.clone(), row.source.id);
                reads.push(tokio::spawn(
                    async move { service.read_usage_source(id).await },
                ));
            }
        }
        for read in reads {
            match tokio::time::timeout_at(deadline, read).await {
                Ok(Ok(done)) => done?,
                Ok(Err(err)) => tracing::error!(%err, "a read of subscription limits broke off"),
                Err(_) => {}
            }
        }
        self.stored_usage_limits().await
    }

    /// Ask `agent` if it is allowed and due, once whoever is asking it already is done.
    async fn read_usage_limits(&self, agent: &str) -> Result<(), StoreError> {
        let reads = self.limit_reads.of(agent);
        let _turn = reads.turn.lock().await;
        if !self.limits_allowed(agent).await? {
            return Ok(());
        }
        let asked = match reads.gap() {
            Some(LimitsGap::Failed { at, .. }) => Some(at),
            // It was never asked for limits: the user may have signed in since.
            Some(_) => None,
            None => self
                .store
                .usage_limits(agent)
                .await?
                .first()
                .and_then(AccountLimits::asked_at),
        };
        if !due(asked, UnixMillis::now()) {
            return Ok(());
        }
        let Some(answer) = self.drivers.limits(agent).await else {
            return Ok(());
        };
        // Refused while the CLI was thinking: its answer is not kept.
        if !self.limits_allowed(agent).await? {
            return Ok(());
        }
        let at = UnixMillis::now();
        let gap = match answer {
            LimitsAnswer::Read { account, reading } => {
                self.store
                    .record_usage_limits(&account, &reading, at)
                    .await?;
                None
            }
            LimitsAnswer::Failed {
                account: Some(account),
                message,
            } => {
                self.store
                    .record_usage_limits_failure(&account, &message, at)
                    .await?;
                None
            }
            LimitsAnswer::Failed {
                account: None,
                message,
            } => Some(LimitsGap::Failed { at, message }),
            LimitsAnswer::NotAsked(gap) => Some(gap),
        };
        reads.set_gap(gap);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_due_after_five_minutes_or_when_the_clock_went_back() {
        let now = UnixMillis(1_000_000);
        let ago = |millis: i64| Some(UnixMillis(now.0 - millis));
        assert!(due(None, now));
        assert!(!due(ago(0), now));
        assert!(!due(ago(299_999), now));
        assert!(due(ago(300_000), now));
        assert!(due(ago(-1), now));
    }

    /// A driver that reports limits needs a switch, and `usage.consent.set` takes only these agents.
    #[tokio::test]
    async fn every_agent_that_reports_limits_can_be_allowed() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = crate::Config {
            model_dir: dir.path().join("no-model"),
            ..crate::Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .with_drivers(ot_agents::Drivers::standard());
        let reporting: Vec<String> = service
            .drivers
            .capabilities()
            .into_iter()
            .map(|caps| caps.id)
            .filter(|id| service.limits_source(id) != LimitsSource::Unsupported)
            .collect();
        assert_eq!(reporting, service.usage.agents().collect::<Vec<_>>());
        Ok(())
    }
}
