//! `browser.importSources`, `browser.importSites` and `browser.importCookies` (plan
//! 01a27bad-f70c): a one-time copy of some sites' sign-ins from a browser the user already uses
//! into one of the dedicated profiles.
//!
//! This narrows plan 01a25310's promise that otd never holds a site's cookies. otd reads cookies
//! only during an import the user starts, only from the source browser (`ot-cookie-import` reads
//! each store from a temporary copy it removes) and only for the sites the user ticked. It writes
//! them straight into the profile's running browser with `Network.setCookies`, so Chrome encrypts
//! them itself, keeps nothing afterwards and never sends them anywhere. Listing a source's sites
//! decrypts nothing. Every dedicated profile's folder is excluded, so the import never reads one.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ot_api::domain::BrowserProfileId;
use ot_api::{
    ApiError, BrowserImportSite, BrowserImportSites, BrowserImportSource, BrowserImported,
    RpcResult,
};
use ot_browser::tabs::{CookieSameSite, NewCookie, TabSession};
use ot_cookie_import::{Cookie, Error, Importer, SameSite, SourceProfile};

use crate::Service;

impl Service {
    /// The importer, kept out of every dedicated profile's folder.
    async fn cookie_importer(&self) -> RpcResult<Importer> {
        let exclude = self
            .browser_profiles_now()
            .await?
            .into_iter()
            .map(|profile| PathBuf::from(profile.location.folder))
            .collect();
        Ok(Importer::new(self.config.cookie_sources.clone(), exclude))
    }

    /// The source `browser` and `profile` name. `NOT_FOUND` when it is not listed.
    fn import_source(
        importer: &Importer,
        browser: &str,
        profile: &str,
    ) -> RpcResult<SourceProfile> {
        importer
            .sources()
            .into_iter()
            .find(|source| source.browser.key() == browser && source.id == profile)
            .ok_or_else(|| {
                ApiError::NotFound(format!("browser profile {browser}/{profile}")).into()
            })
    }

    pub(crate) async fn browser_import_sources_now(&self) -> RpcResult<Vec<BrowserImportSource>> {
        let importer = self.cookie_importer().await?;
        let sources = tokio::task::spawn_blocking(move || importer.sources())
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(sources
            .into_iter()
            .map(|source| BrowserImportSource {
                browser: source.browser.key().to_owned(),
                browser_name: source.browser.name().to_owned(),
                profile: source.id,
                profile_name: source.name,
            })
            .collect())
    }

    pub(crate) async fn browser_import_sites_now(
        &self,
        browser: &str,
        profile: &str,
    ) -> RpcResult<BrowserImportSites> {
        let importer = self.cookie_importer().await?;
        let source = Self::import_source(&importer, browser, profile)?;
        match importer.hosts(&source).await {
            Ok(hosts) => Ok(BrowserImportSites {
                sites: hosts
                    .into_iter()
                    .map(|host| BrowserImportSite {
                        host: host.host,
                        cookies: u32::try_from(host.cookies).unwrap_or(u32::MAX),
                    })
                    .collect(),
                needs_full_disk_access: false,
            }),
            Err(Error::FullDiskAccess { .. }) => Ok(BrowserImportSites {
                sites: Vec::new(),
                needs_full_disk_access: true,
            }),
            Err(err) => Err(import_error(err)),
        }
    }

    pub(crate) async fn browser_import_cookies_now(
        &self,
        profile: Option<BrowserProfileId>,
        browser: &str,
        source: &str,
        hosts: &[String],
    ) -> RpcResult<BrowserImported> {
        if hosts.iter().all(|host| host.trim().is_empty()) {
            return Err(ApiError::Invalid("tick at least one site to import".to_owned()).into());
        }
        let importer = self.cookie_importer().await?;
        let source = Self::import_source(&importer, browser, source)?;
        // The profile's browser, started for agents when it is not running: a browser open for
        // signing in has no DevTools port, and the reason says to quit it.
        let tabs = self.browser_tabs(profile).await?;
        copy_sign_ins(&importer, &source, hosts, &tabs).await
    }
}

/// Copy the cookies of `hosts` (and their subdomains) from `source` into the browser `tabs` is
/// connected to. The cookies live only in this call.
pub(crate) async fn copy_sign_ins(
    importer: &Importer,
    source: &SourceProfile,
    hosts: &[String],
    tabs: &TabSession,
) -> RpcResult<BrowserImported> {
    let read = importer
        .cookies(source, hosts)
        .await
        .map_err(import_error)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64());
    let total = read.cookies.len();
    let cookies: Vec<NewCookie> = read
        .cookies
        .into_iter()
        .filter(|cookie| cookie.expires.is_none_or(|expires| expires > now))
        .map(new_cookie)
        .collect();
    let expired = total - cookies.len();
    let set = tabs
        .set_cookies(&cookies)
        .await
        .map_err(|err| ApiError::Internal(format!("copying into the browser: {err}")))?;
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    Ok(BrowserImported {
        copied: count(set.set),
        skipped: count(read.skipped + expired + set.refused),
    })
}

/// `cookie` as `Network.setCookies` takes it. A host-only cookie (no leading dot) is set by its
/// URL, so it stays host-only; `SameSite=None` without `Secure` is dropped, as Chrome refuses it.
fn new_cookie(cookie: Cookie) -> NewCookie {
    let (domain, url) = if cookie.domain.starts_with('.') {
        (Some(cookie.domain), None)
    } else {
        let scheme = if cookie.secure { "https" } else { "http" };
        (None, Some(format!("{scheme}://{}/", cookie.domain)))
    };
    let same_site = match cookie.same_site {
        Some(SameSite::Strict) => Some(CookieSameSite::Strict),
        Some(SameSite::Lax) => Some(CookieSameSite::Lax),
        Some(SameSite::None) if cookie.secure => Some(CookieSameSite::None),
        Some(SameSite::None) | None => None,
    };
    NewCookie {
        name: cookie.name,
        value: cookie.value,
        domain,
        url,
        path: if cookie.path.is_empty() {
            "/".to_owned()
        } else {
            cookie.path
        },
        secure: cookie.secure,
        http_only: cookie.http_only,
        same_site,
        expires: cookie.expires,
    }
}

/// A read that failed: what the user can act on is `Invalid` with its reason.
fn import_error(err: Error) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        Error::NotFound { .. }
        | Error::FullDiskAccess { .. }
        | Error::Excluded { .. }
        | Error::Format { .. }
        | Error::Key { .. } => ApiError::Invalid(err.to_string()),
        Error::Io { .. } | Error::Sqlite(_) => ApiError::Internal(err.to_string()),
    }
    .into()
}

#[cfg(test)]
mod tests;
