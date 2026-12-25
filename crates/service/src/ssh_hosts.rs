//! SSH hosts as linked machines (plan 01a2a1cb, R9).
//!
//! The system `ssh` with the user's own config does the connecting ([`ot_ssh`]). The first sign-in
//! happens in a terminal the app shows (`machines.sshLogin`), so passwords, passphrases and 2FA work
//! and none is stored; its ControlMaster is then reused in batch mode. `machines.addSsh` makes
//! sure the host runs a matching `otd` (no network listener), has the host make a device token for
//! this machine, and records the host as a linked machine whose route is an `ssh://` address: the
//! client dials it through a forward to the host's loopback, pinned and with the token as on any
//! route.

use ot_api::domain::DeviceScopes;
use ot_api::{ApiError, LinkedMachine, LocalToken, RpcResult, SshStep, SshTest, TerminalSummary};
use ot_client::OtApiClient as _;
use ot_ssh::runtime::{self, Installed, RuntimeError};
use ot_ssh::{ReleaseSource, Ssh, SshError, Target};

use crate::Service;

/// The version the host's `otd` must be: this daemon's own.
/// The version the managed `otd` on a host must report: this one's, as stamped by the release build.
fn version() -> &'static str {
    ot_api::version::version_str()
}
/// How long the first connection through a new host's forward may take.
const VERIFY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

fn invalid(why: impl Into<String>) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Invalid(why.into()).into()
}

fn runner() -> RpcResult<Ssh> {
    Ssh::from_env().map_err(|err| invalid(err.to_string()))
}

fn target_of(text: &str) -> RpcResult<Target> {
    Target::parse(text).map_err(|err| invalid(err.to_string()))
}

fn runtime_error(err: RuntimeError) -> jsonrpsee::types::ErrorObjectOwned {
    invalid(err.to_string())
}

impl Service {
    pub(crate) fn machines_ssh_aliases_now(&self) -> RpcResult<Vec<String>> {
        self.manage_links()?;
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            return Ok(Vec::new());
        };
        let base = home.join(".ssh");
        Ok(ot_ssh::config_aliases(&base.join("config"), &base))
    }

    pub(crate) fn machines_ssh_login_now(&self, target: String) -> RpcResult<TerminalSummary> {
        self.local_only("sign in to an SSH host")?;
        let target = target_of(&target)?;
        let ssh = runner()?;
        self.start_ssh_login(
            &format!("ssh-login:{}", target.display()),
            format!("ssh {}", target.display()),
            &ssh.login_line(&target),
        )
    }

    pub(crate) async fn machines_test_ssh_now(&self, target: String) -> RpcResult<SshTest> {
        self.manage_links()?;
        let target = target_of(&target)?;
        let ssh = runner()?;
        let mut test = SshTest {
            target: target.display(),
            ok: false,
            needs_login: false,
            steps: Vec::new(),
        };
        let step = |test: &mut SshTest, stage: &str, ok: bool, detail: String| {
            test.steps.push(SshStep {
                stage: stage.to_owned(),
                ok,
                detail,
            });
        };
        // 1. Can this machine get in without being asked anything?
        if let Err(err) = ssh
            .run(&target, "true", None, std::time::Duration::from_secs(30))
            .await
        {
            test.needs_login = matches!(err, SshError::NeedsLogin { .. });
            let detail = if test.needs_login {
                format!("{err}. Use Sign in, then test again")
            } else {
                err.to_string()
            };
            step(&mut test, "Sign-in", false, detail);
            return Ok(test);
        }
        step(
            &mut test,
            "Sign-in",
            true,
            "Connected without a prompt".to_owned(),
        );
        // 2 and 3. What it runs on, and what is installed. Nothing is changed.
        let current = version();
        match runtime::inspect(&ssh, &target, current).await {
            Ok(found) => {
                step(&mut test, "Platform", true, found.platform.slug());
                let (ok, detail) = match found.installed {
                    Installed::Current => (true, format!("otd {current} is installed")),
                    Installed::Missing => (
                        true,
                        format!("otd is not installed; adding the host installs {current}"),
                    ),
                    Installed::Different(version) => (
                        true,
                        format!(
                            "otd {version} is installed; adding the host replaces it with {current}"
                        ),
                    ),
                };
                step(&mut test, "OpenThrottle", ok, detail);
                test.ok = true;
            }
            Err(RuntimeError::Release(err)) => step(&mut test, "Platform", false, err.to_string()),
            Err(err) => step(&mut test, "OpenThrottle", false, err.to_string()),
        }
        Ok(test)
    }

    pub(crate) async fn machines_add_ssh_now(
        &self,
        target: String,
        name: Option<String>,
    ) -> RpcResult<LinkedMachine> {
        self.manage_links()?;
        let target = target_of(&target)?;
        let ssh = runner()?;
        // A host's runtime is installed over the host's own connection only.
        let source =
            ReleaseSource::for_version(version()).map_err(|err| invalid(err.to_string()))?;
        let installed = runtime::ensure(&ssh, &target, version(), &source)
            .await
            .map_err(|err| match err {
                RuntimeError::Ssh(SshError::NeedsLogin { .. }) => invalid(format!(
                    "{err}. Sign in to it first (Settings › Machines › Add SSH host opens the terminal)"
                )),
                other => runtime_error(other),
            })?;
        tracing::info!(
            host = %target.display(),
            installed = installed.installed,
            platform = %installed.platform.slug(),
            "SSH host's otd is ready"
        );
        runtime::start(&ssh, &target).await.map_err(runtime_error)?;
        let device_name = self.link_device_name().await?;
        let made = runtime::mint(&ssh, &target, &device_name, &DeviceScopes::FULL.to_csv())
            .await
            .map_err(runtime_error)?;
        let token: LocalToken = serde_json::from_str(made.trim()).map_err(|err| {
            invalid(format!(
                "{} answered `ot pair --local-token` with something unreadable ({err})",
                target.display()
            ))
        })?;
        let address = ot_ssh::address(&target, token.port);
        // Before the host is recorded, reach its `otd` the way every later connection will: through
        // the forward, pinned, with the token. This also learns the name the host gives itself.
        let routes = ot_client::route::routes(std::slice::from_ref(&address));
        let raced = tokio::time::timeout(
            VERIFY_DEADLINE,
            ot_client::route::connect_routes(
                &routes,
                &token.fingerprint,
                &token.paired.token,
                ot_client::route::STAGGER,
            ),
        )
        .await;
        let own_name = match raced {
            Ok(raced) => match raced.won {
                Some(won) => won.value.environment_get().await.ok().map(|env| env.name),
                None => {
                    let why = raced
                        .errors
                        .iter()
                        .map(|(_, err)| err.to_string())
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(invalid(format!(
                        "{} runs otd, but it could not be reached through the SSH forward ({why})",
                        target.display()
                    )));
                }
            },
            Err(_) => {
                return Err(invalid(format!(
                    "{} runs otd, but it did not answer through the SSH forward in time",
                    target.display()
                )));
            }
        };
        let name = name.or(own_name).or_else(|| Some(target.host.clone()));
        let machine = self
            .add_machine(
                name,
                &token.paired,
                &token.fingerprint,
                vec![address.clone()],
            )
            .await?;
        Ok(machine)
    }
}
