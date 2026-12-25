use reqwest::StatusCode;
use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH, USER_AGENT};
use serde::Deserialize;

use crate::manifest::{Manifest, ManifestPlatform};
use crate::sums::{PUBLIC_KEY, Sums, VerifyError, sha256_hex};
use crate::{Asset, Platform, Update, Version};

const API_BASE: &str = "https://api.github.com";
/// A feed's small files (`release.json`, `SHA256SUMS`, its signature) are never larger than this.
const SMALL_FILE_LIMIT: usize = 1024 * 1024;
const RELEASES_PER_PAGE: u32 = 30;

/// A release channel. Every merge to main is a Nightly (a prerelease); a promoted release is Stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    Stable,
    Nightly,
}

/// Why the feed could not be read. These are values the caller shows; none is a panic.
#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    #[error("no network: {0}")]
    Offline(String),
    /// GitHub's rate limit: `reset_at` is the Unix second its window ends, when it said so.
    #[error("GitHub's rate limit is used up")]
    RateLimited { reset_at: Option<u64> },
    #[error("the release feed answered {0}")]
    Status(u16),
    #[error("the release feed is not what was expected: {0}")]
    Malformed(String),
    #[error("release {release} has no {name}")]
    MissingAsset { release: String, name: String },
    #[error("release {release} has no files for {os} {arch}")]
    NoPlatform {
        release: String,
        os: String,
        arch: String,
    },
    #[error(transparent)]
    Verify(#[from] VerifyError),
}

/// One file attached to a GitHub release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: u64,
    pub url: String,
}

/// A published (not draft) release whose tag is a version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub prerelease: bool,
    pub published_at: Option<String>,
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    fn asset(&self, name: &str) -> Result<&ReleaseAsset, FeedError> {
        self.assets
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| FeedError::MissingAsset {
                release: self.tag.clone(),
                name: name.to_owned(),
            })
    }
}

/// The result of reading the release list.
#[derive(Debug)]
pub enum Fetched {
    /// The `ETag` the caller sent still matches.
    NotModified,
    Releases {
        releases: Vec<Release>,
        etag: Option<String>,
    },
}

/// What a track offers to a running version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Nothing newer (or the track has no release).
    UpToDate,
    /// A newer release.
    Update(Release),
    /// The track's newest release is older than the running version (Nightly to Stable). Taken only
    /// when the user asks to switch: call [`select`] again with `switch_now`.
    Older(Release),
}

/// The release a track offers to `current`. Stable is the highest non-prerelease, Nightly the highest
/// of all. An older release is offered only with `switch_now` ("Switch now"), otherwise it comes back
/// as [`Selection::Older`] so the UI can say a switch is possible.
pub fn select(
    releases: &[Release],
    track: Track,
    current: &Version,
    switch_now: bool,
) -> Selection {
    let best = releases
        .iter()
        .filter(|r| track == Track::Nightly || !r.prerelease)
        .max_by(|a, b| a.version.cmp(&b.version));
    match best {
        None => Selection::UpToDate,
        Some(r) if r.version > *current => Selection::Update(r.clone()),
        Some(r) if r.version < *current && switch_now => Selection::Update(r.clone()),
        Some(r) if r.version < *current => Selection::Older(r.clone()),
        Some(_) => Selection::UpToDate,
    }
}

/// GitHub Releases for one repository.
#[derive(Clone, Debug)]
pub struct Feed {
    pub(crate) client: reqwest::Client,
    api_base: String,
    repo: String,
    pub(crate) public_key: String,
}

impl Feed {
    /// The feed of `repo` (`OpenThrottle/apex`), read with `client`, verified with [`PUBLIC_KEY`].
    pub fn new(client: reqwest::Client, repo: &str) -> Self {
        Self {
            client,
            api_base: API_BASE.to_owned(),
            repo: repo.to_owned(),
            public_key: PUBLIC_KEY.to_owned(),
        }
    }

    /// Read the list from another API root (a test's fake feed).
    #[must_use]
    pub fn with_api_base(mut self, base: &str) -> Self {
        self.api_base = base.trim_end_matches('/').to_owned();
        self
    }

    /// Verify with another minisign public key (a test's).
    #[must_use]
    pub fn with_public_key(mut self, key: &str) -> Self {
        self.public_key = key.to_owned();
        self
    }

    /// The newest releases, newest first as GitHub lists them. Send the last call's `etag` to be told
    /// `NotModified` (such an answer does not count against the rate limit).
    pub async fn releases(&self, etag: Option<&str>) -> Result<Fetched, FeedError> {
        let url = format!(
            "{}/repos/{}/releases?per_page={RELEASES_PER_PAGE}",
            self.api_base, self.repo
        );
        let mut request = self
            .client
            .get(url)
            .header(USER_AGENT, "ot-update")
            .header(ACCEPT, "application/vnd.github+json");
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = request.send().await.map_err(offline)?;
        let status = response.status();
        if status == StatusCode::NOT_MODIFIED {
            return Ok(Fetched::NotModified);
        }
        if !status.is_success() {
            return Err(status_error(&response));
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let raw: Vec<RawRelease> = response
            .json()
            .await
            .map_err(|e| FeedError::Malformed(e.to_string()))?;
        let releases = raw
            .into_iter()
            .filter_map(RawRelease::into_release)
            .collect();
        Ok(Fetched::Releases { releases, etag })
    }

    /// The files of `release` for `platform`. It checks the signature on `SHA256SUMS` and that
    /// `release.json` is what that file lists before trusting it.
    pub async fn resolve(
        &self,
        release: &Release,
        platform: &Platform,
    ) -> Result<Update, FeedError> {
        let sums_url = release.asset("SHA256SUMS")?.url.clone();
        let sig_url = release.asset("SHA256SUMS.sig")?.url.clone();
        let sums = self.signed_sums(&sums_url, &sig_url).await?;

        let manifest_url = &release.asset("release.json")?.url;
        let body = self.get_small(manifest_url).await?;
        if sha256_hex(&body) != sums.hash_of("release.json")? {
            return Err(FeedError::Malformed(
                "release.json does not match SHA256SUMS".to_owned(),
            ));
        }
        let manifest: Manifest = serde_json::from_slice(&body)
            .map_err(|e| FeedError::Malformed(format!("release.json: {e}")))?;
        let version =
            Version::parse(&manifest.version).map_err(|e| FeedError::Malformed(e.to_string()))?;
        if version != release.version {
            return Err(FeedError::Malformed(format!(
                "release.json says {version} but the tag is {}",
                release.tag
            )));
        }
        let ManifestPlatform { assets, .. } = manifest
            .platforms
            .into_iter()
            .find(|p| p.os == platform.os && p.arch == platform.arch)
            .ok_or_else(|| FeedError::NoPlatform {
                release: release.tag.clone(),
                os: platform.os.clone(),
                arch: platform.arch.clone(),
            })?;
        let assets = assets
            .into_iter()
            .map(|a| {
                Ok(Asset {
                    url: release.asset(&a.name)?.url.clone(),
                    kind: a.kind,
                    name: a.name,
                    size: a.size,
                    sums_url: sums_url.clone(),
                    sig_url: sig_url.clone(),
                })
            })
            .collect::<Result<Vec<_>, FeedError>>()?;
        Ok(Update {
            version,
            release: release.clone(),
            notes: manifest.notes,
            assets,
        })
    }

    /// `SHA256SUMS` fetched and checked against its signature.
    pub(crate) async fn signed_sums(
        &self,
        sums_url: &str,
        sig_url: &str,
    ) -> Result<Sums, FeedError> {
        let sums = self.get_small(sums_url).await?;
        let sig = self.get_small(sig_url).await?;
        let sig = String::from_utf8(sig)
            .map_err(|_| VerifyError::BadSignatureFile("not text".to_owned()))?;
        Ok(Sums::verify(&sums, &sig, &self.public_key)?)
    }

    async fn get_small(&self, url: &str) -> Result<Vec<u8>, FeedError> {
        let mut response = self
            .client
            .get(url)
            .header(USER_AGENT, "ot-update")
            .send()
            .await
            .map_err(offline)?;
        if !response.status().is_success() {
            return Err(status_error(&response));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(offline)? {
            body.extend_from_slice(&chunk);
            if body.len() > SMALL_FILE_LIMIT {
                return Err(FeedError::Malformed(format!("{url} is too large")));
            }
        }
        Ok(body)
    }
}

pub(crate) fn offline(e: reqwest::Error) -> FeedError {
    FeedError::Offline(e.without_url().to_string())
}

fn status_error(response: &reqwest::Response) -> FeedError {
    let status = response.status();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let limited = status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (header("x-ratelimit-remaining").as_deref() == Some("0")
                || header("retry-after").is_some()));
    if limited {
        FeedError::RateLimited {
            reset_at: header("x-ratelimit-reset").and_then(|v| v.parse().ok()),
        }
    } else {
        FeedError::Status(status.as_u16())
    }
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    #[serde(default)]
    size: u64,
    browser_download_url: String,
}

impl RawRelease {
    /// `None` for a draft or a tag that is not a version (it is not a release of ours).
    fn into_release(self) -> Option<Release> {
        if self.draft {
            return None;
        }
        let version = Version::parse(&self.tag_name).ok()?;
        Some(Release {
            tag: self.tag_name,
            version,
            prerelease: self.prerelease,
            published_at: self.published_at,
            assets: self
                .assets
                .into_iter()
                .map(|a| ReleaseAsset {
                    name: a.name,
                    size: a.size,
                    url: a.browser_download_url,
                })
                .collect(),
        })
    }
}
