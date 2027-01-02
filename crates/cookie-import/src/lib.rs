//! A one-time copy of sign-ins (plan 01a27bad): read cookies from a browser the user already uses,
//! so a dedicated profile can be signed in without signing in to every site again.
//!
//! **What it reads, and when.** Only while an import the user started runs, only from the source
//! browser's own cookie store, and full cookies only for the hosts asked for: listing a source
//! returns hosts with a count and decrypts nothing. Each SQLite store is read from a temporary copy
//! (so a running browser is fine) that is removed when the read ends, on success and on error;
//! Safari's file is read into memory. Nothing else is written, and nothing is kept.
//!
//! **Never OT's own profiles.** Discovery only looks in the source browsers' own folders, never
//! under `~/.openthrottle`, and the [`Importer`] refuses any store inside a folder it was told to
//! exclude (every dedicated profile's folder).
//!
//! Sources: the Chromium family (Chrome, Chromium, Edge, Brave, Arc, Helium), whose values are
//! encrypted with the Safe Storage key (the macOS Keychain, the Secret Service on Linux, DPAPI on
//! Windows); the Firefox family (Firefox, Zen), plain SQLite; and Safari's `Cookies.binarycookies`,
//! macOS only, which needs Full Disk Access ([`Error::FullDiskAccess`]).

mod chromium;
mod copy;
mod discover;
mod firefox;
mod safari;
mod secrets;

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use discover::{Environment, Platform};
pub use secrets::{Secrets, SystemSecrets};

/// A browser cookies can be imported from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SourceBrowser {
    Chrome,
    Chromium,
    Edge,
    Brave,
    Arc,
    Helium,
    Firefox,
    Zen,
    Safari,
}

/// How a source browser stores its cookies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Chromium,
    Firefox,
    Safari,
}

impl SourceBrowser {
    pub const ALL: [Self; 9] = [
        Self::Chrome,
        Self::Chromium,
        Self::Edge,
        Self::Brave,
        Self::Arc,
        Self::Helium,
        Self::Firefox,
        Self::Zen,
        Self::Safari,
    ];

    /// The name shown.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Chrome => "Google Chrome",
            Self::Chromium => "Chromium",
            Self::Edge => "Microsoft Edge",
            Self::Brave => "Brave",
            Self::Arc => "Arc",
            Self::Helium => "Helium",
            Self::Firefox => "Firefox",
            Self::Zen => "Zen",
            Self::Safari => "Safari",
        }
    }

    /// A stable lower-case key, for the API.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Chromium => "chromium",
            Self::Edge => "edge",
            Self::Brave => "brave",
            Self::Arc => "arc",
            Self::Helium => "helium",
            Self::Firefox => "firefox",
            Self::Zen => "zen",
            Self::Safari => "safari",
        }
    }

    /// The browser a [`key`](Self::key) names.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|browser| browser.key() == key)
    }

    #[must_use]
    pub const fn family(self) -> Family {
        match self {
            Self::Chrome | Self::Chromium | Self::Edge | Self::Brave | Self::Arc | Self::Helium => {
                Family::Chromium
            }
            Self::Firefox | Self::Zen => Family::Firefox,
            Self::Safari => Family::Safari,
        }
    }
}

/// One profile of a source browser. Only discovery makes one, so its store is always a source
/// browser's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceProfile {
    pub browser: SourceBrowser,
    /// The profile's folder name (`Default`, `Profile 1`, `abcd.default-release`), stable across
    /// listings; Safari's is `Safari`.
    pub id: String,
    /// The profile's name as the browser shows it.
    pub name: String,
    /// The cookie store.
    store: PathBuf,
    /// Chromium: the user data folder, which holds `Local State`.
    user_data: PathBuf,
}

impl SourceProfile {
    /// The cookie store this profile is read from.
    #[must_use]
    pub fn store(&self) -> &Path {
        &self.store
    }
}

/// A site in a source, for the list the user ticks from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCount {
    /// The cookie domain without its leading dot, lower case.
    pub host: String,
    pub cookies: usize,
}

/// A cookie's `SameSite` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    None,
    Lax,
    Strict,
}

/// A cookie, ready for `Network.setCookies`. Its `Debug` never prints the value.
#[derive(Clone, PartialEq)]
pub struct Cookie {
    /// As stored: a leading dot makes it a domain cookie, sent to subdomains too.
    pub domain: String,
    pub name: String,
    pub value: String,
    pub path: String,
    /// Seconds since the Unix epoch; `None` for a session cookie.
    pub expires: Option<f64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<SameSite>,
}

impl fmt::Debug for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cookie")
            .field("domain", &self.domain)
            .field("name", &self.name)
            .field("value", &"<redacted>")
            .field("path", &self.path)
            .field("expires", &self.expires)
            .field("secure", &self.secure)
            .field("http_only", &self.http_only)
            .field("same_site", &self.same_site)
            .finish()
    }
}

/// The cookies read for the hosts asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cookies {
    pub cookies: Vec<Cookie>,
    /// Cookies of those hosts that could not be decrypted (Chrome's app-bound `v20` values on
    /// Windows, or a Linux `v11` value with no Secret Service key) and are left out.
    pub skipped: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// macOS denied reading the store: the process needs Full Disk Access (Safari's always does).
    #[error(
        "OpenThrottle needs Full Disk Access to read {}: allow it in System Settings › Privacy & \
         Security › Full Disk Access, then try again",
        path.display()
    )]
    FullDiskAccess { path: PathBuf },
    #[error("the cookie store {} is gone", path.display())]
    NotFound { path: PathBuf },
    /// The store is inside an OpenThrottle profile folder, which is never read.
    #[error("{} is an OpenThrottle browser profile, which is never imported from", path.display())]
    Excluded { path: PathBuf },
    #[error("reading {}: {source}", path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("reading the cookie store: {0}")]
    Sqlite(#[from] sqlx::Error),
    #[error("{browser}'s cookie file is not in a format OpenThrottle reads: {reason}")]
    Format {
        browser: &'static str,
        reason: String,
    },
    /// The key Chromium encrypts cookie values with could not be had.
    #[error("{browser}'s cookie key is unavailable: {reason}")]
    Key {
        browser: &'static str,
        reason: String,
    },
}

impl Error {
    /// An I/O error on `path`, telling a missing file and missing Full Disk Access apart.
    pub(crate) fn io(path: &Path, source: std::io::Error, platform: Platform) -> Self {
        let path = path.to_path_buf();
        match source.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound { path },
            std::io::ErrorKind::PermissionDenied if platform == Platform::MacOs => {
                Self::FullDiskAccess { path }
            }
            _ => Self::Io { path, source },
        }
    }
}

/// Lists source browsers and reads their cookies.
#[derive(Clone, Debug)]
pub struct Importer {
    env: Environment,
    exclude: Vec<PathBuf>,
    scratch: PathBuf,
    secrets: Arc<dyn Secrets>,
}

impl Importer {
    /// An importer for `env` that never reads inside `exclude` (every OpenThrottle browser profile
    /// folder; `~/.openthrottle` is always excluded too). Copies go in the system temp folder.
    #[must_use]
    pub fn new(env: Environment, exclude: Vec<PathBuf>) -> Self {
        let mut exclude = exclude;
        if let Some(home) = &env.home {
            exclude.push(home.join(".openthrottle"));
        }
        Self {
            env,
            exclude,
            scratch: std::env::temp_dir(),
            secrets: Arc::new(SystemSecrets),
        }
    }

    /// Put the temporary copies in `scratch` instead.
    #[must_use]
    pub fn with_scratch(mut self, scratch: PathBuf) -> Self {
        self.scratch = scratch;
        self
    }

    /// Get Chromium's keys from `secrets` instead of the system's.
    #[must_use]
    pub fn with_secrets(mut self, secrets: Arc<dyn Secrets>) -> Self {
        self.secrets = secrets;
        self
    }

    /// Every source profile on this machine, by browser then profile. Nothing is read but the
    /// browsers' profile lists (`Local State`, `profiles.ini`).
    #[must_use]
    pub fn sources(&self) -> Vec<SourceProfile> {
        discover::discover(&self.env)
            .into_iter()
            .filter(|profile| !self.excluded(&profile.store))
            .collect()
    }

    /// The source's sites with how many cookies each has, sorted by host. Decrypts nothing.
    ///
    /// # Errors
    /// The store cannot be copied or read, or is excluded.
    pub async fn hosts(&self, profile: &SourceProfile) -> Result<Vec<HostCount>, Error> {
        self.check(profile)?;
        let platform = self.env.platform;
        let domains = match profile.browser.family() {
            Family::Chromium => chromium::domains(&self.scratch, &profile.store, platform).await?,
            Family::Firefox => firefox::domains(&self.scratch, &profile.store, platform).await?,
            Family::Safari => safari::read(&profile.store, platform)?
                .into_iter()
                .map(|cookie| (cookie.domain, 1))
                .collect(),
        };
        let mut counts = BTreeMap::<String, usize>::new();
        for (domain, count) in domains {
            let host = host_of(&domain);
            if !host.is_empty() {
                *counts.entry(host).or_default() += count;
            }
        }
        Ok(counts
            .into_iter()
            .map(|(host, cookies)| HostCount { host, cookies })
            .collect())
    }

    /// The cookies of `hosts` and their subdomains, decrypted. Chromium's key is fetched only here
    /// (on macOS the Keychain may ask the user first).
    ///
    /// # Errors
    /// The store cannot be copied or read, the key cannot be had, or the store is excluded.
    pub async fn cookies(
        &self,
        profile: &SourceProfile,
        hosts: &[String],
    ) -> Result<Cookies, Error> {
        self.check(profile)?;
        let wanted: Vec<String> = hosts.iter().map(|host| host_of(host)).collect();
        let keep = |domain: &str| matches_any(domain, &wanted);
        let platform = self.env.platform;
        match profile.browser.family() {
            Family::Chromium => {
                chromium::cookies(
                    &self.scratch,
                    profile,
                    platform,
                    Arc::clone(&self.secrets),
                    &keep,
                )
                .await
            }
            Family::Firefox => Ok(Cookies {
                cookies: firefox::cookies(&self.scratch, &profile.store, platform, &keep).await?,
                skipped: 0,
            }),
            Family::Safari => Ok(Cookies {
                cookies: safari::read(&profile.store, platform)?
                    .into_iter()
                    .filter(|cookie| keep(&cookie.domain))
                    .collect(),
                skipped: 0,
            }),
        }
    }

    fn check(&self, profile: &SourceProfile) -> Result<(), Error> {
        if self.excluded(&profile.store) || self.excluded(&profile.user_data) {
            return Err(Error::Excluded {
                path: profile.store.clone(),
            });
        }
        Ok(())
    }

    fn excluded(&self, path: &Path) -> bool {
        let path = canonical(path);
        self.exclude
            .iter()
            .any(|root| path.starts_with(canonical(root)))
    }
}

/// `path` with its symlinks resolved, as far as it exists.
fn canonical(path: &Path) -> PathBuf {
    if let Ok(path) = ot_platform::files::canonicalize(path) {
        return path;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => canonical(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// A cookie domain as a host: no leading dot, lower case.
fn host_of(domain: &str) -> String {
    domain.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// Whether a cookie for `domain` belongs to one of `hosts` or a subdomain of one.
fn matches_any(domain: &str, hosts: &[String]) -> bool {
    let domain = host_of(domain);
    hosts.iter().any(|host| {
        !host.is_empty()
            && (domain == *host
                || domain
                    .strip_suffix(host.as_str())
                    .is_some_and(|rest| rest.ends_with('.')))
    })
}

#[cfg(test)]
mod tests;
