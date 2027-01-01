use std::sync::atomic::{AtomicUsize, Ordering};

use ot_api::domain::{CredentialKind, LoginStatus};

use ot_platform::HOME_VAR;

use super::*;
use crate::antigravity::AntigravityDriver;
use crate::claude::ClaudeDriver;
use crate::codex::CodexDriver;

/// A machine that is whatever the test says: env, files, and what each command prints.
#[derive(Default)]
struct Stub {
    env: Vec<(OsString, OsString)>,
    files: HashMap<PathBuf, String>,
    /// (first argument, what the command prints); a command not listed cannot start.
    commands: Vec<(&'static str, CommandOutput)>,
    /// (first argument, what the command answers a conversation with).
    replies: Vec<(&'static str, String)>,
    runs: AtomicUsize,
    /// The environment the last command was started with.
    last_env: Mutex<Vec<(OsString, OsString)>>,
}

impl Stub {
    fn env(mut self, pairs: &[(&str, &str)]) -> Self {
        self.env = pairs
            .iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect();
        self
    }

    fn file(mut self, path: &str, text: &str) -> Self {
        self.files.insert(path.into(), text.to_owned());
        self
    }

    fn answers(mut self, first_arg: &'static str, stdout: &str) -> Self {
        self.replies.push((first_arg, stdout.to_owned()));
        self
    }

    fn prints(mut self, first_arg: &'static str, stdout: &str) -> Self {
        let stdout = stdout.to_owned();
        self.commands.push((
            first_arg,
            CommandOutput {
                stdout,
                stderr: String::new(),
            },
        ));
        self
    }
}

impl Host for Stub {
    fn env(&self) -> Vec<(OsString, OsString)> {
        self.env.clone()
    }

    fn read_to_string(&self, path: &Path) -> Option<String> {
        self.files.get(path).cloned()
    }

    async fn run(
        &self,
        _: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        _: Duration,
    ) -> Option<CommandOutput> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        *self.last_env.lock().expect("lock") = env.to_vec();
        self.commands
            .iter()
            .find(|(first, _)| args.first() == Some(first))
            .map(|(_, output)| output.clone())
    }

    async fn converse(
        &self,
        _: &Path,
        args: &[&str],
        env: &[(OsString, OsString)],
        _: &str,
        until: &str,
        _: Duration,
    ) -> Option<String> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        *self.last_env.lock().expect("lock") = env.to_vec();
        self.replies
            .iter()
            .find(|(first, _)| args.first() == Some(first))
            .and_then(|(_, stdout)| {
                stdout
                    .lines()
                    .find(|l| l.contains(until))
                    .map(str::to_owned)
            })
    }
}

const CLAUDE_LOGIN: &str = r#"{"loggedIn":true,"email":"Dev@Example.com","orgId":"org-1","orgName":"Org","subscriptionType":"max"}"#;

fn claude() -> Box<dyn AgentDriver> {
    Box::new(ClaudeDriver::default())
}

fn cli() -> Option<PathBuf> {
    Some(PathBuf::from("/bin/cli"))
}

#[tokio::test]
async fn claude_reports_the_cli_the_version_and_the_login() {
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h")])
        .prints("--version", "2.1.0 (Claude Code)\n")
        .prints("auth", CLAUDE_LOGIN);
    let status = inspect(&host, claude().as_ref(), cli()).await;
    assert!(status.installed);
    assert_eq!(status.path.as_deref(), Some("/bin/cli"));
    assert_eq!(status.version.as_deref(), Some("2.1.0 (Claude Code)"));
    assert_eq!(status.login, LoginStatus::Authenticated);
    let identity = status.account.identity().expect("identified");
    assert_eq!(identity.external_account_id, "org-1:dev@example.com");
    assert_eq!(identity.plan.as_deref(), Some("max"));
    assert_eq!(status.override_env.as_deref(), Some("OT_CLAUDE_BIN"));
}

#[test]
fn every_standard_driver_declares_where_and_how_to_install_it() {
    let drivers = crate::Drivers::standard();
    for caps in drivers.capabilities() {
        let (id, driver) = (caps.id.clone(), drivers.get(&caps.id).expect("registered"));
        let binary = driver.binary().expect("a real driver runs a CLI");
        assert!(binary.install.url.starts_with("https://"), "{id}");
        assert!(!binary.install.commands.is_empty(), "{id}");
    }
}

#[tokio::test]
async fn an_api_key_wins_and_its_value_never_reaches_the_probe() {
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h"), ("ANTHROPIC_API_KEY", "sk-secret")])
        .prints("--version", "2.1.0")
        .prints("auth", CLAUDE_LOGIN);
    let status = inspect(&host, claude().as_ref(), cli()).await;
    let identity = status.account.identity().expect("identified");
    assert_eq!(identity.credential_kind, CredentialKind::ApiKey);
    assert_eq!(status.login, LoginStatus::Authenticated);
    let env = host.last_env.lock().expect("lock");
    assert!(env.iter().all(|(name, _)| name != "ANTHROPIC_API_KEY"));
    assert!(env.iter().any(|(name, _)| name == HOME_VAR));
}

#[tokio::test]
async fn the_probe_gets_the_allowlisted_environment_a_run_gets() {
    let host = Stub::default()
        .env(&[
            (HOME_VAR, "/h"),
            ("CLAUDE_CONFIG_DIR", "/cfg"),
            ("OPENTHROTTLE_TOKEN", "x"),
            ("DATABASE_URL", "x"),
        ])
        .prints("auth", CLAUDE_LOGIN);
    inspect(&host, claude().as_ref(), cli()).await;
    let names: Vec<_> = host
        .last_env
        .lock()
        .expect("lock")
        .iter()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        // Git's settings, on Windows.
        .filter(|name| !name.starts_with("GIT_CONFIG_"))
        .collect();
    assert_eq!(names, ["CLAUDE_CONFIG_DIR", HOME_VAR]);
}

#[tokio::test]
async fn a_probe_that_cannot_run_is_unknown_not_an_error() {
    let status = inspect(&Stub::default(), claude().as_ref(), cli()).await;
    assert!(status.installed);
    assert_eq!(status.version, None);
    assert_eq!(status.login, LoginStatus::Unknown);
    assert_eq!(
        status.account,
        AgentAccount::unattributed(UnattributedReason::ProbeFailed)
    );
}

#[tokio::test]
async fn logged_out_is_unauthenticated() {
    let host = Stub::default().prints("auth", r#"{"loggedIn":false}"#);
    let status = inspect(&host, claude().as_ref(), cli()).await;
    assert_eq!(status.login, LoginStatus::Unauthenticated);
}

#[tokio::test]
async fn a_cli_that_is_not_installed_is_not_probed() {
    let host = Stub::default().prints("auth", CLAUDE_LOGIN);
    let status = inspect(&host, claude().as_ref(), None).await;
    assert!(!status.installed);
    assert_eq!((status.path, status.version), (None, None));
    assert_eq!(status.login, LoginStatus::Unknown);
    assert_eq!(host.runs.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_version_printed_on_stderr_is_found_and_long_ones_are_cut() {
    let mut host = Stub::default();
    host.commands.push((
        "--version",
        CommandOutput {
            stdout: "\n".to_owned(),
            stderr: format!("codex-cli 0.9.0 {}\nsecond line", "x".repeat(300)),
        },
    ));
    let status = inspect(&host, &CodexDriver::default(), cli()).await;
    let version = status.version.expect("version");
    assert!(version.starts_with("codex-cli 0.9.0 x") && version.chars().count() == VERSION_MAX);
}

#[tokio::test]
async fn codex_reads_auth_json_under_codex_home_else_home() {
    let json = r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-1","id_token":"a.b.c"}}"#;
    for (env, path) in [
        (vec![(HOME_VAR, "/h")], "/h/.codex/auth.json"),
        (
            vec![(HOME_VAR, "/h"), ("CODEX_HOME", "/iso")],
            "/iso/auth.json",
        ),
    ] {
        let host = Stub::default().env(&env).file(path, json);
        let status = inspect(&host, &CodexDriver::default(), cli()).await;
        let identity = status.account.identity().expect(path);
        assert_eq!(identity.external_account_id, "acct-1");
        assert_eq!(identity.credential_kind, CredentialKind::Subscription);
    }
    let elsewhere = Stub::default()
        .env(&[(HOME_VAR, "/h"), ("CODEX_HOME", "/iso")])
        .file("/h/.codex/auth.json", json);
    let status = inspect(&elsewhere, &CodexDriver::default(), cli()).await;
    assert_eq!(status.login, LoginStatus::Unauthenticated);
}

#[tokio::test]
async fn codex_reads_the_email_and_plan_from_the_app_server() {
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h")])
        .file("/h/.codex/auth.json", r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-1"}}"#)
        .answers(
            "app-server",
            "{\"id\":0,\"result\":{}}\n{\"id\":1,\"result\":{\"account\":{\"type\":\"chatgpt\",\"email\":\"dev@example.com\",\"planType\":\"pro\"}}}",
        );
    let status = inspect(&host, &CodexDriver::default(), cli()).await;
    let identity = status.account.identity().cloned();
    assert_eq!(
        identity.as_ref().map(|i| i.external_account_id.as_str()),
        Some("acct-1")
    );
    assert_eq!(
        identity.as_ref().and_then(|i| i.plan.as_deref()),
        Some("pro")
    );
    assert_eq!(
        identity.and_then(|i| i.email),
        Some("dev@example.com".to_owned())
    );
}

#[tokio::test]
async fn codex_openai_api_key_presence_wins() {
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h"), ("OPENAI_API_KEY", "sk")])
        .file("/h/.codex/auth.json", r#"{"tokens":{"account_id":"a"}}"#);
    let status = inspect(&host, &CodexDriver::default(), cli()).await;
    assert_eq!(
        status.account.identity().map(|i| i.credential_kind),
        Some(CredentialKind::ApiKey)
    );
}

#[tokio::test]
async fn antigravity_reads_the_active_google_account_and_either_key_wins() {
    let accounts = r#"{"active":"Dev@Example.com"}"#;
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h")])
        .file("/h/.gemini/google_accounts.json", accounts);
    let status = inspect(&host, &AntigravityDriver::default(), cli()).await;
    assert_eq!(
        status
            .account
            .identity()
            .map(|i| i.external_account_id.as_str()),
        Some("dev@example.com")
    );
    for key in ["GEMINI_API_KEY", "GOOGLE_API_KEY"] {
        let host = Stub::default()
            .env(&[(HOME_VAR, "/h"), (key, "k")])
            .file("/h/.gemini/google_accounts.json", accounts);
        let status = inspect(&host, &AntigravityDriver::default(), cli()).await;
        assert_eq!(
            status.account.identity().map(|i| i.credential_kind),
            Some(CredentialKind::ApiKey),
            "{key}"
        );
    }
}

#[tokio::test]
async fn a_driver_with_no_account_source_is_unsupported() {
    struct Plain;
    impl AgentDriver for Plain {
        fn id(&self) -> &'static str {
            "plain"
        }
        fn capabilities(&self) -> ot_api::domain::DriverCapabilities {
            ClaudeDriver::default().capabilities()
        }
        fn command(&self, _: &crate::RunRequest) -> Result<crate::CommandSpec, String> {
            Err(String::new())
        }
        fn decoder(&self) -> Box<dyn crate::Decoder> {
            ClaudeDriver::default().decoder()
        }
    }
    let status = inspect(&Stub::default(), &Plain, None).await;
    assert!(status.installed, "a driver without a CLI is always there");
    assert_eq!(
        status.account,
        AgentAccount::unattributed(UnattributedReason::Unsupported)
    );
    assert_eq!(status.login, LoginStatus::Unknown);
}

#[tokio::test]
async fn callers_that_miss_together_share_one_probe() {
    let cache = StatusCache::default();
    let driver = claude();
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h")])
        .prints("--version", "1")
        .prints("auth", CLAUDE_LOGIN);
    let (a, b, c) = tokio::join!(
        cache.status(&host, driver.as_ref(), cli()),
        cache.status(&host, driver.as_ref(), cli()),
        cache.status(&host, driver.as_ref(), cli()),
    );
    assert_eq!(
        host.runs.load(Ordering::SeqCst),
        2,
        "one --version and one auth"
    );
    assert_eq!((&a.version, &a.login), (&b.version, &b.login));
    assert_eq!((&a.version, &a.login), (&c.version, &c.login));
}

#[tokio::test]
async fn statuses_are_cached_until_the_identity_environment_changes() {
    let cache = StatusCache::default();
    let driver = claude();
    let host = Stub::default()
        .env(&[(HOME_VAR, "/h")])
        .prints("--version", "1")
        .prints("auth", CLAUDE_LOGIN);
    cache.status(&host, driver.as_ref(), cli()).await;
    let first = host.runs.load(Ordering::SeqCst);
    assert_eq!(first, 2);
    cache.status(&host, driver.as_ref(), cli()).await;
    assert_eq!(host.runs.load(Ordering::SeqCst), first, "served from cache");

    for env in [
        vec![(HOME_VAR, "/other")],
        vec![(HOME_VAR, "/h"), ("CLAUDE_CONFIG_DIR", "/c")],
        vec![(HOME_VAR, "/h"), ("ANTHROPIC_API_KEY", "k")],
    ] {
        let before = host.runs.load(Ordering::SeqCst);
        let changed = Stub {
            env: env
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
            commands: host.commands.clone(),
            ..Stub::default()
        };
        let shared = &changed;
        cache.status(shared, driver.as_ref(), cli()).await;
        assert!(
            changed.runs.load(Ordering::SeqCst) > 0,
            "{env:?} probes again"
        );
        assert_eq!(host.runs.load(Ordering::SeqCst), before);
    }
}

/// The real probe against this machine; prints only the non-secret shape. Run by hand:
/// `cargo test -p ot-agents real_machine -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "probes the real CLIs on this machine"]
async fn real_machine() {
    let drivers = crate::Drivers::standard()
        .with("codex", std::sync::Arc::new(CodexDriver::default()))
        .with(
            "antigravity",
            std::sync::Arc::new(AntigravityDriver::default()),
        );
    for status in drivers.statuses().await {
        let kind = status.account.identity().map(|who| who.credential_kind);
        println!(
            "{}: installed={} version={:?} login={:?} credential={:?} account={:?}",
            status.id,
            status.installed,
            status.version,
            status.login,
            kind,
            status
                .account
                .identity()
                .map(|_| "identified")
                .unwrap_or("unattributed"),
        );
    }
}

/// The probes against this machine's real CLIs and logins: prints what `agents.list` would say.
/// Ignored (it runs every installed CLI's probe); run it by hand:
/// `cargo nextest run -p ot-agents --run-ignored only -E 'test(the_real_logins_are_read)' --no-capture`.
#[tokio::test]
#[ignore = "runs the installed agent CLIs' login probes"]
async fn the_real_logins_are_read() {
    for status in crate::Drivers::standard().statuses().await {
        let identity = status.account.identity();
        println!(
            "{:<12} installed={} login={:?} kind={:?} plan={:?} org={:?} email={}",
            status.id,
            status.installed,
            status.login,
            identity.map(|i| i.credential_kind),
            identity.and_then(|i| i.plan.as_deref()),
            identity.and_then(|i| i.org_name.as_deref()),
            identity.and_then(|i| i.email.as_deref()).is_some(),
        );
    }
}

/// A driver whose `unavailable` reason changes while its status is cached.
#[derive(Debug, Default)]
struct Blocked(std::sync::Mutex<Option<String>>);

impl AgentDriver for Blocked {
    fn id(&self) -> &'static str {
        "blocked"
    }

    fn capabilities(&self) -> ot_api::domain::DriverCapabilities {
        crate::claude::ClaudeDriver::default().capabilities()
    }

    fn unavailable(&self) -> Option<String> {
        self.0.lock().ok().and_then(|reason| reason.clone())
    }

    fn command(&self, _: &crate::RunRequest) -> Result<crate::CommandSpec, String> {
        Err("never run".to_owned())
    }

    fn decoder(&self) -> Box<dyn crate::Decoder> {
        crate::claude::ClaudeDriver::default().decoder()
    }
}

#[tokio::test]
async fn why_a_driver_is_unavailable_is_read_fresh_from_a_cached_status() {
    let cache = StatusCache::default();
    let driver = Blocked::default();
    let first = cache.status(&SystemHost, &driver, None).await;
    assert_eq!(first.unavailable, None);
    assert_eq!(first.blocker(), None);
    if let Ok(mut reason) = driver.0.lock() {
        *reason = Some("nothing is listening".to_owned());
    }
    let second = cache.status(&SystemHost, &driver, None).await;
    assert_eq!(second.unavailable.as_deref(), Some("nothing is listening"));
    assert!(
        second
            .blocker()
            .is_some_and(|fix| fix.ends_with("is unavailable: nothing is listening"))
    );
}

#[tokio::test]
async fn a_probe_hands_a_driver_the_models_its_cli_lists() {
    let driver = crate::pi::PiDriver::default();
    let host = Stub::default().prints("--version", "1.9.1\n").prints(
        "--list-models",
        "provider  model     context  max-out  thinking  images\nollama    qwen:8b   32.8K    16.4K    yes       no\n",
    );
    let status = inspect(&host, &driver, Some("/bin/pi".into())).await;
    assert_eq!(status.version.as_deref(), Some("1.9.1"));
    assert_eq!(status.unavailable, None);
    let models: Vec<_> = driver.capabilities().models;
    assert_eq!(models.last().map(|m| m.id.as_str()), Some("ollama/qwen:8b"));

    // The same probe says why a run cannot start, once Pi says it has no model.
    let host = Stub::default().prints("--list-models", "No models available. Use /login\n");
    let status = inspect(&host, &driver, Some("/bin/pi".into())).await;
    assert!(
        status
            .unavailable
            .is_some_and(|why| why.contains("no model"))
    );
}

/// A run on each new driver whose CLI is too old (or, for Hermes, any other release line) is
/// refused before it starts, naming the version found and the one supported; a supported one runs.
#[tokio::test]
async fn a_run_on_an_unsupported_cli_version_is_refused() {
    use crate::cline::ClineDriver;
    use crate::goose::GooseDriver;
    use crate::hermes::HermesDriver;
    use crate::pi::PiDriver;

    /// The driver, a version it refuses, one it runs, and what the refusal names.
    type Case = (
        Box<dyn AgentDriver>,
        &'static str,
        &'static str,
        &'static [&'static str],
    );
    let cases: [Case; 4] = [
        (
            Box::new(PiDriver::default()),
            "0.74.2",
            "1.9.1",
            &["Pi 0.74.2", "Pi 1.1"],
        ),
        (
            Box::new(GooseDriver::default()),
            "1.52.0",
            "1.53.1",
            &["Goose 1.52.0", "Goose 1.53"],
        ),
        (
            Box::new(ClineDriver::default()),
            "2.18.0",
            "3.0.76",
            &["Cline 2.18.0", "Cline 3.0"],
        ),
        (
            Box::new(HermesDriver::default()),
            "Hermes Agent v1.1.0",
            "Hermes Agent v1.0.2",
            &["Hermes Agent v1.1.0", "Hermes 1.0"],
        ),
    ];
    for (driver, old, supported, named) in cases {
        let id = driver.id();
        assert!(driver.version_gated(), "{id}");
        let host = Stub::default().prints("--version", &format!("{old}\n"));
        let why = refused_version(&host, driver.as_ref(), cli().as_deref())
            .await
            .unwrap_or_default();
        for name in named {
            assert!(why.contains(name), "{id}: {why}");
        }
        let host = Stub::default().prints("--version", &format!("{supported}\n"));
        assert_eq!(
            refused_version(&host, driver.as_ref(), cli().as_deref()).await,
            None,
            "{id}"
        );
        // Not installed: nothing is probed, and starting the run reports it.
        let host = Stub::default();
        assert_eq!(
            refused_version(&host, driver.as_ref(), None).await,
            None,
            "{id}"
        );
        assert_eq!(host.runs.load(Ordering::SeqCst), 0, "{id}");
    }
}

/// Only Hermes, whose skills guard depends on its release line, refuses a version it cannot read.
#[tokio::test]
async fn an_unreadable_version_is_refused_for_hermes_only() {
    use crate::cline::ClineDriver;
    use crate::goose::GooseDriver;
    use crate::hermes::HermesDriver;
    use crate::pi::PiDriver;

    let host = Stub::default();
    let hermes = HermesDriver::default();
    let why = refused_version(&host, &hermes, cli().as_deref())
        .await
        .unwrap_or_default();
    assert!(
        why.contains("Hermes 1.0") && why.contains("--version"),
        "{why}"
    );
    // The status says so too, so a plan run is refused at its start.
    let status = inspect(&host, &hermes, cli()).await;
    if hermes.unavailable().is_none() {
        assert_eq!(status.unavailable, Some(why));
    }
    let others: [Box<dyn AgentDriver>; 3] = [
        Box::new(PiDriver::default()),
        Box::new(GooseDriver::default()),
        Box::new(ClineDriver::default()),
    ];
    for driver in others {
        assert_eq!(
            refused_version(&host, driver.as_ref(), cli().as_deref()).await,
            None,
            "{}",
            driver.id()
        );
    }
}

/// A driver that is not version gated never spawns its CLI for the check.
#[tokio::test]
async fn an_ungated_driver_is_not_probed_for_a_run() {
    let host = Stub::default().prints("--version", "0.0.1\n");
    assert_eq!(
        refused_version(&host, claude().as_ref(), cli().as_deref()).await,
        None
    );
    assert_eq!(host.runs.load(Ordering::SeqCst), 0);
}
