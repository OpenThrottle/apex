//! `browser.sites`, `browser.approveSites` and `browser.revokeSites` (plan 01a2631d): the sites a
//! repository's `.openthrottle/browser.json` asks for, and the user's approval of that exact list.
//!
//! All three are local clients only and denied to agents (`AGENT_DENIED`): an agent can never
//! approve what it may open. Approval re-reads the file from the primary checkout and stores only
//! a list whose hash is the one the client was shown. What a run may open is decided later, by
//! `ot_loop::loop_browser_sites`, which re-reads and re-hashes.

use std::path::PathBuf;

use ot_api::domain::{BrowserSiteList, BrowserSites, CheckoutKind, RepositoryId};
use ot_api::{ApiError, RpcResult};
use ot_git::browser_config::read_sites;
use ot_git::loop_config::list_hash;

use crate::Service;
use crate::rpc::store_error;

impl Service {
    /// The repository's primary checkout, `None` when it has none registered. `NOT_FOUND` when the
    /// repository does not exist.
    async fn browser_sites_primary(&self, repository: RepositoryId) -> RpcResult<Option<PathBuf>> {
        if self
            .store
            .get_repository(repository)
            .await
            .map_err(store_error)?
            .is_none()
        {
            return Err(ApiError::NotFound("repository".to_owned()).into());
        }
        Ok(self
            .store
            .list_checkouts(Some(repository))
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| PathBuf::from(checkout.path)))
    }

    /// The file's sites as it reads now, or why it cannot be used.
    async fn read_browser_sites(
        &self,
        primary: Option<PathBuf>,
    ) -> RpcResult<Result<Vec<String>, String>> {
        let Some(primary) = primary else {
            return Ok(Ok(Vec::new()));
        };
        tokio::task::spawn_blocking(move || read_sites(&primary))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    async fn browser_sites_state(
        &self,
        repository: RepositoryId,
        file: Result<Vec<String>, String>,
    ) -> RpcResult<BrowserSites> {
        let (sites, file_error) = match file {
            Ok(sites) => (sites, None),
            Err(why) => (Vec::new(), Some(why)),
        };
        let list = if sites.is_empty() {
            None
        } else {
            let hash = list_hash(&sites);
            let approved = self
                .store
                .browser_sites_approved_hash(repository)
                .await
                .map_err(store_error)?
                .is_some_and(|stored| stored == hash);
            Some(BrowserSiteList {
                sites,
                hash,
                approved,
            })
        };
        Ok(BrowserSites {
            repository_id: repository,
            list,
            file_error,
        })
    }

    async fn browser_sites_now(&self, repository: RepositoryId) -> RpcResult<BrowserSites> {
        let primary = self.browser_sites_primary(repository).await?;
        let file = self.read_browser_sites(primary).await?;
        self.browser_sites_state(repository, file).await
    }

    pub(crate) async fn browser_sites_impl(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<BrowserSites> {
        self.local_only("read a repository's browser sites")?;
        self.browser_sites_now(repository).await
    }

    pub(crate) async fn browser_approve_sites_impl(
        &self,
        repository: RepositoryId,
        hash: String,
    ) -> RpcResult<BrowserSites> {
        self.local_only("approve a repository's browser sites")?;
        let primary = self.browser_sites_primary(repository).await?;
        if primary.is_none() {
            return Err(
                ApiError::Invalid("the repository has no primary checkout".to_owned()).into(),
            );
        }
        let sites = self
            .read_browser_sites(primary)
            .await?
            .map_err(ApiError::Invalid)?;
        if sites.is_empty() || list_hash(&sites) != hash {
            return Err(
                ApiError::Invalid("the sites changed, review them again".to_owned()).into(),
            );
        }
        self.store
            .approve_browser_sites(repository, &hash, &sites.join("\n"))
            .await
            .map_err(store_error)?;
        self.browser_sites_state(repository, Ok(sites)).await
    }

    pub(crate) async fn browser_revoke_sites_impl(
        &self,
        repository: RepositoryId,
    ) -> RpcResult<BrowserSites> {
        self.local_only("revoke a repository's browser sites")?;
        // `NOT_FOUND` before anything is written.
        self.browser_sites_primary(repository).await?;
        self.store
            .revoke_browser_sites(repository)
            .await
            .map_err(store_error)?;
        self.browser_sites_now(repository).await
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;
    use ot_api::domain::{NewCheckout, NewRepository};
    use ot_git::browser_config::CONFIG_PATH;

    use super::*;
    use crate::{Caller, Config, Service};

    async fn service_with_repository()
    -> anyhow::Result<(tempfile::TempDir, Service, RepositoryId, PathBuf)> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let primary = dir.path().join("repo");
        std::fs::create_dir_all(primary.join(".openthrottle"))?;
        let repository = service
            .store
            .register_repository(NewRepository {
                id: None,
                name: "repo".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        service
            .store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok((dir, service, repository.id, primary))
    }

    fn write(primary: &std::path::Path, sites: &[&str]) -> anyhow::Result<()> {
        std::fs::write(
            primary.join(CONFIG_PATH),
            serde_json::json!({ "sites": sites }).to_string(),
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn read_serves_the_list_or_why_there_is_none() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        let none = service.browser_sites_impl(repository).await?;
        assert!(none.list.is_none() && none.file_error.is_none());

        write(&primary, &["Claude.ai"])?;
        let list = service.browser_sites_impl(repository).await?.list;
        let list = list.context("list")?;
        assert_eq!(list.sites, ["claude.ai"]);
        assert!(!list.approved);

        write(&primary, &["not a host"])?;
        let bad = service.browser_sites_impl(repository).await?;
        assert!(bad.list.is_none());
        assert!(bad.file_error.is_some_and(|why| why.contains("not a host")));

        let unknown = service.browser_sites_impl(RepositoryId::new_v7()).await;
        assert!(unknown.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn approval_needs_the_hash_of_the_list_now_in_the_file() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write(&primary, &["claude.ai"])?;
        let shown = service.browser_sites_impl(repository).await?;
        let shown = shown.list.context("list")?;

        // The file changes after the client looked: the shown hash is stale.
        write(&primary, &["claude.ai", "evil.example"])?;
        let stale = service
            .browser_approve_sites_impl(repository, shown.hash.clone())
            .await;
        assert!(stale.is_err());
        assert!(
            service
                .store
                .browser_sites_approved_hash(repository)
                .await?
                .is_none()
        );

        write(&primary, &["claude.ai"])?;
        let approved = service
            .browser_approve_sites_impl(repository, shown.hash.clone())
            .await?;
        assert!(approved.list.context("list")?.approved);
        assert_eq!(
            service
                .store
                .browser_sites_approved_hash(repository)
                .await?,
            Some(shown.hash)
        );

        // A changed list loses its approval.
        write(&primary, &["claude.ai", "a.com"])?;
        let changed = service.browser_sites_impl(repository).await?;
        assert!(!changed.list.context("list")?.approved);
        Ok(())
    }

    #[tokio::test]
    async fn revoke_withdraws_the_approval() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write(&primary, &["claude.ai"])?;
        let hash = list_hash(&["claude.ai".to_owned()]);
        service.browser_approve_sites_impl(repository, hash).await?;
        let revoked = service.browser_revoke_sites_impl(repository).await?;
        assert!(!revoked.list.context("list")?.approved);
        assert!(
            service
                .store
                .browser_sites_approved_hash(repository)
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_agent_can_neither_read_approve_nor_revoke() -> anyhow::Result<()> {
        let (_dir, service, repository, primary) = service_with_repository().await?;
        write(&primary, &["claude.ai"])?;
        let hash = list_hash(&["claude.ai".to_owned()]);
        for caller in [Caller::LEGACY_AGENT, Caller::Anonymous] {
            let other = service.as_caller(caller);
            assert!(other.browser_sites_impl(repository).await.is_err());
            assert!(
                other
                    .browser_approve_sites_impl(repository, hash.clone())
                    .await
                    .is_err()
            );
            assert!(other.browser_revoke_sites_impl(repository).await.is_err());
        }
        assert!(
            service
                .store
                .browser_sites_approved_hash(repository)
                .await?
                .is_none()
        );
        let agent = service.methods_for(Caller::LEGACY_AGENT)?;
        let names: Vec<&str> = agent.method_names().collect();
        let local = service.methods_for(Caller::Local)?;
        for method in [
            "browser.sites",
            "browser.approveSites",
            "browser.revokeSites",
        ] {
            assert!(!names.contains(&method), "{method}");
            assert!(local.method_names().any(|name| name == method), "{method}");
        }
        Ok(())
    }
}
