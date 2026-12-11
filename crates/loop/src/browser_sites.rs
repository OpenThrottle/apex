//! Which sites a repository's loop runs may open in the signed-in browser (plan 01a2631d).
//!
//! [`loop_browser_sites`] is the one place that decides this: the list of
//! `.openthrottle/browser.json`, read from the repository's **primary checkout** (never a run's
//! worktree, where the agent could widen its own access), counts only while the user's approval
//! matches it, and is then narrowed by the global `browser.allowedSites` when that is not empty.

use std::path::PathBuf;

use ot_git::browser_config::read_sites;
use ot_git::loop_config::list_hash;
use ot_store::domain::{
    CheckoutKind, RepositoryId, SettingKey, SettingsScope, allowed_sites, site_allowed,
};
use ot_store::{Store, StoreError};

/// What a loop run of a repository may open right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoopBrowserSites {
    /// No browser: no primary checkout, no file, or no site in it.
    None,
    /// The file's `sites` are approved, but a non-empty `browser.allowedSites` allows none of
    /// them, so there is no browser.
    LeftOut { sites: Vec<String> },
    /// The file names sites the user has not approved: the run must not get the browser.
    Unapproved { sites: Vec<String>, hash: String },
    /// The browser, for these sites and their subdomains. Never empty, which matters: to the
    /// browser an empty list means any site.
    Approved { sites: Vec<String> },
}

/// Why the sites could not be decided.
#[derive(Debug, thiserror::Error)]
pub enum BrowserSitesError {
    #[error(transparent)]
    Store(#[from] StoreError),
    /// `.openthrottle/browser.json` is there and cannot be used.
    #[error("{0}")]
    File(String),
}

/// The sites a loop run of `repository` may open, from the file and the approval as they are now.
///
/// # Errors
/// The store failed, or the file cannot be used.
pub async fn loop_browser_sites(
    store: &Store,
    repository: RepositoryId,
) -> Result<LoopBrowserSites, BrowserSitesError> {
    let Some(primary) = store
        .list_checkouts(Some(repository))
        .await?
        .into_iter()
        .find(|checkout| checkout.kind == CheckoutKind::Primary)
        .map(|checkout| PathBuf::from(checkout.path))
    else {
        return Ok(LoopBrowserSites::None);
    };
    let sites = tokio::task::spawn_blocking(move || read_sites(&primary))
        .await
        .map_err(|err| BrowserSitesError::File(err.to_string()))?
        .map_err(BrowserSitesError::File)?;
    if sites.is_empty() {
        return Ok(LoopBrowserSites::None);
    }
    let hash = list_hash(&sites);
    if store.browser_sites_approved_hash(repository).await? != Some(hash.clone()) {
        return Ok(LoopBrowserSites::Unapproved { sites, hash });
    }
    let global = store
        .get_setting(SettingsScope::Global, SettingKey::BrowserAllowedSites)
        .await?
        .map(|value| allowed_sites(&value))
        .unwrap_or_default();
    let narrowed = narrow(sites.clone(), &global);
    Ok(if narrowed.is_empty() {
        LoopBrowserSites::LeftOut { sites }
    } else {
        LoopBrowserSites::Approved { sites: narrowed }
    })
}

/// The hosts both lists allow, each entry standing for a host and its subdomains. An empty
/// `global` narrows nothing. Where one list names a subdomain of the other's entry, the subdomain
/// is what both allow.
fn narrow(sites: Vec<String>, global: &[String]) -> Vec<String> {
    if global.is_empty() {
        return sites;
    }
    let mut both: Vec<String> = Vec::new();
    for site in &sites {
        let narrowed: Vec<&String> = if site_allowed(global, site) {
            vec![site]
        } else {
            global
                .iter()
                .filter(|host| site_allowed(std::slice::from_ref(site), host))
                .collect()
        };
        for host in narrowed {
            if !both.contains(host) {
                both.push(host.clone());
            }
        }
    }
    both
}

#[cfg(test)]
mod tests {
    use ot_git::browser_config::CONFIG_PATH;
    use ot_store::domain::{NewCheckout, NewRepository};

    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn narrowing_keeps_only_what_both_lists_allow() {
        let narrowed = |sites: &[&str], global: &[&str]| narrow(strings(sites), &strings(global));
        assert_eq!(
            narrowed(&["claude.ai", "a.com"], &[]),
            strings(&["claude.ai", "a.com"])
        );
        assert_eq!(
            narrowed(&["claude.ai", "a.com"], &["claude.ai", "b.com"]),
            strings(&["claude.ai"])
        );
        // The narrower host wins, whichever list names it.
        assert_eq!(
            narrowed(&["docs.a.com"], &["a.com"]),
            strings(&["docs.a.com"])
        );
        assert_eq!(
            narrowed(&["a.com"], &["docs.a.com", "x.a.com", "nota.com"]),
            strings(&["docs.a.com", "x.a.com"])
        );
        assert!(narrowed(&["a.com"], &["b.com"]).is_empty());
    }

    #[tokio::test]
    async fn only_an_approved_list_opens_anything() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        let repository = store
            .register_repository(NewRepository {
                name: "repo".to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        // No primary checkout, then no file.
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::None
        );
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        store
            .register_checkout(NewCheckout {
                repository_id: repository,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::None
        );

        std::fs::write(
            primary.join(CONFIG_PATH),
            r#"{ "sites": ["claude.ai", "a.com"] }"#,
        )?;
        let sites = strings(&["claude.ai", "a.com"]);
        let hash = list_hash(&sites);
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::Unapproved {
                sites: sites.clone(),
                hash: hash.clone()
            }
        );
        store
            .approve_browser_sites(repository, &hash, &sites.join("\n"))
            .await?;
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::Approved { sites }
        );

        let (scope, key) = (SettingsScope::Global, SettingKey::BrowserAllowedSites);
        store
            .set_setting(scope, key, &serde_json::json!(["claude.ai", "other.com"]))
            .await?;
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::Approved {
                sites: strings(&["claude.ai"])
            }
        );
        // Nothing in common is no browser, never an empty (allow everything) list.
        store
            .set_setting(scope, key, &serde_json::json!(["other.com"]))
            .await?;
        assert_eq!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::LeftOut {
                sites: strings(&["claude.ai", "a.com"])
            }
        );

        // A widened file loses the approval.
        std::fs::write(
            primary.join(CONFIG_PATH),
            r#"{ "sites": ["claude.ai", "a.com", "evil.example"] }"#,
        )?;
        assert!(matches!(
            loop_browser_sites(&store, repository).await?,
            LoopBrowserSites::Unapproved { .. }
        ));
        std::fs::write(primary.join(CONFIG_PATH), "nope")?;
        assert!(matches!(
            loop_browser_sites(&store, repository).await,
            Err(BrowserSitesError::File(_))
        ));
        Ok(())
    }
}
