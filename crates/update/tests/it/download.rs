use ot_update::{Asset, AssetKind, DownloadError, FeedError, Platform, VerifyError};
use serde_json::json;

use crate::support::{DMG, FakeFeed, Reply, fixture};

async fn app_asset(fake: &FakeFeed) -> Asset {
    let entry = fake.serve_fixtures();
    fake.set_releases(json!([entry]), None);
    let ot_update::Fetched::Releases { releases, .. } =
        fake.feed().releases(None).await.expect("list")
    else {
        panic!("list");
    };
    let update = fake
        .feed()
        .resolve(&releases[0], &Platform::new("macos", "arm64"))
        .await
        .expect("resolve");
    update.asset(AssetKind::App).expect("app").clone()
}

fn files_in(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_good_download_lands_under_its_name() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    let dir = tempfile::tempdir().expect("dir");
    let target = dir.path().join("updates");
    let mut seen = 0;
    let path = fake
        .feed()
        .download_with_progress(&asset, &target, &mut |n| seen = n)
        .await
        .expect("download");
    assert_eq!(path, target.join(DMG));
    assert_eq!(std::fs::read(&path).expect("read"), fixture(DMG));
    assert_eq!(seen, asset.size);
    assert_eq!(
        files_in(&target),
        vec![DMG.to_owned()],
        "no temp file is left"
    );
}

#[tokio::test]
async fn a_wrong_checksum_is_rejected_and_deleted() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    // Same length, other bytes.
    let mut body = fixture(DMG);
    body[0] ^= 0xff;
    fake.route(&format!("/dl/{DMG}"), Reply::ok(body));
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("bad checksum");
    assert!(
        matches!(err, DownloadError::ChecksumMismatch { .. }),
        "{err:?}"
    );
    assert!(
        files_in(dir.path()).is_empty(),
        "{:?}",
        files_in(dir.path())
    );
}

#[tokio::test]
async fn a_bad_signature_is_rejected_before_anything_is_written() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    // SHA256SUMS changed after it was signed: it now lists the tampered file's hash.
    let mut body = fixture(DMG);
    body[0] ^= 0xff;
    let forged = String::from_utf8(fixture("SHA256SUMS"))
        .expect("text")
        .replace(
            "8b05d050f6ff8890155d60a71c0a7b6868c09d9912848f9572c6dd04cfbdde5a",
            &format!("{:064x}", 7),
        );
    fake.route("/dl/SHA256SUMS", Reply::ok(forged));
    fake.route(&format!("/dl/{DMG}"), Reply::ok(body));
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("bad signature");
    assert!(
        matches!(
            err,
            DownloadError::Feed(FeedError::Verify(VerifyError::BadSignature(_)))
        ),
        "{err:?}"
    );
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_missing_signature_file_content_is_rejected() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    fake.route("/dl/SHA256SUMS.sig", Reply::ok("not a signature"));
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("bad sig file");
    assert!(
        matches!(
            err,
            DownloadError::Feed(FeedError::Verify(VerifyError::BadSignatureFile(_)))
        ),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_download_cut_off_mid_stream_is_deleted() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    let body = fixture(DMG);
    let reply = Reply {
        status: 200,
        body: body[..20].to_vec(),
        declared_len: Some(body.len()),
        ..Reply::default()
    };
    fake.route(&format!("/dl/{DMG}"), reply);
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("cut");
    assert!(matches!(err, DownloadError::Interrupted(_)), "{err:?}");
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_short_but_complete_response_fails_the_size_check() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    fake.route(
        &format!("/dl/{DMG}"),
        Reply::ok(fixture(DMG)[..20].to_vec()),
    );
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("short");
    assert!(
        matches!(
            err,
            DownloadError::SizeMismatch {
                expected: 48,
                actual: 20,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_response_longer_than_listed_fails_the_size_check() {
    let fake = FakeFeed::start().await;
    let asset = app_asset(&fake).await;
    let mut body = fixture(DMG);
    body.extend_from_slice(b"extra");
    fake.route(&format!("/dl/{DMG}"), Reply::ok(body));
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("long");
    assert!(matches!(err, DownloadError::SizeMismatch { .. }), "{err:?}");
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_name_that_climbs_out_of_the_folder_is_refused() {
    let fake = FakeFeed::start().await;
    let mut asset = app_asset(&fake).await;
    asset.name = "../evil".to_owned();
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("name");
    assert!(matches!(err, DownloadError::BadName(_)), "{err:?}");
}

#[tokio::test]
async fn an_asset_missing_from_sha256sums_is_refused() {
    let fake = FakeFeed::start().await;
    let mut asset = app_asset(&fake).await;
    asset.name = "other.dmg".to_owned();
    let dir = tempfile::tempdir().expect("dir");
    let err = fake
        .feed()
        .download(&asset, dir.path())
        .await
        .expect_err("unlisted");
    assert!(
        matches!(
            err,
            DownloadError::Feed(FeedError::Verify(VerifyError::Unlisted(_)))
        ),
        "{err:?}"
    );
}
