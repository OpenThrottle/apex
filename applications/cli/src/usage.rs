//! `ot usage limits|tokens|cost` (OT plan 01a2d21c): what the Usage page knows, as one JSON object on
//! stdout for a script. It reads what `otd` has stored and never makes it ask an agent's CLI or an
//! HTTP quota source. What the fields mean is in `docs/usage.md`.

use std::time::Duration;

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::{
    AccountLimits, LimitWindow, LimitWindowKind, LimitsGap, UnixMillis, UsageConsent,
    UsageConsentAnswer, UsageModel, UsageTotals,
};
use ot_client::{Client, ClientError, OtApiClient, UsageDays, UsageLimits, codes, refusal_text};
use serde::Serialize;

use crate::automation::person_only;
use crate::daemon::{Where, call_timeout_or, connect};
use crate::repo::rpc_error;

/// A year of calls takes longer to add up than most answers.
const TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) const HELP: &str = "\
Each command prints one JSON object on stdout. Errors go to stderr with a non-zero exit code.
Days are calendar days in this machine's time zone, which the output names.

  ot usage limits
  ot usage tokens
  ot usage cost --since 2026-12-01 --until 2026-12-31

docs/usage.md says what each field means.";

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// What is left of each subscription and HTTP quota source, as last read. Reads nothing new:
    /// Usage › Limits in the app does.
    Limits {
        #[command(flatten)]
        at: Where,
    },
    /// Tokens by day and model.
    Tokens(Days),
    /// Estimated cost in USD by day and model, with the calls that have no price.
    Cost(Days),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct Days {
    /// The first day, as YYYY-MM-DD. Default: 30 days ending with the last.
    #[arg(long, value_name = "DATE")]
    since: Option<String>,
    /// The last day, as YYYY-MM-DD, included. Default: today. The range is at most 366 days.
    #[arg(long, value_name = "DATE")]
    until: Option<String>,
    #[command(flatten)]
    at: Where,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let json = runtime.block_on(async {
        tokio::time::timeout(call_timeout_or(TIMEOUT), answer(action))
            .await
            .context("timed out asking the daemon")?
    })?;
    println!("{json}");
    Ok(())
}

async fn answer(action: Action) -> anyhow::Result<String> {
    Ok(match action {
        Action::Limits { at } => {
            person_only("read what is left of a subscription")?;
            let client = connect(&at.socket()?).await?;
            let limits = client.usage_limits_get().await.map_err(refused)?;
            serde_json::to_string_pretty(&LimitsOut::new(limits, UnixMillis::now()))?
        }
        Action::Tokens(days) => {
            let (usage, asks) = read_days(days).await?;
            serde_json::to_string_pretty(&TokensOut::new(usage, asks))?
        }
        Action::Cost(days) => {
            let (usage, asks) = read_days(days).await?;
            serde_json::to_string_pretty(&CostOut::new(usage, asks))?
        }
    })
}

async fn read_days(days: Days) -> anyhow::Result<(UsageDays, Vec<AccessRequest>)> {
    let client: Client = connect(&days.at.socket()?).await?;
    let usage = client
        .usage_days(days.since, days.until)
        .await
        .map_err(refused)?;
    let consents = client.usage_consent_get().await.map_err(refused)?;
    Ok((usage, access_requests(consents)))
}

/// [`rpc_error`], and for a call an older `otd` does not know, what to do about it.
fn refused(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::Call(call) if call.code() == codes::METHOD_NOT_FOUND => {
            anyhow::anyhow!(refusal_text(&call))
        }
        err => rpc_error(err),
    }
}

/// An agent whose usage history the user has not allowed, so its calls may be missing.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct AccessRequest {
    agent: String,
    history: UsageConsentAnswer,
}

fn access_requests(consents: Vec<UsageConsent>) -> Vec<AccessRequest> {
    consents
        .into_iter()
        .filter(|consent| !consent.history.is_allowed())
        .map(|consent| AccessRequest {
            agent: consent.agent,
            history: consent.history,
        })
        .collect()
}

/// The days a report covers, in every report.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Range {
    since: String,
    until: String,
    time_zone: String,
    last_scanned_at: Option<String>,
}

/// A report's range, totals and days.
fn split(usage: UsageDays) -> (Range, UsageTotals, Vec<ot_client::UsageDay>) {
    let range = Range {
        since: usage.since,
        until: usage.until,
        time_zone: usage.time_zone,
        last_scanned_at: usage.last_scanned_at.map(UnixMillis::to_iso),
    };
    (range, usage.totals, usage.days)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    calls: u64,
    /// Uncached input.
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    /// Part of `output`.
    reasoning: u64,
    /// Everything but `reasoning`, which `output` already has.
    total: u64,
}

impl From<&UsageTotals> for Tokens {
    fn from(totals: &UsageTotals) -> Self {
        Self {
            calls: totals.calls,
            input: totals.input,
            output: totals.output,
            cache_read: totals.cache_read,
            cache_write: totals.cache_write,
            reasoning: totals.reasoning,
            total: totals.processed_tokens(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cost {
    /// `null` when no call has a price.
    cost_usd: Option<f64>,
    calls: u64,
    unpriced_calls: u64,
    approximate_calls: u64,
}

impl From<&UsageTotals> for Cost {
    fn from(totals: &UsageTotals) -> Self {
        Self {
            cost_usd: totals.cost_usd,
            calls: totals.calls,
            unpriced_calls: totals.unpriced_calls,
            approximate_calls: totals.approximate_calls,
        }
    }
}

/// Which model a row is for.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelName {
    agent: String,
    model: String,
    /// The ids counted here because the user mapped them.
    merged_models: Vec<String>,
}

impl ModelName {
    fn of(model: UsageModel) -> Self {
        Self {
            agent: model.provider,
            model: model.key,
            merged_models: model.merged,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Day<T, M> {
    date: String,
    #[serde(flatten)]
    totals: T,
    models: Vec<M>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TokensOut {
    #[serde(flatten)]
    range: Range,
    totals: Tokens,
    days: Vec<Day<Tokens, ModelTokens>>,
    access_requests: Vec<AccessRequest>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelTokens {
    #[serde(flatten)]
    name: ModelName,
    #[serde(flatten)]
    tokens: Tokens,
}

impl TokensOut {
    fn new(usage: UsageDays, access_requests: Vec<AccessRequest>) -> Self {
        let (range, totals, days) = split(usage);
        Self {
            range,
            totals: (&totals).into(),
            days: days
                .into_iter()
                .map(|day| Day {
                    date: day.date,
                    totals: (&day.totals).into(),
                    models: (day.models.into_iter())
                        .map(|model| ModelTokens {
                            tokens: (&model.totals).into(),
                            name: ModelName::of(model),
                        })
                        .collect(),
                })
                .collect(),
            access_requests,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CostOut {
    #[serde(flatten)]
    range: Range,
    totals: Cost,
    days: Vec<Day<Cost, ModelCost>>,
    access_requests: Vec<AccessRequest>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelCost {
    #[serde(flatten)]
    name: ModelName,
    #[serde(flatten)]
    cost: Cost,
    /// Whether any of it is at a price the user set.
    custom_price: bool,
}

impl CostOut {
    fn new(usage: UsageDays, access_requests: Vec<AccessRequest>) -> Self {
        let (range, totals, days) = split(usage);
        Self {
            range,
            totals: (&totals).into(),
            days: days
                .into_iter()
                .map(|day| Day {
                    date: day.date,
                    totals: (&day.totals).into(),
                    models: (day.models.into_iter())
                        .map(|model| ModelCost {
                            cost: (&model.totals).into(),
                            custom_price: model.custom_price,
                            name: ModelName::of(model),
                        })
                        .collect(),
                })
                .collect(),
            access_requests,
        }
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct LimitsOut {
    accounts: Vec<AgentAccount>,
    quota_sources: Vec<QuotaSource>,
    notices: Vec<Notice>,
}

/// An account as an agent's own CLI reported it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentAccount {
    agent: Option<String>,
    account: Option<String>,
    email: Option<String>,
    plan: Option<String>,
    read_at: Option<String>,
    windows: Vec<Window>,
    /// `null` when the agent reports none.
    reset_credits: Option<Credits>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Credits {
    available: u32,
    next_expires_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QuotaSource {
    id: String,
    label: String,
    accounts: Vec<SourceAccount>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceAccount {
    account: Option<String>,
    label: Option<String>,
    /// The agent the source says it is for, when OpenThrottle knows it.
    agent: Option<String>,
    read_at: Option<String>,
    windows: Vec<Window>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    id: String,
    label: String,
    kind: LimitWindowKind,
    duration_minutes: Option<u32>,
    /// `null` once the window started again after it was read.
    percent_left: Option<f64>,
    resets_at: Option<String>,
    reset_since_read: bool,
}

impl Window {
    fn of(window: LimitWindow, now: UnixMillis) -> Self {
        let reset_since_read = window.resets_at.is_some_and(|at| at <= now);
        // To a hundredth, so 100 - 64.7 is not 35.299999999999997.
        let left = ((100.0 - window.used_percent).clamp(0.0, 100.0) * 100.0).round() / 100.0;
        Self {
            id: window.id,
            label: window.label,
            kind: window.kind,
            duration_minutes: window.duration_minutes,
            percent_left: (!reset_since_read).then_some(left),
            resets_at: window.resets_at.map(UnixMillis::to_iso),
            reset_since_read,
        }
    }
}

/// Why a reading is missing or old.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Notice {
    kind: &'static str,
    agent: Option<String>,
    /// The name of an HTTP quota source.
    source: Option<String>,
    account: Option<String>,
    /// When a failed try was.
    at: Option<String>,
    message: String,
}

/// What `gap` says, or `None` for an agent that has no limits to report, which is no failure.
fn gap_notice(gap: LimitsGap) -> Option<(&'static str, Option<UnixMillis>, String)> {
    Some(match gap {
        LimitsGap::NotReported => return None,
        LimitsGap::NotAllowed => (
            "notAllowed",
            None,
            "Reading its limits is not allowed. Allow it in the app, under Usage › Limits."
                .to_owned(),
        ),
        LimitsGap::NotInstalled => ("notInstalled", None, "It is not installed.".to_owned()),
        LimitsGap::NotSignedIn => ("notSignedIn", None, "It is not signed in.".to_owned()),
        LimitsGap::ApiKey => (
            "apiKey",
            None,
            "It uses an API key, which has no subscription limits.".to_owned(),
        ),
        LimitsGap::Failed { at, message } => ("failed", Some(at), message),
    })
}

impl LimitsOut {
    fn new(limits: UsageLimits, now: UnixMillis) -> Self {
        let mut out = Self::default();
        let any_read = limits.accounts.iter().any(|entry| entry.read_at.is_some());
        if !any_read {
            out.notices.push(Notice {
                kind: "notRead",
                agent: None,
                source: None,
                account: None,
                at: None,
                message: "No limits were read yet. Open Usage › Limits in the app to read them."
                    .to_owned(),
            });
        }
        for entry in limits.accounts {
            out.add(entry, any_read, now);
        }
        out
    }

    fn add(&mut self, entry: AccountLimits, any_read: bool, now: UnixMillis) {
        let notice = match entry.gap {
            Some(gap) => gap_notice(gap),
            None if entry.read_at.is_none() && any_read => Some((
                "notRead",
                None,
                "It was not read yet. Open Usage › Limits in the app to read it.".to_owned(),
            )),
            None => None,
        };
        if let Some((kind, at, message)) = notice {
            self.notices.push(Notice {
                kind,
                agent: entry.provider.clone(),
                source: entry.source.as_ref().map(|source| source.label.clone()),
                account: entry.account.clone(),
                at: at.map(UnixMillis::to_iso),
                message,
            });
        }
        let read_at = entry.read_at.map(UnixMillis::to_iso);
        let windows = (entry.windows.into_iter())
            .map(|window| Window::of(window, now))
            .collect();
        let Some(source) = entry.source else {
            // Without an account the entry was only about the agent.
            if entry.account.is_some() {
                self.accounts.push(AgentAccount {
                    agent: entry.provider,
                    account: entry.account,
                    email: entry.email,
                    plan: entry.plan,
                    read_at,
                    windows,
                    reset_credits: entry.reset_credits.map(|credits| Credits {
                        available: credits.available,
                        next_expires_at: credits.next_expires_at.map(UnixMillis::to_iso),
                    }),
                });
            }
            return;
        };
        let id = source.id.to_string();
        let at = match self.quota_sources.iter().position(|known| known.id == id) {
            Some(at) => at,
            None => {
                self.quota_sources.push(QuotaSource {
                    id,
                    label: source.label,
                    accounts: Vec::new(),
                });
                self.quota_sources.len() - 1
            }
        };
        // A source with no accounts has one entry, without a label, for itself.
        if (entry.account.is_some() || entry.label.is_some())
            && let Some(source) = self.quota_sources.get_mut(at)
        {
            source.accounts.push(SourceAccount {
                account: entry.account,
                label: entry.label,
                agent: entry.provider,
                read_at,
                windows,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ResetCredits, UsageSourceId, UsageSourceRef};
    use serde_json::json;

    use super::*;

    const NOW: UnixMillis = UnixMillis(1_000_000);

    fn window(used: f64, resets_at: i64) -> LimitWindow {
        LimitWindow {
            id: "seven_day".to_owned(),
            label: "Weekly".to_owned(),
            kind: LimitWindowKind::Weekly,
            duration_minutes: Some(10_080),
            used_percent: used,
            resets_at: Some(UnixMillis(resets_at)),
        }
    }

    fn out(accounts: Vec<AccountLimits>) -> anyhow::Result<serde_json::Value> {
        let limits = UsageLimits {
            accounts,
            reading: Vec::new(),
        };
        Ok(serde_json::to_value(LimitsOut::new(limits, NOW))?)
    }

    #[test]
    fn an_account_has_what_is_left_and_a_failure_is_a_notice_beside_it() -> anyhow::Result<()> {
        let got = out(vec![
            AccountLimits {
                provider: Some("codex".to_owned()),
                account: Some("a1".to_owned()),
                read_at: Some(UnixMillis(0)),
                windows: vec![window(64.7, 2_000_000), window(90.0, 1_000_000)],
                reset_credits: Some(ResetCredits {
                    available: 2,
                    next_expires_at: None,
                }),
                gap: Some(LimitsGap::Failed {
                    at: UnixMillis(5),
                    message: "Codex did not answer.".to_owned(),
                }),
                ..AccountLimits::default()
            },
            AccountLimits::of_agent("claude", None),
            AccountLimits::of_agent("cline", Some(LimitsGap::NotReported)),
        ])?;
        let account = &got["accounts"][0];
        assert_eq!(got["accounts"].as_array().map(Vec::len), Some(1));
        assert_eq!(account["resetCredits"]["available"], json!(2));
        assert_eq!(account["readAt"], json!("1970-01-01T00:00:00.000Z"));
        assert_eq!(account["windows"][0]["percentLeft"], json!(35.3));
        assert_eq!(account["windows"][0]["resetSinceRead"], json!(false));
        assert_eq!(account["windows"][1]["percentLeft"], json!(null));
        assert_eq!(account["windows"][1]["resetSinceRead"], json!(true));
        let notices = got["notices"].as_array().cloned().unwrap_or_default();
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert_eq!(notices[0]["kind"], json!("failed"));
        assert_eq!(notices[0]["account"], json!("a1"));
        assert_eq!(notices[0]["message"], json!("Codex did not answer."));
        assert_eq!(notices[1]["kind"], json!("notRead"));
        assert_eq!(notices[1]["agent"], json!("claude"));
        Ok(())
    }

    #[test]
    fn a_sources_accounts_are_under_it() -> anyhow::Result<()> {
        let source = |label: &str| {
            Some(UsageSourceRef {
                id: UsageSourceId::new_v7(),
                label: label.to_owned(),
                endpoint: String::new(),
            })
        };
        let hub = source("Hub");
        let account = |id: &str| AccountLimits {
            source: hub.clone(),
            account: Some(id.to_owned()),
            label: Some(id.to_owned()),
            read_at: Some(UnixMillis(0)),
            windows: vec![window(0.0, 2_000_000)],
            ..AccountLimits::default()
        };
        let got = out(vec![
            account("one"),
            account("two"),
            AccountLimits {
                source: source("Down"),
                gap: Some(LimitsGap::Failed {
                    at: UnixMillis(5),
                    message: "The source answered with status 500.".to_owned(),
                }),
                ..AccountLimits::default()
            },
        ])?;
        assert_eq!(got["accounts"], json!([]));
        let sources = &got["quotaSources"];
        assert_eq!(sources[0]["accounts"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            sources[0]["accounts"][0]["windows"][0]["percentLeft"],
            json!(100.0)
        );
        assert_eq!(sources[1]["accounts"], json!([]));
        assert_eq!(got["notices"][0]["source"], json!("Down"));
        Ok(())
    }

    #[test]
    fn with_nothing_read_a_notice_says_where_to_read_it() -> anyhow::Result<()> {
        let got = out(vec![
            AccountLimits::of_agent("claude", Some(LimitsGap::NotAllowed)),
            AccountLimits::of_agent("codex", None),
        ])?;
        let notices = got["notices"].as_array().cloned().unwrap_or_default();
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0]["message"].to_string().contains("Usage › Limits"));
        assert_eq!(notices[1]["kind"], json!("notAllowed"));
        Ok(())
    }
}
