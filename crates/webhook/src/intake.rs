//! The decisions between a delivery arriving and a run starting (W9), as pure functions.
//!
//! [`screen`] is everything that needs only the delivery and the automation's settings: the
//! signature, the JSON body and the filter. [`admit`] is what needs the automation's history, which
//! the caller reads from the store and passes as [`Facts`]: a duplicate key, the coalescing
//! window, the rate caps and an open run. Each returns the one [`DeliveryOutcome`] a refused
//! delivery gets, with the reason the deliveries view shows; only a delivery both let through is
//! `accepted`.

use ot_domain::{
    DeliveryOutcome, WebhookCondition, WebhookConfig, WebhookKeyPath, WebhookOperator,
    WebhookPreset, WebhookSource,
};
use serde_json::Value;

use crate::render::{header_value, payload_value};
use crate::verify::{VerifyError, signed_digest, verify};

/// How long a dedupe key is remembered (W9).
pub const DEDUPE_MEMORY_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const MINUTE_MILLIS: i64 = 60 * 1000;
pub const HOUR_MILLIS: i64 = 60 * MINUTE_MILLIS;

/// A refused delivery: its outcome and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub outcome: DeliveryOutcome,
    pub reason: String,
}

fn refuse(outcome: DeliveryOutcome, reason: impl Into<String>) -> Refusal {
    Refusal {
        outcome,
        reason: reason.into(),
    }
}

/// How long the relay holds a delivery (W4). One pulled after that is `expired`.
pub const RELAY_HOLD_MILLIS: i64 = 24 * HOUR_MILLIS;

/// A delivery the relay refused or held too long, which has nothing left to check: `status` is the
/// relay's word for it (`tooLarge`, `rateLimited`, anything else is accepted), and a delivery
/// received more than [`RELAY_HOLD_MILLIS`] before `now_ms` is `expired`.
#[must_use]
pub fn relay_refusal(status: &str, received_at_ms: i64, now_ms: i64) -> Option<Refusal> {
    match status {
        "tooLarge" => Some(refuse(
            DeliveryOutcome::TooLarge,
            "over the relay's 1 MiB body limit",
        )),
        "rateLimited" => Some(refuse(
            DeliveryOutcome::RateLimited,
            "over the relay's rate cap for this URL",
        )),
        _ if now_ms.saturating_sub(received_at_ms) > RELAY_HOLD_MILLIS => Some(refuse(
            DeliveryOutcome::Expired,
            "held longer than the relay keeps a delivery",
        )),
        _ => None,
    }
}

/// What [`screen`] learned from a delivery that passed.
#[derive(Clone, Debug, PartialEq)]
pub struct Screened {
    pub payload: Value,
    /// The value of the automation's dedupe key, when it has one and the delivery carries it. A
    /// `generic` delivery without one is keyed by what it signed, so a replay is a duplicate.
    pub key: Option<String>,
}

/// The dedupe key in force: the automation's own, or for `github` the `X-GitHub-Delivery` header.
#[must_use]
pub fn effective_dedupe_key(config: &WebhookConfig) -> Option<WebhookKeyPath> {
    config.dedupe_key.clone().or_else(|| {
        (config.preset == WebhookPreset::Github).then(|| WebhookKeyPath {
            source: WebhookSource::Header,
            path: "x-github-delivery".to_owned(),
        })
    })
}

fn read(
    source: WebhookSource,
    path: &str,
    headers: &[(String, String)],
    payload: &Value,
) -> Option<String> {
    match source {
        WebhookSource::Header => header_value(headers, path).map(str::to_owned),
        WebhookSource::Body => payload_value(payload, path),
    }
}

/// Whether one condition holds. No regex: `equals` and `contains` compare text exactly.
#[must_use]
pub fn condition_holds(
    condition: &WebhookCondition,
    headers: &[(String, String)],
    payload: &Value,
) -> bool {
    let found = read(condition.source, &condition.path, headers, payload);
    let wanted = condition.value.as_deref().unwrap_or_default();
    match (condition.operator, found) {
        (WebhookOperator::Exists, found) => found.is_some(),
        (WebhookOperator::Equals, Some(found)) => found == wanted,
        (WebhookOperator::Contains, Some(found)) => found.contains(wanted),
        (_, None) => false,
    }
}

/// The signature, the JSON body and the filter, in that order. `received_secs` is when the relay
/// took the request, so a delivery held while otd was off is judged by the time it was sent.
///
/// # Errors
/// The [`Refusal`] a failing step gives: `badSignature`, `staleTimestamp`, `invalidJson` or
/// `filtered`.
pub fn screen(
    config: &WebhookConfig,
    secret: &[u8],
    headers: &[(String, String)],
    body: &[u8],
    received_secs: i64,
) -> Result<Screened, Refusal> {
    verify(
        config.preset,
        secret,
        headers,
        body,
        received_secs,
        config.timestamp_tolerance_secs,
    )
    .map_err(|err| match err {
        VerifyError::BadSignature => refuse(
            DeliveryOutcome::BadSignature,
            "the signature is missing or does not match the secret",
        ),
        VerifyError::StaleTimestamp => refuse(
            DeliveryOutcome::StaleTimestamp,
            format!(
                "the signed timestamp is more than {} seconds from when it arrived",
                config.timestamp_tolerance_secs
            ),
        ),
    })?;
    let payload: Value = serde_json::from_slice(body).map_err(|err| {
        refuse(
            DeliveryOutcome::InvalidJson,
            format!("the body is not JSON: {err}"),
        )
    })?;
    for condition in &config.conditions {
        if !condition_holds(condition, headers, &payload) {
            return Err(refuse(
                DeliveryOutcome::Filtered,
                format!(
                    "the {} {} {} condition did not hold",
                    condition.source, condition.path, condition.operator
                ),
            ));
        }
    }
    let key = effective_dedupe_key(config)
        .and_then(|key| read(key.source, &key.path, headers, &payload))
        .or_else(|| {
            (config.preset == WebhookPreset::Generic)
                .then(|| signed_digest(headers, body))
                .flatten()
        });
    Ok(Screened { payload, key })
}

/// What the store knows about the automation at the moment a delivery is judged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// An accepted delivery carried this key within the last 7 days.
    pub key_seen: bool,
    /// Accepted deliveries in the minute before this one, and in the hour.
    pub accepted_last_minute: u32,
    pub accepted_last_hour: u32,
    /// When the last accepted delivery arrived (unix ms).
    pub last_accepted_at: Option<i64>,
    /// Why the automation cannot start a run now: its previous run is still going.
    pub overlap: Option<String>,
}

/// Duplicate, coalesced, rate-limited and overlapping, in that order.
///
/// # Errors
/// The [`Refusal`] of the first rule that holds.
pub fn admit(
    config: &WebhookConfig,
    screened: &Screened,
    facts: &Facts,
    received_at_ms: i64,
) -> Result<(), Refusal> {
    if facts.key_seen && screened.key.is_some() {
        return Err(refuse(
            DeliveryOutcome::Duplicate,
            "a delivery with the same key or signature already ran in the last 7 days",
        ));
    }
    if config.coalesce_window_secs > 0
        && let Some(last) = facts.last_accepted_at
        && received_at_ms.saturating_sub(last) < i64::from(config.coalesce_window_secs) * 1000
    {
        return Err(refuse(
            DeliveryOutcome::Coalesced,
            format!(
                "folded into the delivery that started a run within the last {} seconds",
                config.coalesce_window_secs
            ),
        ));
    }
    if facts.accepted_last_minute >= config.rate_per_minute {
        return Err(refuse(
            DeliveryOutcome::RateLimited,
            format!("over {} runs a minute", config.rate_per_minute),
        ));
    }
    if facts.accepted_last_hour >= config.rate_per_hour {
        return Err(refuse(
            DeliveryOutcome::RateLimited,
            format!("over {} runs an hour", config.rate_per_hour),
        ));
    }
    if let Some(reason) = &facts.overlap {
        return Err(refuse(DeliveryOutcome::Overlapping, reason.clone()));
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use crate::verify::sign_generic;

    const SECRET: &[u8] = b"s3cret";
    const NOW: i64 = 1_800_000_000;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn signed(body: &str, at: i64) -> Vec<(String, String)> {
        h(&[
            ("X-OT-Timestamp", &at.to_string()),
            ("X-OT-Signature", &sign_generic(SECRET, at, body.as_bytes())),
        ])
    }

    fn outcome<T: std::fmt::Debug>(result: Result<T, Refusal>) -> DeliveryOutcome {
        result.expect_err("refused").outcome
    }

    fn pass() -> Screened {
        Screened {
            payload: Value::Null,
            key: None,
        }
    }

    #[test]
    fn a_good_delivery_passes_screening() {
        let body = r#"{"ref":"main"}"#;
        let config = WebhookConfig::default();
        let screened =
            screen(&config, SECRET, &signed(body, NOW), body.as_bytes(), NOW).expect("passes");
        assert_eq!(screened.payload["ref"], "main");
        assert!(admit(&config, &screened, &Facts::default(), NOW * 1000).is_ok());
    }

    #[test]
    fn bad_signature() {
        let body = "{}";
        let mut headers = signed(body, NOW);
        headers[1].1 = "sha256=00".to_owned();
        let config = WebhookConfig::default();
        assert_eq!(
            outcome(screen(&config, SECRET, &headers, body.as_bytes(), NOW)),
            DeliveryOutcome::BadSignature
        );
    }

    #[test]
    fn stale_timestamp() {
        let body = "{}";
        let config = WebhookConfig::default();
        let headers = signed(body, NOW - 301);
        assert_eq!(
            outcome(screen(&config, SECRET, &headers, body.as_bytes(), NOW)),
            DeliveryOutcome::StaleTimestamp
        );
    }

    #[test]
    fn invalid_json() {
        let body = "not json";
        let config = WebhookConfig::default();
        assert_eq!(
            outcome(screen(
                &config,
                SECRET,
                &signed(body, NOW),
                body.as_bytes(),
                NOW
            )),
            DeliveryOutcome::InvalidJson
        );
    }

    fn condition(
        source: WebhookSource,
        path: &str,
        op: WebhookOperator,
        value: Option<&str>,
    ) -> WebhookCondition {
        WebhookCondition {
            source,
            path: path.to_owned(),
            operator: op,
            value: value.map(str::to_owned),
        }
    }

    #[test]
    fn filtered() {
        let body = r#"{"action":"closed","pull":{"labels":["a"]}}"#;
        let mut config = WebhookConfig::default();
        config.conditions = vec![condition(
            WebhookSource::Body,
            "action",
            WebhookOperator::Equals,
            Some("opened"),
        )];
        assert_eq!(
            outcome(screen(
                &config,
                SECRET,
                &signed(body, NOW),
                body.as_bytes(),
                NOW
            )),
            DeliveryOutcome::Filtered
        );
    }

    #[test]
    fn every_condition_must_hold_and_each_operator_reads_headers_and_paths() {
        let body = r#"{"action":"opened","pull":{"title":"fix the build","n":[7]}}"#;
        let mut headers = signed(body, NOW);
        headers.push(("X-Event".to_owned(), "pull_request".to_owned()));
        let mut config = WebhookConfig::default();
        config.conditions = vec![
            condition(
                WebhookSource::Header,
                "x-event",
                WebhookOperator::Equals,
                Some("pull_request"),
            ),
            condition(
                WebhookSource::Body,
                "pull.title",
                WebhookOperator::Contains,
                Some("build"),
            ),
            condition(
                WebhookSource::Body,
                "pull.n.0",
                WebhookOperator::Exists,
                None,
            ),
        ];
        assert!(screen(&config, SECRET, &headers, body.as_bytes(), NOW).is_ok());
        config.conditions.push(condition(
            WebhookSource::Body,
            "pull.missing",
            WebhookOperator::Exists,
            None,
        ));
        assert_eq!(
            outcome(screen(&config, SECRET, &headers, body.as_bytes(), NOW)),
            DeliveryOutcome::Filtered
        );
    }

    #[test]
    fn duplicate() {
        let config = WebhookConfig::default();
        let screened = Screened {
            payload: Value::Null,
            key: Some("abc".to_owned()),
        };
        let facts = Facts {
            key_seen: true,
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&config, &screened, &facts, NOW)),
            DeliveryOutcome::Duplicate
        );
        // A delivery with no key is never a duplicate.
        assert!(admit(&config, &pass(), &facts, NOW).is_ok());
    }

    #[test]
    fn a_replayed_generic_delivery_has_the_same_key_however_it_is_spelled() {
        let body = br#"{"a":1}"#;
        let config = WebhookConfig::default();
        let signature = crate::verify::sign_generic(SECRET, NOW, body);
        let key = |signature: &str, at: i64| {
            let at = at.to_string();
            let headers = h(&[("x-ot-timestamp", &at), ("x-ot-signature", signature)]);
            screen(&config, SECRET, &headers, body, NOW)
                .expect("passes")
                .key
        };
        let first = key(&signature, NOW);
        assert!(first.is_some());
        let upper = format!("sha256={}", signature[7..].to_ascii_uppercase());
        assert_eq!(key(&upper, NOW), first);
        // Signed again a second later, it is a new delivery.
        let later = crate::verify::sign_generic(SECRET, NOW + 1, body);
        assert_ne!(key(&later, NOW + 1), first);
    }

    #[test]
    fn a_github_redelivery_is_a_duplicate_by_its_delivery_header() {
        let body = r#"{"zen":"hi"}"#;
        let config = WebhookConfig {
            preset: WebhookPreset::Github,
            ..WebhookConfig::default()
        };
        let sig = format!(
            "sha256={}",
            crate::verify::hmac_sha256(SECRET, body.as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let headers = h(&[
            ("X-Hub-Signature-256", &sig),
            ("X-GitHub-Delivery", "guid-1"),
        ]);
        let screened = screen(&config, SECRET, &headers, body.as_bytes(), NOW).expect("passes");
        assert_eq!(screened.key.as_deref(), Some("guid-1"));
        let seen = Facts {
            key_seen: true,
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&config, &screened, &seen, NOW)),
            DeliveryOutcome::Duplicate
        );
    }

    #[test]
    fn coalesced_inside_the_window_and_not_after_it() {
        let config = WebhookConfig {
            coalesce_window_secs: 30,
            ..WebhookConfig::default()
        };
        let facts = Facts {
            last_accepted_at: Some(1_000_000),
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&config, &pass(), &facts, 1_000_000 + 29_999)),
            DeliveryOutcome::Coalesced
        );
        assert!(admit(&config, &pass(), &facts, 1_000_000 + 30_000).is_ok());
        // Off by default.
        assert!(admit(&WebhookConfig::default(), &pass(), &facts, 1_000_001).is_ok());
    }

    #[test]
    fn rate_limited_by_the_minute_and_by_the_hour() {
        let config = WebhookConfig::default();
        let minute = Facts {
            accepted_last_minute: 10,
            accepted_last_hour: 10,
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&config, &pass(), &minute, NOW)),
            DeliveryOutcome::RateLimited
        );
        let hour = Facts {
            accepted_last_minute: 9,
            accepted_last_hour: 100,
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&config, &pass(), &hour, NOW)),
            DeliveryOutcome::RateLimited
        );
        let fine = Facts {
            accepted_last_minute: 9,
            accepted_last_hour: 99,
            ..Facts::default()
        };
        assert!(admit(&config, &pass(), &fine, NOW).is_ok());
    }

    #[test]
    fn too_large_and_relay_rate_limited() {
        let large = relay_refusal("tooLarge", NOW, NOW).expect("refused");
        assert_eq!(large.outcome, DeliveryOutcome::TooLarge);
        let limited = relay_refusal("rateLimited", NOW, NOW).expect("refused");
        assert_eq!(limited.outcome, DeliveryOutcome::RateLimited);
        assert_eq!(relay_refusal("accepted", NOW, NOW), None);
    }

    #[test]
    fn expired_after_the_relay_hold() {
        assert_eq!(relay_refusal("accepted", 0, RELAY_HOLD_MILLIS), None);
        let refused = relay_refusal("accepted", 0, RELAY_HOLD_MILLIS + 1).expect("expired");
        assert_eq!(refused.outcome, DeliveryOutcome::Expired);
    }

    #[test]
    fn overlapping() {
        let facts = Facts {
            overlap: Some("the previous run was still running".to_owned()),
            ..Facts::default()
        };
        assert_eq!(
            outcome(admit(&WebhookConfig::default(), &pass(), &facts, NOW)),
            DeliveryOutcome::Overlapping
        );
    }
}
