//! Background text generation over the API (plan 01a23a7f): the choice round-trips, keys are saved
//! but never returned, a misconfigured choice says why, and a test reports what happened.

mod common;

use common::{Daemon, Timing, is_code};
use ot_client::{OtApiClient, TextGenConfig, TextGenKey, TextGenMode, TextGenUpdate, codes};

const FAST: Timing = Timing {
    lease_ms: 2_000,
    stub_step_ms: 10,
};

#[tokio::test]
async fn the_choice_and_keys_round_trip_without_the_key_coming_back() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    // The test daemon starts with generation off.
    let state = client.textgen_get().await?;
    assert_eq!(state.config.mode, TextGenMode::Off);
    assert_eq!(state.active, None);
    assert_eq!(state.error, None);
    assert_eq!(state.providers.len(), 4);
    assert!(state.providers.iter().all(|p| !p.has_key));
    assert!(state.recent.is_empty());

    // An API choice without a key says why and stays inactive.
    let api = TextGenConfig {
        mode: TextGenMode::Api,
        provider: Some("open_ai".to_owned()),
        model: Some("small".to_owned()),
        ..TextGenConfig::default()
    };
    let state = client
        .textgen_set(TextGenUpdate {
            config: Some(api.clone()),
            key: None,
        })
        .await?;
    assert_eq!(state.config, api);
    assert_eq!(state.active, None);
    assert!(
        state
            .error
            .as_deref()
            .is_some_and(|e| e.contains("API key")),
        "{:?}",
        state.error
    );

    // Saving a key makes it active; the key itself never comes back.
    let state = client
        .textgen_set(TextGenUpdate {
            config: None,
            key: Some(TextGenKey {
                provider: "open_ai".to_owned(),
                key: Some("sk-test-secret".to_owned()),
            }),
        })
        .await?;
    assert_eq!(state.active.as_deref(), Some("open_ai · small"));
    assert_eq!(state.error, None);
    assert!(
        state
            .providers
            .iter()
            .any(|p| p.id == "open_ai" && p.has_key)
    );
    assert!(!serde_json::to_string(&state)?.contains("sk-test-secret"));

    // The choice survives a restart.
    drop(client);
    otd.kill9().await?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    assert_eq!(client.textgen_get().await?.config, api);

    // Keys live in the test daemon's memory, so the restart lost it; deleting one is fine either way.
    let state = client
        .textgen_set(TextGenUpdate {
            config: None,
            key: Some(TextGenKey {
                provider: "open_ai".to_owned(),
                key: None,
            }),
        })
        .await?;
    assert!(state.providers.iter().all(|p| !p.has_key));
    assert_eq!(state.active, None);

    // Bad input is refused.
    let err = client
        .textgen_set(TextGenUpdate {
            config: Some(TextGenConfig {
                mode: TextGenMode::Api,
                provider: Some("nope".to_owned()),
                ..TextGenConfig::default()
            }),
            key: None,
        })
        .await;
    assert!(is_code(&err, codes::INVALID), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn a_test_reports_why_nothing_was_generated() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let off = client.textgen_test(None).await?;
    assert_eq!(off.error.as_deref(), Some("text generation is off"));

    let local = client
        .textgen_test(Some(TextGenConfig {
            mode: TextGenMode::Api,
            provider: Some("compatible".to_owned()),
            base_url: Some("http://127.0.0.1:9/v1".to_owned()),
            model: Some("llama".to_owned()),
            ..TextGenConfig::default()
        }))
        .await?;
    assert_eq!(local.generator, "compatible · llama");
    assert!(local.output.is_none());
    assert!(local.error.is_some());
    let recent = client.textgen_get().await?.recent;
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].kind, "title");
    Ok(())
}

#[tokio::test]
async fn an_issue_draft_uses_the_saved_generator_and_says_why_it_failed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let report = "ot doctor\n  daemon: ok\n".to_owned();

    let off = client
        .textgen_draft_issue("otd will not start".to_owned(), report.clone())
        .await?;
    assert_eq!(off.error.as_deref(), Some("text generation is off"));
    assert!(off.output.is_none());

    // A saved generator that cannot be reached: the draft names it and says why.
    client
        .textgen_set(TextGenUpdate {
            config: Some(TextGenConfig {
                mode: TextGenMode::Api,
                provider: Some("compatible".to_owned()),
                base_url: Some("http://127.0.0.1:9/v1".to_owned()),
                model: Some("llama".to_owned()),
                ..TextGenConfig::default()
            }),
            key: None,
        })
        .await?;
    let draft = client.textgen_draft_issue(String::new(), report).await?;
    assert_eq!(draft.generator, "compatible · llama");
    assert!(draft.output.is_none());
    assert!(draft.error.is_some());
    let recent = client.textgen_get().await?.recent;
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].kind, "issue");
    Ok(())
}
