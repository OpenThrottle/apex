//! The local models driver (plan 22da6d99): open models served by Ollama, LM Studio or any other
//! OpenAI-compatible endpoint, run through OpenCode.
//!
//! OpenCode owns the tool loop for any provider, so this is the [`crate::opencode`] driver with a
//! provider of its own injected: the same CLI, permission rules, decoder and session ids. The
//! endpoint is never written to disk. It goes into the same `OPENCODE_CONFIG_CONTENT` JSON that
//! carries the permission rules, as a `provider.local` block:
//!
//! ```json
//! {"provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"Local models",
//!   "options":{"baseURL":"http://localhost:11434/v1","apiKey":"…"},
//!   "models":{"qwen3:8b":{"name":"qwen3:8b"}}}},
//!  "permission":{…}}
//! ```
//!
//! and the model is named `-m local/<model>`. A run's MCP servers follow the permission rules as
//! the `opencode` driver renders them ([`OpencodeDriver::mcp_servers`]). An endpoint's key reaches the child only inside that
//! variable, never the argv.
//!
//! The argv and environment are the `opencode` driver's ([`OpencodeDriver::args`],
//! [`OpencodeDriver::env`]): OpenCode 2's `run --standalone`, with the working directory in `PWD`.
//! Only the model and the config differ.
//!
//! The endpoint and the models it serves are not this crate's to find: whoever owns the setting
//! (`ot-service`) discovers them and puts them in the shared [`LocalModels`].

use std::ffi::OsString;
use std::sync::{Arc, Mutex, PoisonError};

use ot_api::domain::{DriverCapabilities, ModelOption};
use serde_json::Value;

use crate::opencode::{BINARY, OpencodeDecoder, OpencodeDriver};
use crate::{
    AgentDriver, AllowedCommandForm, Binary, CommandSpec, Decoder, DriverTraits, RunRequest,
    SecretStore, SecretValue,
};

/// The driver's id, and the id of the provider it injects into OpenCode.
pub const ID: &str = "local";
/// What the composer and settings call it.
pub const NAME: &str = "Local models";
/// The AI SDK package OpenCode loads for an OpenAI-compatible endpoint.
const PROVIDER_PACKAGE: &str = "@ai-sdk/openai-compatible";

/// Where the models are served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalEndpoint {
    /// The OpenAI-compatible base URL (`http://localhost:11434/v1`), without a trailing slash.
    pub base_url: String,
    /// The endpoint's API key, when it asks for one. Never printed ([`SecretValue`]).
    pub api_key: Option<SecretValue>,
}

/// What [`LocalDriver::unavailable`] says before any endpoint is set.
pub const NOT_CONFIGURED: &str = "no endpoint is configured: choose one in Settings, Local models";

/// Where the endpoint's key is saved.
#[derive(Clone, Debug)]
pub struct KeySource {
    pub store: Arc<dyn SecretStore>,
    pub secret_ref: String,
}

#[derive(Debug, Default)]
struct Shared {
    endpoint: Option<LocalEndpoint>,
    /// Read before each run; without one the endpoint's key is used as it was set.
    key: Option<KeySource>,
    models: Vec<ModelOption>,
    unavailable: Option<String>,
}

/// The endpoint in use and the models it serves, shared between the driver and whoever keeps them
/// current. Empty until set: the driver then offers no models and refuses to run.
#[derive(Clone, Debug, Default)]
pub struct LocalModels(Arc<Mutex<Shared>>);

impl LocalModels {
    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replace the endpoint and its models; `None` when no endpoint is configured.
    pub fn set(&self, endpoint: Option<LocalEndpoint>, models: Vec<ModelOption>) {
        let mut shared = self.shared();
        shared.endpoint = endpoint;
        shared.models = models;
        shared.unavailable = None;
    }

    /// Replace the endpoint and keep the models: the setting changed and nobody has asked the
    /// new endpoint yet.
    pub fn set_endpoint(&self, endpoint: Option<LocalEndpoint>) {
        self.shared().endpoint = endpoint;
    }

    /// Use the endpoint at `base_url` with the key kept in `key`. A key already read for the same
    /// URL is kept until the next [`Self::read_key`].
    pub fn set_source(&self, base_url: Option<String>, key: KeySource) {
        let mut shared = self.shared();
        let held = shared.endpoint.take();
        shared.endpoint = base_url.map(|base_url| LocalEndpoint {
            api_key: held
                .filter(|held| held.base_url == base_url)
                .and_then(|held| held.api_key),
            base_url,
        });
        shared.key = Some(key);
    }

    /// Read the endpoint's key from where it is saved and use it from now on. Waits for 1Password
    /// when it is a reference.
    ///
    /// # Errors
    /// Why the key could not be read, for people.
    pub async fn read_key(&self) -> Result<Option<SecretValue>, String> {
        let source = self.shared().key.clone();
        let Some(source) = source else {
            return Ok(self.endpoint().and_then(|endpoint| endpoint.api_key));
        };
        let read = crate::secrets::get(&source.store, source.secret_ref)
            .await
            .map_err(|err| format!("the endpoint's API key could not be read: {err}"));
        if let Some(endpoint) = &mut self.shared().endpoint {
            endpoint.api_key = read.clone().unwrap_or_default();
        }
        read
    }

    /// Replace the models with what the endpoint just served, and say why a run cannot start
    /// when it cannot (the endpoint does not answer, or serves nothing).
    pub fn set_models(&self, models: Vec<ModelOption>, unavailable: Option<String>) {
        let mut shared = self.shared();
        shared.models = models;
        shared.unavailable = unavailable;
    }

    #[must_use]
    pub fn endpoint(&self) -> Option<LocalEndpoint> {
        self.shared().endpoint.clone()
    }

    /// The models the endpoint served when last asked, the default first.
    #[must_use]
    pub fn models(&self) -> Vec<ModelOption> {
        self.shared().models.clone()
    }

    /// Why a run cannot start: what the last ask found, or that no endpoint is set.
    #[must_use]
    pub fn unavailable(&self) -> Option<String> {
        let shared = self.shared();
        shared
            .unavailable
            .clone()
            .or_else(|| shared.endpoint.is_none().then(|| NOT_CONFIGURED.to_owned()))
    }
}

/// OpenCode on a local endpoint.
#[derive(Clone, Debug)]
pub struct LocalDriver {
    /// The executable: `opencode` off PATH unless overridden ([`BINARY`]).
    pub program: OsString,
    /// The installed CLI it needs: OpenCode's ([`BINARY`]), with its install hint.
    pub binary: Binary,
    pub models: LocalModels,
}

impl Default for LocalDriver {
    fn default() -> Self {
        Self::new(LocalModels::default())
    }
}

/// A JSON string literal.
fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

impl LocalDriver {
    /// The driver over `models`, which its owner keeps current.
    #[must_use]
    pub fn new(models: LocalModels) -> Self {
        Self {
            program: BINARY.program(),
            binary: BINARY,
            models,
        }
    }

    /// The argument vector for `request` (already adapted) on `model`, an id the endpoint serves.
    /// The prompt is last, after `--`.
    #[must_use]
    pub fn args(request: &RunRequest, model: &str) -> Vec<String> {
        OpencodeDriver::args(&RunRequest {
            model: Some(format!("{ID}/{model}")),
            ..request.clone()
        })
    }

    /// The inline config (`OPENCODE_CONFIG_CONTENT`): the `local` provider at `endpoint` offering
    /// `model`, then `rules`, the `opencode` driver's permission rules and MCP servers, unchanged
    /// and in their order ([`OpencodeDriver::request_rules`]).
    #[must_use]
    pub fn config(endpoint: &LocalEndpoint, model: &str, rules: &str) -> String {
        let mut options = format!("\"baseURL\":{}", quoted(&endpoint.base_url));
        if let Some(key) = &endpoint.api_key {
            options.push_str(&format!(",\"apiKey\":{}", quoted(key.expose())));
        }
        let model = quoted(model);
        format!(
            "{{\"provider\":{{{}:{{\"npm\":{},\"name\":{},\"options\":{{{options}}},\"models\":{{{model}:{{\"name\":{model}}}}}}}}},{rules}}}",
            quoted(ID),
            quoted(PROVIDER_PACKAGE),
            quoted(NAME),
        )
    }

    /// The model a request runs on: the one it names (with or without the `local/` prefix), else
    /// the endpoint's default.
    fn model(&self, request: &RunRequest) -> Result<String, String> {
        let named = request
            .model
            .as_deref()
            .map(str::trim)
            .map(|model| {
                model
                    .strip_prefix(ID)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or(model)
            })
            .filter(|model| !model.is_empty())
            .map(str::to_owned);
        named
            .or_else(|| {
                let models = self.models.models();
                models
                    .iter()
                    .find(|model| model.is_default)
                    .or(models.first())
                    .map(|model| model.id.clone())
            })
            .ok_or_else(|| "pick a local model: the endpoint lists none".to_owned())
    }
}

impl AgentDriver for LocalDriver {
    /// No native allow-list is rendered yet (plan 01a2804e: PR2 or the ACP driver adds it).
    fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
        AllowedCommandForm::Unsupported
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            // The provider block declares no image input, so OpenCode would not send one.
            images: false,
            ..OpencodeDriver::capabilities_as(ID, NAME, self.models.models())
        }
    }

    fn binary(&self) -> Option<Binary> {
        Some(self.binary)
    }

    fn unavailable(&self) -> Option<String> {
        self.models.unavailable()
    }

    fn version_gated(&self) -> bool {
        true
    }

    fn unsupported_version(&self, version: &str) -> Option<String> {
        crate::opencode::unsupported_version(version)
    }

    fn traits(&self) -> DriverTraits {
        OpencodeDriver::cli_traits()
    }

    fn before_run(&self) -> crate::mcp::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { self.models.read_key().await.map(drop) })
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let request = &OpencodeDriver::adapt(request);
        if let Some(effort) = request.effort.as_deref().filter(|e| !e.is_empty()) {
            return Err(format!("local models have no effort setting ({effort:?})"));
        }
        let endpoint = self.models.endpoint().ok_or(NOT_CONFIGURED)?;
        let model = self.model(request)?;
        let env = OpencodeDriver::env(
            Self::config(&endpoint, &model, &OpencodeDriver::request_rules(request)),
            request.cwd.as_deref(),
        );
        Ok(CommandSpec {
            program: self.program.clone(),
            args: Self::args(request, &model)
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: request.cwd.clone(),
            env,
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(OpencodeDecoder::default())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use ot_api::domain::{McpName, McpResolution, McpResolvedTransport, McpServerSpec};

    use crate::opencode::CONFIG_ENV;
    use crate::record::sanitize::{PathToken, Sanitizer};
    use crate::{PermissionMode, Session, child_env};

    /// What a local server says when the prompt does not fit, as OpenCode 2.4.1 passes it on
    /// (`provider.invalid-request` with the server's message): llama-server 9620's and Ollama
    /// 0.40.22's texts, from their binaries. No overflowing run has been recorded.
    #[test]
    fn a_local_server_s_full_context_is_an_overflow() {
        for text in [
            "request (40000 tokens) exceeds the available context size (32768 tokens), try increasing it",
            "the input length (9000 tokens) exceeds the context length (8192)",
            "input exceeds maximum context length and cannot be truncated further",
            // Recorded from a real run: Ollama 0.40.22 with a 2048-token window, through OpenCode 2.4.1.
            "the prompt is longer than the context length currently available to the model; shorten the prompt, adjust the context length in settings, or use a model with a longer context length",
        ] {
            let line = serde_json::json!({"type": "error", "sessionID": "ses_1",
                "error": {"type": "provider.invalid-request", "message": text, "status": 400}})
            .to_string();
            let message =
                crate::testing::assert_context_overflow(&mut OpencodeDecoder::default(), &[&line]);
            assert_eq!(message, text);
        }
        // llama.cpp's error type, when the body is passed on whole.
        let line = serde_json::json!({"type": "error", "sessionID": "ses_1",
            "error": {"type": "provider.invalid-request", "message": "Bad Request", "status": 400,
                "response": {"body": "{\"error\":{\"code\":400,\"type\":\"exceed_context_size_error\"}}"}}})
        .to_string();
        crate::testing::assert_context_overflow(&mut OpencodeDecoder::default(), &[&line]);
    }

    #[test]
    fn a_local_server_that_is_down_is_not_an_overflow() {
        for text in [
            "Cannot connect to API: connect ECONNREFUSED 127.0.0.1:11434",
            "model 'qwen3:8b' not found",
        ] {
            let line = serde_json::json!({"type": "error", "sessionID": "ses_1",
                "error": {"type": "unknown", "message": text}})
            .to_string();
            crate::testing::assert_not_context_overflow(&mut OpencodeDecoder::default(), &[&line]);
        }
    }

    const KEY: &str = "local-key-0123456789";

    fn endpoint(key: Option<&str>) -> LocalEndpoint {
        LocalEndpoint {
            base_url: "http://localhost:11434/v1".to_owned(),
            api_key: key.map(SecretValue::new),
        }
    }

    fn model(id: &str, is_default: bool) -> ModelOption {
        ModelOption {
            id: id.to_owned(),
            name: id.to_owned(),
            is_default,
            context_window: None,
            removed: false,
        }
    }

    fn driver(key: Option<&str>) -> LocalDriver {
        let models = LocalModels::default();
        models.set(
            Some(endpoint(key)),
            vec![model("qwen3:8b", true), model("llama3.3", false)],
        );
        LocalDriver {
            program: "opencode".into(),
            ..LocalDriver::new(models)
        }
    }

    fn request(permission: PermissionMode) -> RunRequest {
        RunRequest {
            permission,
            cwd: Some(PathBuf::from(ot_platform::abs!("/work"))),
            model: Some("qwen3:8b".to_owned()),
            ..RunRequest::new("hi", Uuid::nil())
        }
    }

    fn args(spec: &CommandSpec) -> Vec<String> {
        spec.args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn config(spec: &CommandSpec) -> String {
        spec.env
            .iter()
            .find(|(name, _)| name == CONFIG_ENV)
            .map(|(_, value)| value.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    const PROVIDER: &str = r#""provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"Local models","options":{"baseURL":"http://localhost:11434/v1"},"models":{"qwen3:8b":{"name":"qwen3:8b"}}}}"#;
    const PROVIDER_WITH_KEY: &str = r#""provider":{"local":{"npm":"@ai-sdk/openai-compatible","name":"Local models","options":{"baseURL":"http://localhost:11434/v1","apiKey":"local-key-0123456789"},"models":{"qwen3:8b":{"name":"qwen3:8b"}}}}"#;

    #[test]
    fn each_access_mode_pins_the_argv_and_the_exact_config() -> anyhow::Result<()> {
        let rules = [
            (PermissionMode::Default, "deny", "deny", false),
            (PermissionMode::AcceptEdits, "allow", "deny", false),
            (PermissionMode::Bypass, "allow", "allow", true),
        ];
        // Supervised and accept-edits deny the automation tools and turn automations off, as
        // the OpenCode driver does.
        let automations = |auto: bool| {
            if auto {
                (r#""automation_*":"allow""#, "")
            } else {
                (r#""automation_*":"deny""#, r#","automations":false"#)
            }
        };
        for (key, provider) in [(None, PROVIDER), (Some(KEY), PROVIDER_WITH_KEY)] {
            for (permission, edit, bash, auto) in rules {
                let spec = driver(key)
                    .command(&request(permission))
                    .map_err(anyhow::Error::msg)?;
                let mut expected = vec!["run", "--standalone", "--format", "json"];
                if auto {
                    expected.push("--auto");
                }
                expected.extend(["-m", "local/qwen3:8b", "--", "hi"]);
                assert_eq!(args(&spec), expected, "{permission:?}");
                let (automation, off) = automations(auto);
                assert_eq!(
                    config(&spec),
                    format!(
                        r#"{{{provider},"permission":{{"edit":"{edit}","bash":"{bash}",{automation},"external_directory":{{"*":"deny"}}}}{off}}}"#
                    ),
                    "{permission:?}"
                );
                assert_eq!(spec.cwd, Some(PathBuf::from(ot_platform::abs!("/work"))));
                assert_eq!(spec.program, "opencode");
            }
        }
        Ok(())
    }

    #[test]
    fn the_permission_rules_are_the_opencode_drivers_in_their_order() -> anyhow::Result<()> {
        let dirs = [PathBuf::from("/a \"b\"/"), PathBuf::from("/c")];
        let mcp = McpResolution {
            included: vec![McpServerSpec {
                name: "browser".parse::<McpName>()?,
                transport: McpResolvedTransport::Stdio {
                    command: "/opt/ot/ot-mcp".to_owned(),
                    args: vec!["--browser".to_owned()],
                    env: BTreeMap::new(),
                },
                allowed_tools: vec!["*".to_owned()],
            }],
            skipped: Vec::new(),
        };
        let rules =
            OpencodeDriver::permission_rules(PermissionMode::AcceptEdits, &dirs, Some(&mcp), &[]);
        let config = LocalDriver::config(&endpoint(None), "qwen3:8b", &rules);
        assert!(rules.contains(r#""browser_*":"allow""#), "{rules}");
        assert!(config.ends_with(&format!("{rules}}}")), "{config}");
        let deny = config.find(r#""*":"deny""#).unwrap_or(usize::MAX);
        let allow = config.find(r#""/a \"b\"/**":"allow""#).unwrap_or(0);
        assert!(deny < allow, "{config}");
        let json: Value = serde_json::from_str(&config)?;
        assert_eq!(json["permission"]["edit"], "allow");
        assert_eq!(
            json["provider"]["local"]["options"]["baseURL"],
            "http://localhost:11434/v1"
        );
        Ok(())
    }

    #[test]
    fn a_model_id_or_url_with_quotes_stays_valid_json() -> anyhow::Result<()> {
        let odd = LocalEndpoint {
            base_url: "http://host/v\"1".to_owned(),
            api_key: Some(SecretValue::new("k\"ey\\")),
        };
        let config = LocalDriver::config(
            &odd,
            "hf.co/a\"b:Q4",
            &OpencodeDriver::permission_rules(PermissionMode::Default, &[], None, &[]),
        );
        let json: Value = serde_json::from_str(&config)?;
        let local = &json["provider"]["local"];
        assert_eq!(local["options"]["baseURL"], "http://host/v\"1");
        assert_eq!(local["options"]["apiKey"], "k\"ey\\");
        assert_eq!(local["models"]["hf.co/a\"b:Q4"]["name"], "hf.co/a\"b:Q4");
        Ok(())
    }

    #[test]
    fn the_key_is_in_the_config_variable_and_nowhere_else() -> anyhow::Result<()> {
        let spec = driver(Some(KEY))
            .command(&request(PermissionMode::Default))
            .map_err(anyhow::Error::msg)?;
        assert!(args(&spec).iter().all(|arg| !arg.contains(KEY)));
        assert!(!format!("{spec:?}").contains(KEY));
        assert!(!format!("{:?}", driver(Some(KEY))).contains(KEY));
        // The config, and the working directory as `PWD` (OpenCode 2 reads it from there).
        assert_eq!(spec.env.len(), 2);
        assert!(
            spec.env
                .iter()
                .any(|(name, value)| name == "PWD" && value == ot_platform::abs!("/work"))
        );
        // The child's allowlisted environment admits the run's own variable as given.
        let child = child_env::build(&[], driver(None).host_env(), &spec.env);
        let passed = child
            .vars
            .iter()
            .find(|(name, _)| name == CONFIG_ENV)
            .map(|(_, value)| value.to_string_lossy().into_owned());
        assert_eq!(passed, Some(config(&spec)));
        assert!(!format!("{child:?}").contains(KEY));
        Ok(())
    }

    #[test]
    fn a_recording_scrubs_the_key_wherever_the_cli_echoes_it() {
        let mut sanitizer = Sanitizer::new(vec![PathToken {
            path: KEY.to_owned(),
            token: "<LOCAL_API_KEY>",
        }]);
        let line = format!(
            r#"{{"type":"error","sessionID":"ses_1","error":{{"data":{{"message":"401 for key {KEY}"}}}}}}"#
        );
        let clean = sanitizer.stdout_line(&line);
        assert!(!clean.contains(KEY), "{clean}");
        assert!(clean.contains("<LOCAL_API_KEY>"));
        assert!(!sanitizer.text(&format!("apiKey={KEY}")).contains(KEY));
    }

    #[test]
    fn a_session_is_resumed_or_forked_and_the_system_prompt_leads_the_prompt() -> anyhow::Result<()>
    {
        let fork = RunRequest {
            session: Session::Fork {
                from: "ses_1".to_owned(),
                new: Uuid::nil(),
            },
            append_system_prompt: Some("Be terse.".to_owned()),
            ..request(PermissionMode::Default)
        };
        let spec = driver(None).command(&fork).map_err(anyhow::Error::msg)?;
        assert_eq!(
            args(&spec),
            [
                "run",
                "--standalone",
                "--format",
                "json",
                "-s",
                "ses_1",
                "--fork",
                "-m",
                "local/qwen3:8b",
                "--",
                "Be terse.\n\nhi"
            ]
        );
        let resume = RunRequest {
            session: Session::Resume("ses_2".to_owned()),
            ..request(PermissionMode::Default)
        };
        let spec = driver(None).command(&resume).map_err(anyhow::Error::msg)?;
        assert!(args(&spec).windows(2).any(|pair| pair == ["-s", "ses_2"]));
        assert!(!args(&spec).contains(&"--fork".to_owned()));
        Ok(())
    }

    #[test]
    fn no_model_named_is_the_default_and_a_prefixed_one_is_not_prefixed_twice() -> anyhow::Result<()>
    {
        let unnamed = RunRequest {
            model: None,
            ..request(PermissionMode::Default)
        };
        let spec = driver(None).command(&unnamed).map_err(anyhow::Error::msg)?;
        assert!(args(&spec).contains(&"local/qwen3:8b".to_owned()));
        let prefixed = RunRequest {
            model: Some("local/llama3.3".to_owned()),
            ..request(PermissionMode::Default)
        };
        let spec = driver(None)
            .command(&prefixed)
            .map_err(anyhow::Error::msg)?;
        assert!(args(&spec).contains(&"local/llama3.3".to_owned()));
        assert!(config(&spec).contains(r#""models":{"llama3.3":{"name":"llama3.3"}}"#));
        Ok(())
    }

    #[test]
    fn nothing_configured_no_models_and_an_effort_are_refused() {
        let empty = LocalDriver::default();
        assert_eq!(
            empty
                .command(&request(PermissionMode::Default))
                .err()
                .as_deref(),
            Some(NOT_CONFIGURED)
        );
        assert_eq!(empty.unavailable().as_deref(), Some(NOT_CONFIGURED));
        assert_eq!(driver(None).unavailable(), None);
        let down = driver(None);
        down.models
            .set_models(Vec::new(), Some("nothing is listening".to_owned()));
        assert_eq!(down.unavailable().as_deref(), Some("nothing is listening"));
        assert!(down.models.endpoint().is_some());
        let none = LocalDriver::default();
        none.models.set(Some(endpoint(None)), Vec::new());
        let unnamed = RunRequest {
            model: None,
            ..request(PermissionMode::Default)
        };
        assert!(none.command(&unnamed).is_err());
        let effort = RunRequest {
            effort: Some("high".to_owned()),
            ..request(PermissionMode::Default)
        };
        assert!(driver(None).command(&effort).is_err());
    }

    #[test]
    fn an_opencode_older_than_2_is_the_reason_it_is_unavailable() {
        let local = driver(None);
        assert_eq!(local.unsupported_version("opencode v2.4.1"), None);
        assert_eq!(
            crate::account::unavailable(&local, true, Some("2.4.1")),
            None
        );
        let reason = crate::account::unavailable(&local, true, Some("1.19.6")).unwrap_or_default();
        assert!(reason.contains("OpenCode 1.19.6 is too old"), "{reason}");
        // An endpoint that does not answer is said first: it is what to fix before the CLI.
        local
            .models
            .set_models(Vec::new(), Some("nothing is listening".to_owned()));
        assert_eq!(
            crate::account::unavailable(&local, true, Some("1.19.6")).as_deref(),
            Some("nothing is listening")
        );
    }

    #[test]
    fn it_declares_the_discovered_models_and_opencodes_limits() {
        let local = driver(None).capabilities();
        let opencode = OpencodeDriver::default().capabilities();
        assert_eq!(local.id, "local");
        assert_eq!(local.name, "Local models");
        let ids: Vec<&str> = local.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["qwen3:8b", "llama3.3"]);
        assert!(local.efforts.is_empty());
        assert_eq!(local.access_modes, opencode.access_modes);
        assert_eq!(local.max_targets, opencode.max_targets);
        assert_eq!(local.fork, opencode.fork);
        assert!(local.mcp && opencode.mcp);
        assert!(LocalDriver::default().capabilities().models.is_empty());
        assert_eq!(driver(None).binary(), OpencodeDriver::default().binary());
    }
}
