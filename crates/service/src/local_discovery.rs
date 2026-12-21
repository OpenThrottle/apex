//! Which models a local endpoint serves (plan 22da6d99): `GET <base>/models` in OpenAI's shape
//! (`data[].id`), with the endpoint's key as a bearer token when one is saved.
//!
//! A local server is either up or not, so a request gives up after [`REQUEST_TIMEOUT`]. An answer
//! is reused for as long as an `agents.list` status ([`TTL`]), a failure for [`FAILURE_TTL`]: the
//! composer asks on every open and must not wait on a dead endpoint each time. Errors carry the
//! status and the server's message, never the key.

use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ot_agents::SecretValue;
use ot_agents::account::TTL;
use ot_api::domain::ModelOption;
use serde_json::Value;

/// How long the endpoint may take to answer.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
/// How long a failure is reused: short, so a server started a moment ago is found soon.
const FAILURE_TTL: Duration = Duration::from_secs(10);

/// Why the models could not be listed. Each message is shown to the user as it is.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DiscoveryError {
    #[error("nothing is listening at {base_url}")]
    Refused { base_url: String },
    #[error("{base_url} did not answer within {} seconds", REQUEST_TIMEOUT.as_secs())]
    TimedOut { base_url: String },
    #[error("cannot reach {base_url}: {detail}")]
    Unreachable { base_url: String, detail: String },
    #[error("{base_url} answered {status}: {message}")]
    Status {
        base_url: String,
        status: u16,
        message: String,
    },
    #[error("{base_url} did not answer with a model list")]
    Malformed { base_url: String },
    #[error("the HTTP client cannot be set up: {0}")]
    Setup(String),
}

/// The models `json` lists, in the server's order with the first as the default. `None` when it is
/// not a model list.
fn options(json: &Value) -> Option<Vec<ModelOption>> {
    let mut ids: Vec<&str> = Vec::new();
    for model in json.get("data")?.as_array()? {
        if let Some(id) = model.get("id").and_then(Value::as_str).map(str::trim)
            && !id.is_empty()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    Some(
        ids.into_iter()
            .enumerate()
            .map(|(at, id)| ModelOption {
                id: id.to_owned(),
                name: id.to_owned(),
                is_default: at == 0,
                context_window: None,
                removed: false,
            })
            .collect(),
    )
}

/// The models served at `base_url` (already normalized), asked now.
pub(crate) async fn fetch(
    http: &reqwest::Client,
    base_url: &str,
    key: Option<&SecretValue>,
) -> Result<Vec<ModelOption>, DiscoveryError> {
    let base = || base_url.to_owned();
    let mut request = http.get(format!("{base_url}/models"));
    if let Some(key) = key {
        request = request.bearer_auth(key.expose());
    }
    let failed = |err: reqwest::Error| {
        if err.is_timeout() {
            DiscoveryError::TimedOut { base_url: base() }
        } else if err.is_connect() {
            DiscoveryError::Refused { base_url: base() }
        } else {
            DiscoveryError::Unreachable {
                base_url: base(),
                detail: err.without_url().to_string(),
            }
        }
    };
    let response = request.send().await.map_err(failed)?;
    let status = response.status();
    let text = response.text().await.map_err(failed)?;
    let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(DiscoveryError::Status {
            base_url: base(),
            status: status.as_u16(),
            message: ot_textgen::http::error_message(&json, &text),
        });
    }
    options(&json).ok_or_else(|| DiscoveryError::Malformed { base_url: base() })
}

struct Entry {
    at: Instant,
    base_url: String,
    result: Result<Vec<ModelOption>, DiscoveryError>,
}

impl Entry {
    fn is_fresh(&self, base_url: &str) -> bool {
        let ttl = if self.result.is_ok() {
            TTL
        } else {
            FAILURE_TTL
        };
        self.base_url == base_url && self.at.elapsed() < ttl
    }
}

/// The endpoint's models, asked at most once per [`TTL`].
#[derive(Default)]
pub(crate) struct ModelDiscovery {
    http: OnceLock<Result<reqwest::Client, String>>,
    last: Mutex<Option<Entry>>,
}

impl std::fmt::Debug for ModelDiscovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelDiscovery").finish_non_exhaustive()
    }
}

impl ModelDiscovery {
    fn http(&self) -> Result<&reqwest::Client, DiscoveryError> {
        self.http
            .get_or_init(|| ot_oauth::https_client(REQUEST_TIMEOUT).map_err(|err| err.to_string()))
            .as_ref()
            .map_err(|err| DiscoveryError::Setup(err.clone()))
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<Entry>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget the last answer: the endpoint or its key changed.
    pub(crate) fn clear(&self) {
        *self.last() = None;
    }

    /// The models at `base_url`: the last answer while it is fresh, else asked now. `refresh` asks
    /// now regardless.
    pub(crate) async fn models(
        &self,
        base_url: &str,
        key: Option<&SecretValue>,
        refresh: bool,
    ) -> Result<Vec<ModelOption>, DiscoveryError> {
        if !refresh
            && let Some(entry) = self.last().as_ref()
            && entry.is_fresh(base_url)
        {
            return entry.result.clone();
        }
        let result = fetch(self.http()?, base_url, key).await;
        *self.last() = Some(Entry {
            at: Instant::now(),
            base_url: base_url.to_owned(),
            result: result.clone(),
        });
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// Answer each of `replies` to one request on a loopback port, in order; returns the base URL
    /// and the request heads (lower-cased) once every reply is sent.
    async fn serve(
        replies: Vec<(u16, Value)>,
    ) -> anyhow::Result<(String, tokio::task::JoinHandle<anyhow::Result<Vec<String>>>)> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let mut heads = Vec::new();
            for (status, body) in replies {
                let (stream, _) = listener.accept().await?;
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).await?;
                    if line.trim().is_empty() {
                        break;
                    }
                    head.push_str(&line.to_ascii_lowercase());
                }
                let reply = body.to_string();
                let response = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                reader.get_mut().write_all(response.as_bytes()).await?;
                heads.push(head);
            }
            Ok(heads)
        });
        Ok((base, task))
    }

    fn ids(models: &[ModelOption]) -> Vec<&str> {
        models.iter().map(|model| model.id.as_str()).collect()
    }

    fn list(ids: &[&str]) -> Value {
        let data: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "id": id, "object": "model", "owned_by": "library" }))
            .collect();
        json!({ "object": "list", "data": data })
    }

    #[tokio::test]
    async fn the_models_come_back_in_order_with_the_first_as_default() -> anyhow::Result<()> {
        let (base, served) =
            serve(vec![(200, list(&["qwen3:8b", "llama3.3", "qwen3:8b"]))]).await?;
        let discovery = ModelDiscovery::default();
        let key = SecretValue::new("sk-local");
        let models = discovery.models(&base, Some(&key), false).await?;
        assert_eq!(ids(&models), ["qwen3:8b", "llama3.3"]);
        assert_eq!(models[0].name, "qwen3:8b");
        assert!(models[0].is_default && !models[1].is_default);
        let heads = served.await??;
        assert!(heads[0].starts_with("get /v1/models "), "{}", heads[0]);
        assert!(heads[0].contains("authorization: bearer sk-local"));
        Ok(())
    }

    #[tokio::test]
    async fn no_key_sends_no_authorization_and_an_empty_list_is_not_an_error() -> anyhow::Result<()>
    {
        let (base, served) = serve(vec![(200, list(&[]))]).await?;
        let models = ModelDiscovery::default().models(&base, None, false).await?;
        assert!(models.is_empty());
        assert!(!served.await??[0].contains("authorization"));
        Ok(())
    }

    #[tokio::test]
    async fn a_closed_port_is_refused_with_the_url() -> anyhow::Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        drop(listener);
        let error = ModelDiscovery::default().models(&base, None, false).await;
        assert_eq!(
            error,
            Err(DiscoveryError::Refused {
                base_url: base.clone()
            })
        );
        assert_eq!(
            error.err().map(|err| err.to_string()),
            Some(format!("nothing is listening at {base}"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_401_carries_the_status_and_message_but_never_the_key() -> anyhow::Result<()> {
        let (base, served) = serve(vec![(
            401,
            json!({ "error": { "message": "invalid api key" } }),
        )])
        .await?;
        let key = SecretValue::new("sk-local-secret");
        let error = ModelDiscovery::default()
            .models(&base, Some(&key), false)
            .await;
        served.await??;
        let Err(error) = error else {
            anyhow::bail!("expected a failure, got {error:?}");
        };
        assert!(matches!(error, DiscoveryError::Status { status: 401, .. }));
        let message = format!("{error} {error:?}");
        assert!(
            message.contains("answered 401: invalid api key"),
            "{message}"
        );
        assert!(!message.contains("sk-local-secret"));
        Ok(())
    }

    #[tokio::test]
    async fn something_that_is_not_a_model_list_is_malformed() -> anyhow::Result<()> {
        let (base, served) = serve(vec![(200, json!({ "models": [] }))]).await?;
        let error = ModelDiscovery::default().models(&base, None, false).await;
        served.await??;
        assert!(matches!(error, Err(DiscoveryError::Malformed { .. })));
        Ok(())
    }

    #[tokio::test]
    async fn an_answer_is_reused_until_refreshed_or_cleared() -> anyhow::Result<()> {
        let (base, served) = serve(vec![
            (200, list(&["a"])),
            (200, list(&["a", "b"])),
            (200, list(&["c"])),
        ])
        .await?;
        let discovery = ModelDiscovery::default();
        assert_eq!(ids(&discovery.models(&base, None, false).await?), ["a"]);
        assert_eq!(ids(&discovery.models(&base, None, false).await?), ["a"]);
        assert_eq!(ids(&discovery.models(&base, None, true).await?), ["a", "b"]);
        discovery.clear();
        assert_eq!(ids(&discovery.models(&base, None, false).await?), ["c"]);
        assert_eq!(served.await??.len(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn another_endpoint_is_asked_rather_than_answered_from_the_last() -> anyhow::Result<()> {
        let (first, a) = serve(vec![(200, list(&["a"]))]).await?;
        let (second, b) = serve(vec![(200, list(&["b"]))]).await?;
        let discovery = ModelDiscovery::default();
        assert_eq!(ids(&discovery.models(&first, None, false).await?), ["a"]);
        assert_eq!(ids(&discovery.models(&second, None, false).await?), ["b"]);
        a.await??;
        b.await??;
        Ok(())
    }
}
