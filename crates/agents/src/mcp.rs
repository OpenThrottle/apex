//! Turn the MCP servers enabled for a run into what its agent gets (OT plan c95247a4): a
//! driver-neutral [`McpResolution`] whose secrets are env var references, and the env vars that
//! carry them. A secret's value goes only into the child's environment ([`crate::child_env`]),
//! never into argv, a config file or a log.
//!
//! A server that cannot be set up (no secret saved, a runtime missing) is skipped with a reason;
//! the run goes on without it.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use ot_api::domain::{
    McpField, McpInstance, McpOAuthSecret, McpResolution, McpRuntime, McpSkipReason, McpSkipped,
    McpTransport, McpValue, mcp_preset, oauth_secret_ref, resolve_instance, transport_env_refs,
    transport_required_env,
};

use crate::secrets::{SecretStore, SecretValue};

/// What a run passes its agent: the servers, and the env vars their secrets travel in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreparedMcp {
    pub resolution: McpResolution,
    /// `(var, value)` for each secret of an included server. Set on the child only.
    pub env: Vec<(String, SecretValue)>,
}

impl PreparedMcp {
    /// [`Self::env`] as the extras a [`crate::CommandSpec`] takes.
    #[must_use]
    pub fn env_extras(&self) -> Vec<(OsString, OsString)> {
        self.env
            .iter()
            .map(|(var, value)| (OsString::from(var), OsString::from(value.expose())))
            .collect()
    }

    /// One warning per skipped server, for the run's output and events.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.resolution
            .skipped
            .iter()
            .map(McpSkipped::warning)
            .collect()
    }

    /// Every server by name, with `None` when included or the reason it was skipped: the rows
    /// `run_mcp_servers` records.
    #[must_use]
    pub fn record(&self) -> Vec<(String, Option<String>)> {
        self.resolution
            .included
            .iter()
            .map(|spec| (spec.name.to_string(), None))
            .chain(
                self.resolution
                    .skipped
                    .iter()
                    .map(|skip| (skip.name.to_string(), Some(skip.reason.to_string()))),
            )
            .collect()
    }
}

/// Whether `program` can be run: an executable path, or a name found on `PATH`.
#[must_use]
pub fn has_program(program: &str) -> bool {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return is_executable(path);
    }
    crate::search_path::current().is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| is_executable(&dir.join(program)))
    })
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        path.metadata()
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// The runtimes `instance` needs: its preset's, none for a custom instance (its command is checked
/// itself).
#[must_use]
pub fn runtimes_of(instance: &McpInstance) -> Vec<McpRuntime> {
    instance
        .preset_key
        .as_deref()
        .and_then(|key| mcp_preset(key).ok())
        .map(|preset| preset.runtimes)
        .unwrap_or_default()
}

/// The runtimes of `runtimes` this machine lacks.
#[must_use]
pub fn missing_runtimes(runtimes: &[McpRuntime]) -> Vec<McpRuntime> {
    runtimes
        .iter()
        .copied()
        .filter(|runtime| !has_program(runtime.program()))
        .collect()
}

/// Prepare `instances` (the run's effective set, in order) for a run: resolve each with
/// [`resolve_instance`], then read its secrets from `secrets`. A secret the database says is saved
/// but the store cannot produce skips its server as missing.
#[must_use]
pub fn prepare(
    instances: &[McpInstance],
    secrets: &dyn SecretStore,
    has_program: &dyn Fn(&str) -> bool,
) -> PreparedMcp {
    prepare_with_env(instances, secrets, has_program, &|name| {
        std::env::var(name).ok()
    })
}

/// Variables a server's `${VAR}` may never pull from the daemon's environment: a parent Claude
/// session's state, the platform's own secrets, and other servers' secrets.
const NEVER_PASSED: &[&str] = &["CLAUDE_CODE_", "OPENTHROTTLE_", "OT_MCP_"];

/// [`prepare`], reading the daemon's environment through `host_env`.
///
/// A server that references `${VAR}` (one imported from a repository's `.mcp.json`, OT plan
/// 01a23052) gets each such variable passed through to the agent when the daemon has it, since
/// [`crate::child_env`] admits nothing else from the host. One it needs (no `:-default`) that is
/// unset, or that [`NEVER_PASSED`] holds back, skips the server rather than letting the agent's
/// config fail to load.
pub fn prepare_with_env(
    instances: &[McpInstance],
    secrets: &dyn SecretStore,
    has_program: &dyn Fn(&str) -> bool,
    host_env: &dyn Fn(&str) -> Option<String>,
) -> PreparedMcp {
    let mut prepared = PreparedMcp::default();
    for instance in instances {
        let spec = match resolve_instance(instance, &runtimes_of(instance), has_program) {
            Ok(spec) => spec,
            Err(skipped) => {
                prepared.resolution.skipped.push(skipped);
                continue;
            }
        };
        let mut env = Vec::new();
        let mut missing = None;
        let access_token = oauth_secret_ref(instance.id, McpOAuthSecret::AccessToken);
        for (var, secret_ref) in spec.secrets() {
            match secrets.get(secret_ref) {
                Ok(Some(value)) => env.push((var.to_owned(), value)),
                Ok(None) | Err(_) => {
                    // An OAuth token that is gone means signing in again, not saving a value.
                    missing = Some(if secret_ref == access_token {
                        McpSkipReason::NeedsSignIn
                    } else {
                        McpSkipReason::MissingSecret {
                            field: field_of(instance, var),
                        }
                    });
                    break;
                }
            }
        }
        if missing.is_none() {
            let required = transport_required_env(&instance.transport);
            for var in transport_env_refs(&instance.transport) {
                let allowed = !NEVER_PASSED.iter().any(|prefix| var.starts_with(prefix));
                match host_env(&var).filter(|_| allowed) {
                    Some(value) => env.push((var, SecretValue::new(value))),
                    None if required.contains(&var) => {
                        missing = Some(McpSkipReason::MissingEnv { var });
                        break;
                    }
                    None => {}
                }
            }
        }
        if let Some(reason) = missing {
            prepared.resolution.skipped.push(McpSkipped {
                name: instance.name.clone(),
                reason,
            });
            continue;
        }
        prepared.env.extend(env);
        prepared.resolution.included.push(spec);
    }
    prepared
}

/// The field whose secret travels in `var`.
fn field_of(instance: &McpInstance, var: &str) -> McpField {
    instance
        .transport
        .fields()
        .into_iter()
        .map(|(field, _)| field)
        .find(|field| ot_api::domain::secret_var(&instance.name, field) == var)
        .unwrap_or_else(|| McpField::Env(var.to_owned()))
}

/// How the built-in OpenThrottle instance runs: `ot-mcp` over stdio, talking to this daemon over
/// its Unix socket. The socket is the credential (it is mode 0600, ADR-14), passed as
/// `OTD_SOCKET` in the server's environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuiltinMcp {
    /// The `ot-mcp` binary: the one beside `otd`, or `otd --mcp-bin`.
    pub command: PathBuf,
    /// The daemon's Unix socket.
    pub socket: PathBuf,
}

/// The variable `ot-mcp` reads the daemon's socket from.
pub const BUILTIN_SOCKET_ENV: &str = "OTD_SOCKET";

impl BuiltinMcp {
    /// The built-in instance's transport: whatever the database row says is replaced, so the
    /// binary and socket always match this daemon.
    #[must_use]
    pub fn transport(&self) -> McpTransport {
        McpTransport::Stdio {
            command: self.command.to_string_lossy().into_owned(),
            args: Vec::new(),
            env: std::collections::BTreeMap::from([(
                BUILTIN_SOCKET_ENV.to_owned(),
                McpValue::plain(self.socket.to_string_lossy()),
            )]),
        }
    }
}

/// A boxed, sendable future, for [`McpAuthRefresher`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Brings the OAuth instances of a run's set up to date just before the run (OT plan c95247a4):
/// refreshes an access token that expires soon, and marks an instance whose refresh fails as
/// needing sign-in. Returns the instances as they now stand, so a failed one resolves as
/// [`McpSkipReason::NeedsSignIn`]. Never fails the run. `otd` implements it (`ot-service`).
pub trait McpAuthRefresher: Send + Sync + fmt::Debug {
    fn refresh(&self, instances: Vec<McpInstance>) -> BoxFuture<'_, Vec<McpInstance>>;
}

/// What a runner needs to give its agents their MCP servers: where secrets are read from, how
/// the built-in instance runs and who refreshes OAuth tokens. The default finds no secret, has
/// no built-in and refreshes nothing, so a server that needs a secret or a sign-in is skipped.
#[derive(Clone, Debug)]
pub struct McpContext {
    pub secrets: Arc<dyn SecretStore>,
    /// `None` runs the built-in instance as `ot-mcp` off `PATH` on its default socket (skipped
    /// when there is none); the daemon always sets it.
    pub builtin: Option<BuiltinMcp>,
    /// Refreshes OAuth tokens before a run; `None` uses whatever is saved.
    pub oauth: Option<Arc<dyn McpAuthRefresher>>,
}

impl Default for McpContext {
    fn default() -> Self {
        Self {
            secrets: Arc::new(crate::secrets::RefusingSecretStore),
            builtin: None,
            oauth: None,
        }
    }
}

impl McpContext {
    /// Refresh the OAuth tokens of `instances` that need it, then [`prepare`] them with this
    /// context's secrets, built-in and the real `PATH`.
    pub async fn prepare(&self, instances: &[McpInstance]) -> PreparedMcp {
        let instances = match &self.oauth {
            Some(refresher) => refresher.refresh(instances.to_vec()).await,
            None => instances.to_vec(),
        };
        let instances = self.with_builtin(&instances);
        prepare(&instances, self.secrets.as_ref(), &has_program)
    }

    /// `instances` with the built-in one's transport set to how it runs here.
    #[must_use]
    pub fn with_builtin(&self, instances: &[McpInstance]) -> Vec<McpInstance> {
        instances
            .iter()
            .cloned()
            .map(|mut instance| {
                if instance.builtin {
                    instance.transport = match &self.builtin {
                        Some(builtin) => builtin.transport(),
                        // `ot-mcp` off PATH, on its default socket; skipped when it is not there.
                        None => McpTransport::Stdio {
                            command: "ot-mcp".to_owned(),
                            args: Vec::new(),
                            env: std::collections::BTreeMap::new(),
                        },
                    };
                }
                instance
            })
            .collect()
    }
}

/// The directory a sibling binary of the running executable would be in (`ot-mcp` next to `otd`).
#[must_use]
pub fn sibling_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod tests {
    use ot_api::domain::{
        McpInstanceId, McpValue, UnixMillis, default_allowed_tools, mask_secret, secret_ref,
    };

    use super::*;
    use crate::secrets::MemorySecretStore;

    fn instance(name: &str, preset: &str) -> anyhow::Result<McpInstance> {
        Ok(McpInstance {
            id: McpInstanceId::new_v7(),
            name: name.parse()?,
            preset_key: Some(preset.to_owned()),
            transport: mcp_preset(preset)?.transport,
            auth: ot_api::domain::McpAuth::Static,
            allowed_tools: default_allowed_tools(),
            builtin: false,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        })
    }

    fn save(
        instance: &mut McpInstance,
        store: &MemorySecretStore,
        field: &McpField,
        value: &str,
    ) -> anyhow::Result<()> {
        if let Some(McpValue::Secret { hint, .. }) = instance.transport.field_mut(field) {
            *hint = Some(mask_secret(value));
        }
        store.put(&secret_ref(instance.id, field), &SecretValue::new(value))?;
        Ok(())
    }

    #[test]
    fn secrets_go_to_env_and_never_into_the_resolution() -> anyhow::Result<()> {
        let store = MemorySecretStore::new();
        let auth = McpField::Header("Authorization".to_owned());
        let mut github = instance("github", "github")?;
        save(&mut github, &store, &auth, "ghp_0123456789abcdefghijTOKEN")?;
        let linear = instance("linear", "linear")?;
        let prepared = prepare(&[github, linear], &store, &|_| true);

        assert_eq!(prepared.resolution.included.len(), 1);
        assert_eq!(prepared.resolution.skipped.len(), 1);
        let json = serde_json::to_string(&prepared.resolution)?;
        assert!(!json.contains("ghp_0123456789abcdefghijTOKEN"));
        assert_eq!(prepared.env.len(), 1);
        assert_eq!(prepared.env[0].0, "OT_MCP_GITHUB_AUTHORIZATION");
        assert!(!format!("{prepared:?}").contains("TOKEN"));
        assert_eq!(
            prepared.record(),
            [
                ("github".to_owned(), None),
                (
                    "linear".to_owned(),
                    Some("no value is saved for header:Authorization".to_owned())
                )
            ]
        );
        Ok(())
    }

    #[test]
    fn a_hint_without_a_stored_value_skips_the_server() -> anyhow::Result<()> {
        let store = MemorySecretStore::new();
        let auth = McpField::Header("Authorization".to_owned());
        let mut sentry = instance("sentry", "sentry")?;
        save(&mut sentry, &store, &auth, "sntryu_0123456789abcdef")?;
        store.delete(&secret_ref(sentry.id, &auth))?;
        let prepared = prepare(&[sentry], &store, &|_| true);
        assert!(prepared.resolution.included.is_empty());
        assert_eq!(
            prepared.resolution.skipped[0].reason,
            McpSkipReason::MissingSecret { field: auth }
        );
        Ok(())
    }

    #[test]
    fn a_missing_runtime_skips_the_server() -> anyhow::Result<()> {
        let store = MemorySecretStore::new();
        let pg = instance("pg", "postgres")?;
        let prepared = prepare(&[pg], &store, &|program| program != "uvx");
        assert_eq!(
            prepared.warnings(),
            ["MCP server `pg` was left out of this run: `uvx` is not installed."]
        );
        Ok(())
    }

    #[test]
    fn an_oauth_token_that_is_gone_needs_a_sign_in() -> anyhow::Result<()> {
        let store = MemorySecretStore::new();
        let (transport, mut auth) = mcp_preset("linear")?.template(true)?;
        if let Some(oauth) = auth.oauth_mut() {
            oauth.status = ot_api::domain::McpOAuthStatus::Connected { expires_at: None };
        }
        let mut linear = instance("linear", "linear")?;
        linear.transport = transport;
        linear.auth = auth;
        let gone = prepare(std::slice::from_ref(&linear), &store, &|_| true);
        assert_eq!(
            gone.resolution.skipped[0].reason,
            McpSkipReason::NeedsSignIn
        );
        store.put(
            &oauth_secret_ref(linear.id, McpOAuthSecret::AccessToken),
            &SecretValue::new("lin_oauth_access"),
        )?;
        let ok = prepare(&[linear], &store, &|_| true);
        assert_eq!(ok.resolution.included.len(), 1);
        assert_eq!(ok.env[0].0, "OT_MCP_LINEAR_AUTHORIZATION");
        assert_eq!(ok.env[0].1.expose(), "lin_oauth_access");
        Ok(())
    }

    #[tokio::test]
    async fn the_builtin_runs_this_daemons_ot_mcp_against_its_socket() -> anyhow::Result<()> {
        let builtin = McpInstance {
            builtin: true,
            preset_key: None,
            transport: McpTransport::Stdio {
                command: "ot-mcp".to_owned(),
                args: Vec::new(),
                env: std::collections::BTreeMap::new(),
            },
            ..instance("openthrottle", "github")?
        };
        let context = McpContext {
            builtin: Some(BuiltinMcp {
                command: PathBuf::from("/bin/sh"),
                socket: PathBuf::from("/data/otd.sock"),
            }),
            ..McpContext::default()
        };
        let prepared = context.prepare(std::slice::from_ref(&builtin)).await;
        assert_eq!(prepared.resolution.included.len(), 1);
        let ot_api::domain::McpResolvedTransport::Stdio { command, env, .. } =
            &prepared.resolution.included[0].transport
        else {
            anyhow::bail!("stdio");
        };
        assert_eq!(command, "/bin/sh");
        assert_eq!(
            env.get(BUILTIN_SOCKET_ENV),
            Some(&ot_api::domain::McpResolvedValue::Plain {
                value: "/data/otd.sock".to_owned()
            })
        );
        // Without one configured it falls back to `ot-mcp` off PATH: included or skipped, never
        // an error.
        let none = McpContext::default().prepare(&[builtin]).await;
        assert_eq!(
            none.resolution.included.len() + none.resolution.skipped.len(),
            1
        );
        Ok(())
    }

    #[test]
    fn programs_are_found_on_path_or_by_path() {
        assert!(has_program("sh"));
        assert!(has_program("/bin/sh"));
        assert!(!has_program("definitely-not-a-program-ot"));
    }

    #[test]
    fn env_references_pass_through_from_the_host_or_skip_the_server() -> anyhow::Result<()> {
        let store = MemorySecretStore::new();
        let custom = |name: &str, value: &str| -> anyhow::Result<McpInstance> {
            Ok(McpInstance {
                preset_key: None,
                transport: McpTransport::Http {
                    url: "https://mcp.example.com/mcp".to_owned(),
                    headers: std::collections::BTreeMap::from([(
                        "Authorization".to_owned(),
                        McpValue::plain(value),
                    )]),
                },
                ..instance(name, "linear")?
            })
        };
        let servers = [
            custom("set", "Bearer ${EXAMPLE_TOKEN}")?,
            custom("unset", "Bearer ${NOT_SET}")?,
            custom("defaulted", "Bearer ${NOT_SET:-anonymous}")?,
            custom("platform", "Bearer ${OPENTHROTTLE_TOKEN}")?,
        ];
        let host = |name: &str| {
            ["EXAMPLE_TOKEN", "OPENTHROTTLE_TOKEN"]
                .contains(&name)
                .then(|| "placeholder-value".to_owned())
        };
        let prepared = prepare_with_env(&servers, &store, &|_| true, &host);
        let included: Vec<&str> = prepared
            .resolution
            .included
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert_eq!(included, ["set", "defaulted"]);
        let vars: Vec<&str> = prepared.env.iter().map(|(var, _)| var.as_str()).collect();
        assert_eq!(vars, ["EXAMPLE_TOKEN"]);
        let reasons: Vec<McpSkipReason> = prepared
            .resolution
            .skipped
            .into_iter()
            .map(|skipped| skipped.reason)
            .collect();
        assert_eq!(
            reasons,
            [
                McpSkipReason::MissingEnv {
                    var: "NOT_SET".to_owned()
                },
                McpSkipReason::MissingEnv {
                    var: "OPENTHROTTLE_TOKEN".to_owned()
                },
            ]
        );
        Ok(())
    }
}
