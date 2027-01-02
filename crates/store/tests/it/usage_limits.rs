//! The stored limits: one row per account, whose last good reading outlives a failure.

use ot_store::Store;
use ot_store::domain::{
    AgentAccountIdentity, CredentialKind, LimitWindow, LimitWindowKind, LimitsGap, LimitsReading,
    ResetCredits, UnixMillis,
};

fn account(id: &str) -> AgentAccountIdentity {
    AgentAccountIdentity {
        provider: "codex".to_owned(),
        external_account_id: id.to_owned(),
        credential_kind: CredentialKind::Subscription,
        email: Some(format!("{id}@example.com")),
        org_id: None,
        org_name: None,
        plan: Some("plus".to_owned()),
    }
}

fn reading(used_percent: f64) -> LimitsReading {
    LimitsReading {
        plan: Some("pro".to_owned()),
        windows: vec![LimitWindow {
            id: "codex:300".to_owned(),
            label: "5-hour".to_owned(),
            kind: LimitWindowKind::Session,
            duration_minutes: Some(300),
            used_percent,
            resets_at: Some(UnixMillis(900)),
        }],
        reset_credits: Some(ResetCredits {
            available: 2,
            next_expires_at: Some(UnixMillis(800)),
        }),
    }
}

#[tokio::test]
async fn a_failure_keeps_the_last_good_reading_of_its_account() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("t.db")).await?;
    let (one, two) = (account("one"), account("two"));
    store
        .record_usage_limits(&one, &reading(12.5), UnixMillis(10))
        .await?;
    store
        .record_usage_limits_failure(&two, "no answer", UnixMillis(20))
        .await?;
    store
        .record_usage_limits_failure(&one, "no answer", UnixMillis(30))
        .await?;

    let failed = |at| {
        Some(LimitsGap::Failed {
            at: UnixMillis(at),
            message: "no answer".to_owned(),
        })
    };
    let stored = store.usage_limits("codex").await?;
    assert_eq!(stored.len(), 2);
    assert_eq!(stored[0].account.as_deref(), Some("one"));
    assert_eq!(stored[0].email.as_deref(), Some("one@example.com"));
    assert_eq!(stored[0].read_at, Some(UnixMillis(10)));
    assert_eq!(stored[0].windows, reading(12.5).windows);
    assert_eq!(stored[0].reset_credits, reading(12.5).reset_credits);
    assert_eq!(stored[0].gap, failed(30));
    assert_eq!(stored[1].account.as_deref(), Some("two"));
    assert_eq!((stored[1].read_at, stored[1].windows.len()), (None, 0));
    assert_eq!(stored[1].gap, failed(20));

    // The next good reading takes its place, and the plan is the one the reading named.
    store
        .record_usage_limits(&one, &reading(50.0), UnixMillis(40))
        .await?;
    let stored = store.usage_limits("codex").await?;
    assert_eq!(stored[0].gap, None);
    assert_eq!(stored[0].read_at, Some(UnixMillis(40)));
    assert_eq!(stored[0].windows, reading(50.0).windows);
    assert_eq!(stored[0].plan.as_deref(), Some("pro"));
    assert!(store.usage_limits("claude").await?.is_empty());
    Ok(())
}
