//! How much of a subscription is left, asked of the agent's own CLI (plan 01a2d21c). No model turn is
//! spent and no token is read: each CLI uses its own login, in the environment the login probes get.
//!
//! An answer holds far more than limits (Claude's has session ids and what the user worked on), so the
//! structs here name only the fields that are kept, and an answer is never logged. The reason given
//! for a failure is ours for the same cause: a CLI's error text may quote its account.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use ot_api::domain::{
    AgentAccount, AgentAccountIdentity, CredentialKind, LimitWindow, LimitWindowKind, LimitsGap,
    LimitsReading, ResetCredits, UnattributedReason, UnixMillis, clamp_percent,
};
use serde::Deserialize;

use super::{Host, account, codex_handshake, run_env};
use crate::AgentDriver;

/// How a driver's CLI is asked for its limits. One with no way to is [`LimitsSource::Unsupported`]
/// (the default of [`AgentDriver::limits_source`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LimitsSource {
    #[default]
    Unsupported,
    /// The `get_usage` control request of `claude -p`'s stream-json input.
    ClaudeUsage,
    /// `account/rateLimits/read` of `codex app-server`.
    CodexRateLimits,
}

/// What came of asking.
#[derive(Clone, Debug, PartialEq)]
pub enum LimitsAnswer {
    /// The CLI was not asked for limits, and why.
    NotAsked(LimitsGap),
    Read {
        account: AgentAccountIdentity,
        reading: LimitsReading,
    },
    /// It was asked, or its login could not be told (`account` is then `None`). `message` is for
    /// people.
    Failed {
        account: Option<AgentAccountIdentity>,
        message: String,
    },
}

/// The id of the one request whose answer is waited for.
macro_rules! request_id {
    () => {
        "ot-limits"
    };
}

/// One exchange with a CLI.
struct Ask {
    args: &'static [&'static str],
    input: &'static str,
    /// Claude took 18.2 s once and 1.7 s another time; Codex under a second.
    timeout: Duration,
    parse: fn(&str) -> Result<LimitsReading, Refusal>,
}

/// Why an answer holds no reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    /// The CLI answered with an error.
    Refused,
    /// It is not in a shape known here.
    Unreadable,
}

const CLAUDE: Ask = Ask {
    args: &[
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--setting-sources",
        "",
        "--strict-mcp-config",
        "--no-session-persistence",
    ],
    input: concat!(
        r#"{"type":"control_request","request_id":"ot-initialize","request":{"subtype":"initialize"}}"#,
        "\n",
        r#"{"type":"control_request","request_id":""#,
        request_id!(),
        r#"","request":{"subtype":"get_usage"}}"#,
        "\n",
    ),
    timeout: Duration::from_secs(60),
    parse: claude_reading,
};

const CODEX: Ask = Ask {
    args: &["app-server"],
    input: concat!(
        codex_handshake!(),
        r#"{"method":"account/rateLimits/read","id":""#,
        request_id!(),
        r#"","params":null}"#,
        "\n",
    ),
    timeout: Duration::from_secs(20),
    parse: codex_reading,
};

/// Ask `driver`'s CLI, which is at `path` (`None` when it is not installed), what is left of the
/// account it is signed in to. The login is probed first, and an API key is not asked about.
pub async fn read<H: Host>(
    host: &H,
    driver: &dyn AgentDriver,
    path: Option<&Path>,
) -> LimitsAnswer {
    let ask = match driver.limits_source() {
        LimitsSource::Unsupported => return LimitsAnswer::NotAsked(LimitsGap::NotReported),
        LimitsSource::ClaudeUsage => CLAUDE,
        LimitsSource::CodexRateLimits => CODEX,
    };
    let Some(path) = path else {
        return LimitsAnswer::NotAsked(LimitsGap::NotInstalled);
    };
    let env: Vec<(OsString, OsString)> = run_env(host, driver);
    let name = driver.capabilities().name;
    let identity = match account(host, driver, Some(path), &env).await {
        AgentAccount::Identified(identity) => identity,
        AgentAccount::Unattributed {
            reason: UnattributedReason::NotLoggedIn,
        } => return LimitsAnswer::NotAsked(LimitsGap::NotSignedIn),
        AgentAccount::Unattributed { .. } => {
            return LimitsAnswer::Failed {
                account: None,
                message: format!("Could not tell which account {name} is signed in to."),
            };
        }
    };
    if identity.credential_kind == CredentialKind::ApiKey {
        return LimitsAnswer::NotAsked(LimitsGap::ApiKey);
    }
    let reply = host
        .converse(path, ask.args, &env, ask.input, request_id!(), ask.timeout)
        .await;
    let message = match reply.as_deref().map(ask.parse) {
        Some(Ok(reading)) => {
            return LimitsAnswer::Read {
                account: identity,
                reading,
            };
        }
        None => format!("{name} did not answer when asked for its limits."),
        Some(Err(Refusal::Refused)) => {
            format!("{name} could not report its limits. Updating it or signing in again may help.")
        }
        Some(Err(Refusal::Unreadable)) => {
            format!("{name} answered in a form OpenThrottle does not know.")
        }
    };
    LimitsAnswer::Failed {
        account: Some(identity),
        message,
    }
}

const HOUR: u32 = 60;
const DAY: u32 = 24 * HOUR;
const WEEK: u32 = 7 * DAY;

/// Whether `minutes` is about `length`: Codex has reported windows a minute short.
fn about(minutes: u32, length: u32) -> bool {
    minutes.abs_diff(length) <= length / 50
}

/// What a window of `minutes` is, and what people call it.
fn by_length(minutes: Option<u32>) -> (LimitWindowKind, String) {
    let Some(minutes) = minutes else {
        return (LimitWindowKind::Other, "Limit".to_owned());
    };
    if about(minutes, WEEK) {
        return (LimitWindowKind::Weekly, "Weekly".to_owned());
    }
    // 28 to 31 days.
    if (28 * DAY - HOUR..=31 * DAY + HOUR).contains(&minutes) {
        return (LimitWindowKind::Monthly, "Monthly".to_owned());
    }
    let rounded = |unit: u32| minutes.saturating_add(unit / 2) / unit;
    if minutes < HOUR - 1 {
        (LimitWindowKind::Session, format!("{minutes}-minute"))
    } else if minutes < DAY - HOUR / 2 {
        (LimitWindowKind::Session, format!("{}-hour", rounded(HOUR)))
    } else if about(minutes, DAY) {
        (LimitWindowKind::Other, "Daily".to_owned())
    } else {
        (LimitWindowKind::Other, format!("{}-day", rounded(DAY)))
    }
}

fn text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Claude's answer: `{"type":"control_response","response":{"subtype":"success","response":{…}}}`.
/// Its `session` and `behaviors` are not named here, so they are skipped unread.
#[derive(Debug, Deserialize)]
struct ClaudeReply {
    response: ClaudeResponse,
}

#[derive(Debug, Deserialize)]
struct ClaudeResponse {
    subtype: String,
    response: Option<ClaudeUsage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeUsage {
    subscription_type: Option<String>,
    rate_limits: Option<ClaudeLimits>,
}

#[derive(Debug, Deserialize)]
struct ClaudeLimits {
    five_hour: Option<ClaudeWindow>,
    seven_day: Option<ClaudeWindow>,
    model_scoped: Option<Vec<ClaudeWindow>>,
    extra_usage: Option<ClaudeExtraUsage>,
}

#[derive(Debug, Deserialize)]
struct ClaudeWindow {
    /// The model, on a `model_scoped` window.
    display_name: Option<String>,
    utilization: Option<f64>,
    resets_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ClaudeExtraUsage {
    #[serde(default)]
    is_enabled: bool,
    utilization: Option<f64>,
}

impl ClaudeWindow {
    fn window(
        self,
        id: String,
        label: String,
        kind: LimitWindowKind,
        duration_minutes: Option<u32>,
    ) -> Option<LimitWindow> {
        Some(LimitWindow {
            id,
            label,
            kind,
            duration_minutes,
            used_percent: clamp_percent(self.utilization?)?,
            resets_at: self
                .resets_at
                .and_then(|at| at.parse::<jiff::Timestamp>().ok())
                .map(|at| UnixMillis(at.as_millisecond())),
        })
    }
}

fn claude_reading(line: &str) -> Result<LimitsReading, Refusal> {
    let reply: ClaudeReply = serde_json::from_str(line).map_err(|_| Refusal::Unreadable)?;
    if reply.response.subtype != "success" {
        return Err(Refusal::Refused);
    }
    let usage = reply.response.response.ok_or(Refusal::Unreadable)?;
    // The CLI answers without them when it could not fetch them.
    let limits = usage.rate_limits.ok_or(Refusal::Refused)?;
    let mut windows = Vec::new();
    for (id, minutes, window) in [
        ("five_hour", 5 * HOUR, limits.five_hour),
        ("seven_day", WEEK, limits.seven_day),
    ] {
        let (kind, label) = by_length(Some(minutes));
        windows.extend(
            window.and_then(|window| window.window(id.to_owned(), label, kind, Some(minutes))),
        );
    }
    for mut window in limits.model_scoped.unwrap_or_default() {
        let Some(model) = text(window.display_name.take()) else {
            continue;
        };
        // Claude Code shows these as the current week's; the answer has no length for them.
        windows.extend(window.window(
            format!("model:{}", model.to_lowercase()),
            format!("Weekly ({model})"),
            LimitWindowKind::Weekly,
            None,
        ));
    }
    if let Some(extra) = limits.extra_usage.filter(|extra| extra.is_enabled)
        && let Some(used_percent) = extra.utilization.and_then(clamp_percent)
    {
        windows.push(LimitWindow {
            id: "extra_usage".to_owned(),
            label: "Extra usage".to_owned(),
            // Its cap is a `monthly_limit`.
            kind: LimitWindowKind::Monthly,
            duration_minutes: None,
            used_percent,
            resets_at: None,
        });
    }
    Ok(LimitsReading {
        plan: text(usage.subscription_type),
        windows,
        reset_credits: None,
    })
}

/// Codex's answer: `{"id":"ot-limits","result":{…}}`, or `error` in place of `result`.
#[derive(Debug, Deserialize)]
struct CodexReply {
    result: Option<CodexResult>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexResult {
    /// One limit, as older servers answer; [`Self::rate_limits_by_limit_id`] has every one.
    rate_limits: Option<CodexLimit>,
    rate_limits_by_limit_id: Option<BTreeMap<String, CodexLimit>>,
    rate_limit_reset_credits: Option<CodexResetCredits>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexLimit {
    limit_id: Option<String>,
    limit_name: Option<String>,
    primary: Option<CodexWindow>,
    secondary: Option<CodexWindow>,
    plan_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexWindow {
    used_percent: f64,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexResetCredits {
    available_count: i64,
    credits: Option<Vec<CodexResetCredit>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexResetCredit {
    status: Option<String>,
    expires_at: Option<i64>,
}

/// The limit every login has.
const CODEX_MAIN_LIMIT: &str = "codex";

fn from_seconds(seconds: i64) -> Option<UnixMillis> {
    seconds.checked_mul(1000).map(UnixMillis)
}

impl CodexLimit {
    /// Its windows, shortest first. Which one is primary says nothing about its length.
    fn windows(self, limit_id: &str) -> Vec<LimitWindow> {
        let name = text(self.limit_name)
            .or_else(|| (limit_id != CODEX_MAIN_LIMIT).then(|| limit_id.to_owned()));
        let mut windows: Vec<LimitWindow> = [self.primary, self.secondary]
            .into_iter()
            .flatten()
            .filter_map(|window| {
                let minutes = window
                    .window_duration_mins
                    .and_then(|minutes| u32::try_from(minutes).ok())
                    .filter(|minutes| *minutes > 0);
                let (kind, length) = by_length(minutes);
                Some(LimitWindow {
                    id: minutes.map_or_else(
                        || limit_id.to_owned(),
                        |minutes| format!("{limit_id}:{minutes}"),
                    ),
                    label: match &name {
                        Some(name) => format!("{length} ({name})"),
                        None => length,
                    },
                    kind,
                    duration_minutes: minutes,
                    used_percent: clamp_percent(window.used_percent)?,
                    resets_at: window.resets_at.and_then(from_seconds),
                })
            })
            .collect();
        windows.sort_by_key(|window| window.duration_minutes.unwrap_or(u32::MAX));
        windows
    }
}

fn codex_reading(line: &str) -> Result<LimitsReading, Refusal> {
    let reply: CodexReply = serde_json::from_str(line).map_err(|_| Refusal::Unreadable)?;
    let result = reply.result.ok_or(Refusal::Refused)?;
    let mut limits: Vec<(String, CodexLimit)> = result
        .rate_limits_by_limit_id
        .unwrap_or_default()
        .into_iter()
        .collect();
    if limits.is_empty() {
        let limit = result.rate_limits.ok_or(Refusal::Unreadable)?;
        let id = text(limit.limit_id.clone()).unwrap_or_else(|| CODEX_MAIN_LIMIT.to_owned());
        limits.push((id, limit));
    }
    // The main one first, the others by id.
    limits.sort_by_key(|(id, _)| id != CODEX_MAIN_LIMIT);
    let plan = limits
        .iter()
        .find_map(|(_, limit)| text(limit.plan_type.clone()))
        .filter(|plan| plan != "unknown");
    Ok(LimitsReading {
        plan,
        windows: limits
            .into_iter()
            .flat_map(|(id, limit)| limit.windows(&id))
            .collect(),
        reset_credits: result.rate_limit_reset_credits.map(|banked| ResetCredits {
            available: u32::try_from(banked.available_count.max(0)).unwrap_or(u32::MAX),
            next_expires_at: banked
                .credits
                .unwrap_or_default()
                .into_iter()
                .filter(|credit| credit.status.as_deref().is_none_or(|s| s == "available"))
                .filter_map(|credit| credit.expires_at)
                .min()
                .and_then(from_seconds),
        }),
    })
}

#[cfg(test)]
mod tests;
