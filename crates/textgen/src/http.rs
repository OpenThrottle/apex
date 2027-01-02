//! Dedicated generators: a model behind an HTTP API, with its key in the secret store (the macOS
//! Keychain) under [`key_ref`]. OpenAI, OpenRouter and any OpenAI-compatible endpoint (Ollama,
//! LM Studio) speak Chat Completions; Anthropic speaks Messages.
//!
//! A key never leaves this module except in the request's own header: errors carry the HTTP
//! status and the provider's message, never the key or the request.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ot_agents::SecretStore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{GenError, GenFuture, Generator, Prompt};

/// The most tokens a generation may produce; a PR body is the longest kind.
const MAX_TOKENS: u32 = 1_024;
/// How long one HTTP request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Anthropic's API version header.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// The most characters of a provider's error message kept.
const ERROR_KEEP: usize = 300;

/// Which HTTP API a dedicated generator calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    OpenAi,
    Anthropic,
    OpenRouter,
    /// Any endpoint that speaks OpenAI's Chat Completions (Ollama, LM Studio, vLLM); needs a base
    /// URL, and a key only if the endpoint asks for one.
    Compatible,
}

impl Provider {
    pub const ALL: [Self; 4] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::OpenRouter,
        Self::Compatible,
    ];

    /// The wire name (`open_ai`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenAi => "open_ai",
            Self::Anthropic => "anthropic",
            Self::OpenRouter => "open_router",
            Self::Compatible => "compatible",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == name)
    }

    /// What settings shows.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::OpenRouter => "OpenRouter",
            Self::Compatible => "OpenAI-compatible",
        }
    }

    /// The API's base URL when settings give none; `None` for [`Self::Compatible`], which must.
    #[must_use]
    pub const fn default_base_url(self) -> Option<&'static str> {
        match self {
            Self::OpenAi => Some("https://api.openai.com/v1"),
            Self::Anthropic => Some("https://api.anthropic.com/v1"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Self::Compatible => None,
        }
    }

    /// The model used when settings name none: the provider's small fast one where there is a
    /// stable alias, else `None` (settings must name one).
    #[must_use]
    pub const fn default_model(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => Some("claude-haiku-5-5"),
            Self::OpenAi | Self::OpenRouter | Self::Compatible => None,
        }
    }

    /// Whether a request without a key is refused before it is sent.
    #[must_use]
    pub const fn needs_key(self) -> bool {
        !matches!(self, Self::Compatible)
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The secret-store ref of `provider`'s API key.
#[must_use]
pub fn key_ref(provider: Provider) -> String {
    format!("textgen/{}/api-key", provider.as_str())
}

/// A generator that calls a model over HTTP.
#[derive(Clone)]
pub struct HttpGenerator {
    provider: Provider,
    base_url: String,
    model: String,
    secrets: Arc<dyn SecretStore>,
    http: reqwest::Client,
}

impl fmt::Debug for HttpGenerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpGenerator")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl HttpGenerator {
    /// A generator for `provider` at `base_url` (its default when `None`) on `model` (its default
    /// when `None`), reading the key from `secrets`.
    ///
    /// # Errors
    /// [`GenError::Unavailable`] when there is no base URL or no model to use, or the base URL is
    /// not `http(s)://`, or the HTTP client cannot be set up.
    pub fn new(
        provider: Provider,
        base_url: Option<&str>,
        model: Option<&str>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, GenError> {
        let base_url = base_url
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .or(provider.default_base_url())
            .ok_or_else(|| GenError::Unavailable(format!("{provider} needs a base URL")))?;
        let base_url = ot_api::normalize_base_url(base_url).map_err(GenError::Unavailable)?;
        let model = model
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .or(provider.default_model())
            .ok_or_else(|| GenError::Unavailable(format!("{provider} needs a model")))?
            .to_owned();
        let http = ot_oauth::https_client(REQUEST_TIMEOUT)
            .map_err(|err| GenError::Unavailable(err.to_string()))?;
        Ok(Self {
            provider,
            base_url,
            model,
            secrets,
            http,
        })
    }

    async fn key(&self) -> Result<Option<String>, GenError> {
        let key = ot_agents::secrets::get(&self.secrets, key_ref(self.provider))
            .await
            .map_err(|err| GenError::Unavailable(err.to_string()))?
            .map(|value| value.expose().to_owned());
        if key.is_none() && self.provider.needs_key() {
            return Err(GenError::Unavailable(format!(
                "no {} API key is saved",
                self.provider
            )));
        }
        Ok(key)
    }

    /// The URL and JSON body of `prompt`'s request.
    fn body(&self, prompt: &Prompt) -> (String, Value) {
        match self.provider {
            Provider::Anthropic => (
                format!("{}/messages", self.base_url),
                json!({
                    "model": self.model,
                    "max_tokens": MAX_TOKENS,
                    "system": prompt.system,
                    "messages": [{ "role": "user", "content": prompt.user }],
                }),
            ),
            Provider::OpenAi | Provider::OpenRouter | Provider::Compatible => (
                format!("{}/chat/completions", self.base_url),
                json!({
                    "model": self.model,
                    "messages": [
                        { "role": "system", "content": prompt.system },
                        { "role": "user", "content": prompt.user },
                    ],
                }),
            ),
        }
    }

    async fn run(&self, prompt: &Prompt) -> Result<String, GenError> {
        let key = self.key().await?;
        let (url, body) = self.body(prompt);
        let mut request = self.http.post(&url).json(&body);
        if let Some(key) = &key {
            request = match self.provider {
                Provider::Anthropic => request
                    .header("x-api-key", key)
                    .header("anthropic-version", ANTHROPIC_VERSION),
                _ => request.bearer_auth(key),
            };
        } else if self.provider == Provider::Anthropic {
            request = request.header("anthropic-version", ANTHROPIC_VERSION);
        }
        if self.provider == Provider::OpenRouter {
            request = request
                .header("HTTP-Referer", "https://openthrottle.dev")
                .header("X-Title", "OpenThrottle");
        }
        let response = request
            .send()
            .await
            .map_err(|err| GenError::Failed(format!("{}: {}", self.provider, err.without_url())))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|err| GenError::Failed(format!("{}: {}", self.provider, err.without_url())))?;
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(GenError::Failed(format!(
                "{} answered {}: {}",
                self.provider,
                status.as_u16(),
                error_message(&json, &text)
            )));
        }
        answer(self.provider, &json).ok_or(GenError::Unusable)
    }
}

/// The provider's own error message, or the start of the body, cut to a few hundred characters.
#[must_use]
pub fn error_message(json: &Value, body: &str) -> String {
    let message = json
        .pointer("/error/message")
        .or_else(|| json.get("error"))
        .or_else(|| json.get("message"))
        .and_then(Value::as_str)
        .unwrap_or(body)
        .trim();
    message.chars().take(ERROR_KEEP).collect()
}

/// The answer text in a successful response.
fn answer(provider: Provider, json: &Value) -> Option<String> {
    match provider {
        Provider::Anthropic => {
            let texts: Vec<&str> = json
                .get("content")?
                .as_array()?
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect();
            (!texts.is_empty()).then(|| texts.join(""))
        }
        Provider::OpenAi | Provider::OpenRouter | Provider::Compatible => json
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

impl Generator for HttpGenerator {
    fn label(&self) -> String {
        format!("{} · {}", self.provider.as_str(), self.model)
    }

    fn complete<'a>(&'a self, prompt: &'a Prompt) -> GenFuture<'a> {
        Box::pin(self.run(prompt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TextContext, TextKind};
    use ot_agents::SecretValue;
    use ot_agents::secrets::MemorySecretStore;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// One captured request: its head (request line and headers, lower-cased names) and body.
    struct Captured {
        head: String,
        body: Value,
    }

    /// Serve one request on a loopback port with `status` and `body`; returns the base URL and the
    /// request once it arrives.
    async fn serve_once(
        status: u16,
        body: Value,
    ) -> anyhow::Result<(String, tokio::task::JoinHandle<anyhow::Result<Captured>>)> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut length = 0_usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await?;
                if line.trim().is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse()?;
                }
                head.push_str(&lower);
            }
            let mut raw = vec![0_u8; length];
            reader.read_exact(&mut raw).await?;
            let reply = body.to_string();
            let response = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
            reader.get_mut().write_all(response.as_bytes()).await?;
            Ok(Captured {
                head,
                body: serde_json::from_slice(&raw)?,
            })
        });
        Ok((base, task))
    }

    fn secrets(provider: Provider, key: &str) -> anyhow::Result<Arc<dyn SecretStore>> {
        let store = MemorySecretStore::new();
        store.put(&key_ref(provider), &SecretValue::new(key))?;
        Ok(Arc::new(store))
    }

    fn prompt() -> Prompt {
        Prompt::new(TextKind::Title, &TextContext::new("why won't otd start"))
    }

    #[test]
    fn providers_round_trip_and_name_their_defaults() {
        for provider in Provider::ALL {
            assert_eq!(Provider::parse(provider.as_str()), Some(provider));
        }
        assert_eq!(key_ref(Provider::OpenAi), "textgen/open_ai/api-key");
        assert!(Provider::Compatible.default_base_url().is_none());
        assert!(!Provider::Compatible.needs_key());
    }

    #[test]
    fn construction_needs_a_url_and_a_model() {
        let store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
        assert!(matches!(
            HttpGenerator::new(Provider::Compatible, None, Some("m"), store.clone()),
            Err(GenError::Unavailable(_))
        ));
        assert!(matches!(
            HttpGenerator::new(Provider::OpenAi, None, None, store.clone()),
            Err(GenError::Unavailable(_))
        ));
        assert!(matches!(
            HttpGenerator::new(Provider::OpenAi, Some("ftp://x"), Some("m"), store.clone()),
            Err(GenError::Unavailable(_))
        ));
        let generator = HttpGenerator::new(Provider::Anthropic, None, None, store);
        assert!(
            generator.is_ok_and(|g| g.label() == "anthropic · claude-haiku-5-5"
                && g.base_url == "https://api.anthropic.com/v1")
        );
    }

    #[tokio::test]
    async fn openai_compatible_sends_chat_completions_with_a_bearer_key() -> anyhow::Result<()> {
        let (base, request) = serve_once(
            200,
            json!({ "choices": [{ "message": { "role": "assistant", "content": "Daemon start-up" } }] }),
        )
        .await?;
        let generator = HttpGenerator::new(
            Provider::OpenAi,
            Some(&base),
            Some("small"),
            secrets(Provider::OpenAi, "sk-test")?,
        )?;
        let answer = generator.complete(&prompt()).await;
        assert_eq!(answer, Ok("Daemon start-up".to_owned()));
        let captured = request.await??;
        assert!(captured.head.starts_with("post /v1/chat/completions "));
        assert!(captured.head.contains("authorization: bearer sk-test"));
        assert_eq!(captured.body["model"], "small");
        assert_eq!(captured.body["messages"][0]["role"], "system");
        assert_eq!(
            captured.body["messages"][1]["content"],
            "why won't otd start"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_key_kept_in_1password_is_sent() -> anyhow::Result<()> {
        let op = ot_agents::testing::FakeOp::printing("sk-from-op")?;
        let store = op.store();
        store.put(
            &key_ref(Provider::OpenAi),
            &SecretValue::new("op://Work/OpenAI/key"),
        )?;
        let (base, request) = serve_once(
            200,
            json!({ "choices": [{ "message": { "role": "assistant", "content": "ok" } }] }),
        )
        .await?;
        let generator = HttpGenerator::new(Provider::OpenAi, Some(&base), Some("m"), store)?;
        assert!(op.calls().is_empty());
        generator.complete(&prompt()).await?;
        let head = request.await??.head;
        assert!(head.contains("authorization: bearer sk-from-op"), "{head}");
        Ok(())
    }

    #[tokio::test]
    async fn anthropic_sends_messages_with_its_key_header() -> anyhow::Result<()> {
        let (base, request) = serve_once(
            200,
            json!({ "content": [{ "type": "text", "text": "Daemon " }, { "type": "text", "text": "start-up" }] }),
        )
        .await?;
        let generator = HttpGenerator::new(
            Provider::Anthropic,
            Some(&base),
            None,
            secrets(Provider::Anthropic, "sk-ant")?,
        )?;
        assert_eq!(
            generator.complete(&prompt()).await,
            Ok("Daemon start-up".to_owned())
        );
        let captured = request.await??;
        assert!(captured.head.starts_with("post /v1/messages "));
        assert!(captured.head.contains("x-api-key: sk-ant"));
        assert!(captured.head.contains("anthropic-version: 2023-06-01"));
        assert_eq!(captured.body["system"], TextKind::Title.instructions());
        assert_eq!(captured.body["max_tokens"], MAX_TOKENS);
        Ok(())
    }

    #[tokio::test]
    async fn an_error_carries_the_status_and_message_but_never_the_key() -> anyhow::Result<()> {
        let (base, request) =
            serve_once(401, json!({ "error": { "message": "invalid api key" } })).await?;
        let generator = HttpGenerator::new(
            Provider::OpenRouter,
            Some(&base),
            Some("m"),
            secrets(Provider::OpenRouter, "sk-or-secret")?,
        )?;
        let error = generator.complete(&prompt()).await;
        let _ = request.await??;
        let message = match error {
            Err(GenError::Failed(message)) => message,
            other => anyhow::bail!("expected a failure, got {other:?}"),
        };
        assert!(message.contains("401"));
        assert!(message.contains("invalid api key"));
        assert!(!message.contains("sk-or-secret"));
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_key_is_refused_before_sending_except_for_compatible() -> anyhow::Result<()> {
        let empty: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
        let generator = HttpGenerator::new(Provider::OpenAi, None, Some("m"), empty.clone())?;
        assert!(matches!(
            generator.complete(&prompt()).await,
            Err(GenError::Unavailable(_))
        ));
        let (base, request) = serve_once(
            200,
            json!({ "choices": [{ "message": { "content": "Local title" } }] }),
        )
        .await?;
        let local = HttpGenerator::new(Provider::Compatible, Some(&base), Some("llama"), empty)?;
        assert_eq!(
            local.complete(&prompt()).await,
            Ok("Local title".to_owned())
        );
        assert!(!request.await??.head.contains("authorization"));
        Ok(())
    }
}
