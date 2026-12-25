use ot_update::{AssetKind, Feed, FeedError, Fetched, Platform, Selection, Track, Version, select};
use serde_json::json;

use crate::support::{FakeFeed, Reply, bare, client, fixture};

fn v(text: &str) -> Version {
    Version::parse(text).expect("version")
}

async fn list(fake: &FakeFeed) -> Vec<ot_update::Release> {
    match fake.feed().releases(None).await.expect("feed") {
        Fetched::Releases { releases, .. } => releases,
        Fetched::NotModified => panic!("not modified"),
    }
}

fn mixed() -> serde_json::Value {
    json!([
        bare("v1.5.2", true),
        bare("v1.5.1", true),
        bare("v1.4.0", false),
        {"tag_name": "v1.9.9", "draft": true, "prerelease": false, "assets": []},
        bare("not-a-version", false),
        bare("v1.3.0", false),
    ])
}

#[tokio::test]
async fn stable_is_the_newest_release_that_is_not_a_prerelease() {
    let fake = FakeFeed::start().await;
    fake.set_releases(mixed(), None);
    let releases = list(&fake).await;
    assert_eq!(
        releases.len(),
        4,
        "a draft and a non-version tag are dropped"
    );
    let Selection::Update(r) = select(&releases, Track::Stable, &v("1.0.0"), false) else {
        panic!("expected an update");
    };
    assert_eq!(r.tag, "v1.4.0");
}

#[tokio::test]
async fn nightly_is_the_newest_release_prereleases_included() {
    let fake = FakeFeed::start().await;
    fake.set_releases(mixed(), None);
    let releases = list(&fake).await;
    let Selection::Update(r) = select(&releases, Track::Nightly, &v("1.0.0"), false) else {
        panic!("expected an update");
    };
    assert_eq!(r.tag, "v1.5.2");
    assert!(r.prerelease);
}

#[tokio::test]
async fn the_newest_is_chosen_by_version_not_by_list_order() {
    let fake = FakeFeed::start().await;
    fake.set_releases(json!([bare("v0.9.0", false), bare("v0.10.0", false)]), None);
    let releases = list(&fake).await;
    let Selection::Update(r) = select(&releases, Track::Stable, &v("0.1.0"), false) else {
        panic!("expected an update");
    };
    assert_eq!(r.tag, "v0.10.0");
}

#[tokio::test]
async fn the_same_or_a_newer_running_version_is_up_to_date() {
    let fake = FakeFeed::start().await;
    fake.set_releases(mixed(), None);
    let releases = list(&fake).await;
    assert_eq!(
        select(&releases, Track::Stable, &v("1.4.0"), false),
        Selection::UpToDate
    );
    assert_eq!(
        select(&[], Track::Stable, &v("1.4.0"), true),
        Selection::UpToDate
    );
}

#[tokio::test]
async fn an_older_stable_than_the_running_nightly_is_not_offered_unless_asked_for() {
    let fake = FakeFeed::start().await;
    fake.set_releases(mixed(), None);
    let releases = list(&fake).await;
    let running_nightly = v("1.5.2");
    let Selection::Older(r) = select(&releases, Track::Stable, &running_nightly, false) else {
        panic!("an older release must not be an update");
    };
    assert_eq!(r.tag, "v1.4.0");
    let Selection::Update(r) = select(&releases, Track::Stable, &running_nightly, true) else {
        panic!("Switch now offers it");
    };
    assert_eq!(r.tag, "v1.4.0");
}

#[tokio::test]
async fn an_unchanged_list_is_not_modified_when_the_etag_is_sent() {
    let fake = FakeFeed::start().await;
    fake.set_releases(mixed(), Some("\"abc\""));
    let feed = fake.feed();
    let Fetched::Releases { etag, .. } = feed.releases(None).await.expect("first") else {
        panic!("first read lists");
    };
    assert_eq!(etag.as_deref(), Some("\"abc\""));
    assert!(matches!(
        feed.releases(etag.as_deref()).await.expect("second"),
        Fetched::NotModified
    ));
    assert_eq!(
        *fake.seen_etags.lock().expect("lock"),
        vec![None, Some("\"abc\"".to_owned())]
    );
}

#[tokio::test]
async fn a_rate_limit_is_an_error_value_with_its_reset() {
    let fake = FakeFeed::start().await;
    fake.route(
        "/repos/o/r/releases",
        Reply::status(403)
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", "1798200000"),
    );
    let err = fake.feed().releases(None).await.expect_err("limited");
    assert!(
        matches!(
            err,
            FeedError::RateLimited {
                reset_at: Some(1_798_200_000)
            }
        ),
        "{err:?}"
    );
    fake.route("/repos/o/r/releases", Reply::status(429));
    assert!(matches!(
        fake.feed().releases(None).await,
        Err(FeedError::RateLimited { reset_at: None })
    ));
    fake.route("/repos/o/r/releases", Reply::status(403));
    assert!(matches!(
        fake.feed().releases(None).await,
        Err(FeedError::Status(403))
    ));
}

#[tokio::test]
async fn no_network_is_an_error_value() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        l.local_addr().expect("addr").port()
    };
    let feed = Feed::new(client(), "o/r").with_api_base(&format!("http://127.0.0.1:{port}"));
    assert!(matches!(
        feed.releases(None).await,
        Err(FeedError::Offline(_))
    ));
}

#[tokio::test]
async fn a_body_that_is_not_a_release_list_is_malformed() {
    let fake = FakeFeed::start().await;
    fake.route("/repos/o/r/releases", Reply::ok("{\"message\":\"hi\"}"));
    assert!(matches!(
        fake.feed().releases(None).await,
        Err(FeedError::Malformed(_))
    ));
}

#[tokio::test]
async fn resolve_lists_the_platforms_assets_from_release_json() {
    let fake = FakeFeed::start().await;
    let entry = fake.serve_fixtures();
    fake.set_releases(json!([entry]), None);
    let releases = list(&fake).await;
    let update = fake
        .feed()
        .resolve(&releases[0], &Platform::new("macos", "arm64"))
        .await
        .expect("resolve");
    assert_eq!(update.version, v("1.4.0"));
    assert_eq!(update.notes, "Fixture release");
    let app = update.asset(AssetKind::App).expect("app");
    assert_eq!(app.name, "OpenThrottle-1.4.0-macos-arm64.dmg");
    assert_eq!(app.size, 48);
    assert!(app.url.ends_with("/dl/OpenThrottle-1.4.0-macos-arm64.dmg"));
    assert!(update.asset(AssetKind::Cli).is_some());

    let err = fake
        .feed()
        .resolve(&releases[0], &Platform::new("linux", "x86_64"))
        .await
        .expect_err("no linux");
    assert!(matches!(err, FeedError::NoPlatform { .. }), "{err:?}");
}

#[tokio::test]
async fn resolve_refuses_a_release_json_that_sha256sums_does_not_list() {
    let fake = FakeFeed::start().await;
    let entry = fake.serve_fixtures();
    let mut tampered = fixture("release.json");
    tampered.extend_from_slice(b" ");
    fake.route("/dl/release.json", Reply::ok(tampered));
    fake.set_releases(json!([entry]), None);
    let releases = list(&fake).await;
    let err = fake
        .feed()
        .resolve(&releases[0], &Platform::new("macos", "arm64"))
        .await
        .expect_err("tampered");
    assert!(matches!(err, FeedError::Malformed(_)), "{err:?}");
}

#[tokio::test]
async fn resolve_refuses_sums_signed_by_another_key() {
    let fake = FakeFeed::start().await;
    let entry = fake.serve_fixtures();
    fake.set_releases(json!([entry]), None);
    let releases = list(&fake).await;
    // The compiled-in release key did not sign the fixtures.
    let feed = Feed::new(client(), "o/r").with_api_base(&fake.base);
    let err = feed
        .resolve(&releases[0], &Platform::new("macos", "arm64"))
        .await
        .expect_err("wrong key");
    assert!(matches!(err, FeedError::Verify(_)), "{err:?}");
}
