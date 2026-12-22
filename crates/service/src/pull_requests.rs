//! `pullRequests.list`: a repository's pull requests from its forge, kept briefly so typing in
//! the composer's `#` menu does not run the forge's CLI at every keystroke (plan 01a29437).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{RepositoryId, RepositoryPullRequest, UnixMillis};
use ot_issues::IssueError;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// How long a listing is kept.
const TTL_MS: i64 = 30_000;
/// The most listings kept at once.
const KEPT: usize = 200;

type Key = (RepositoryId, String);

/// Listings by repository and query. A failure is never kept: signing in shows at once.
#[derive(Debug, Default)]
pub(crate) struct PullRequestCache(Mutex<HashMap<Key, (UnixMillis, Vec<RepositoryPullRequest>)>>);

impl PullRequestCache {
    fn map(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<Key, (UnixMillis, Vec<RepositoryPullRequest>)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fresh(&self, key: &Key, now: UnixMillis) -> Option<Vec<RepositoryPullRequest>> {
        let map = self.map();
        let (at, list) = map.get(key)?;
        (now.0.saturating_sub(at.0) < TTL_MS).then(|| list.clone())
    }

    fn keep(&self, key: Key, now: UnixMillis, list: &[RepositoryPullRequest]) {
        let mut map = self.map();
        map.retain(|_, (at, _)| now.0.saturating_sub(at.0) < TTL_MS);
        if map.len() >= KEPT {
            map.clear();
        }
        map.insert(key, (now, list.to_vec()));
    }
}

fn listing_error(err: IssueError) -> jsonrpsee::types::ErrorObjectOwned {
    match err {
        IssueError::NotFound(what) => ApiError::Invalid(format!("Not found: {what}")).into(),
        other => crate::issues::issue_error(other),
    }
}

impl Service {
    pub(crate) async fn pull_requests_list(
        &self,
        repository_id: RepositoryId,
        query: Option<String>,
    ) -> RpcResult<Vec<RepositoryPullRequest>> {
        let query = query.unwrap_or_default().trim().to_owned();
        let key = (repository_id, query);
        if let Some(kept) = self.pull_requests.fresh(&key, self.now()) {
            return Ok(kept);
        }
        let Some(repository) = self
            .store
            .get_repository(repository_id)
            .await
            .map_err(store_error)?
        else {
            return Err(ApiError::NotFound(format!("repository {repository_id}")).into());
        };
        let dir = if self
            .issues
            .pull_requests_need_checkout(&repository)
            .await
            .map_err(listing_error)?
        {
            Some(Path::new(&self.primary_checkout(&repository).await?.path).to_path_buf())
        } else {
            None
        };
        let source = self
            .issues
            .pull_requests(&repository, dir.as_deref())
            .await
            .map_err(listing_error)?;
        let found = source
            .pull_requests(&key.1, &CancellationToken::new())
            .await
            .map_err(listing_error)?;
        self.pull_requests.keep(key, self.now(), &found);
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use jsonrpsee::core::params::ObjectParams;
    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::OtApiServer as _;
    use serde_json::{Value, json};

    use super::*;
    use crate::Config;

    async fn call(
        module: &jsonrpsee::Methods,
        method: &str,
        params: Value,
    ) -> anyhow::Result<Value> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = params {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(module.call(method, object).await?)
    }

    #[tokio::test]
    async fn pull_requests_are_listed_and_searched_on_the_fake() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            ..Config::default()
        };
        let module = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .into_rpc();
        let repo = call(
            &module,
            "repository.register",
            json!({ "repository": { "name": "app" } }),
        )
        .await?;
        let id = repo["id"].clone();
        let numbers = |list: &Value| -> Vec<u64> {
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(|pull| pull["number"].as_u64())
                .collect()
        };
        let open = call(&module, "pullRequests.list", json!({ "repositoryId": id })).await?;
        assert_eq!(numbers(&open), [15, 14, 11]);
        assert_eq!(open[2]["fromFork"], json!(true));
        let merged = call(
            &module,
            "pullRequests.list",
            json!({ "repositoryId": id, "query": "file index" }),
        )
        .await?;
        assert_eq!(numbers(&merged), [12]);
        assert_eq!(merged[0]["state"], json!("merged"));
        assert_eq!(merged[0]["branch"], json!("perf/file-index"));
        let by_number = call(
            &module,
            "pullRequests.list",
            json!({ "repositoryId": id, "query": "#9" }),
        )
        .await?;
        assert_eq!(numbers(&by_number), [9]);
        Ok(())
    }
}
