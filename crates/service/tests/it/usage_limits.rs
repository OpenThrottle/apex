//! `usage.limits.*` through the JSON-RPC module, with a stand-in `claude` that logs every start.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::claude::ClaudeDriver;
use ot_agents::{
    AccountSource, AgentDriver, Binary, CommandSpec, Decoder, Drivers, Install, LimitsSource,
    RunRequest,
};
use ot_api::OtApiServer as _;
use ot_api::UsageLimits;
use ot_api::domain::{DriverCapabilities, LimitsGap, UnixMillis};
use ot_service::{Config, Service};
use serde_json::{Value, json};

const REPLY: &str = include_str!("../../../../fixtures/limits/claude-no-five-hour.json");
const LOGIN: &str =
    r#"{"loggedIn":true,"email":"dev@example.com","orgId":"org-1","subscriptionType":"max"}"#;

/// Claude Code, except that its program is the stand-in.
struct StandIn(Binary);

impl AgentDriver for StandIn {
    fn id(&self) -> &'static str {
        "claude"
    }
    fn capabilities(&self) -> DriverCapabilities {
        ClaudeDriver::default().capabilities()
    }
    fn binary(&self) -> Option<Binary> {
        Some(self.0)
    }
    fn account_source(&self) -> AccountSource {
        ClaudeDriver::default().account_source()
    }
    fn limits_source(&self) -> LimitsSource {
        ClaudeDriver::default().limits_source()
    }
    fn command(&self, _: &RunRequest) -> Result<CommandSpec, String> {
        Err("never run".to_owned())
    }
    fn decoder(&self) -> Box<dyn Decoder> {
        ClaudeDriver::default().decoder()
    }
}

/// An agent with no way to report limits.
struct Silent;

impl AgentDriver for Silent {
    fn id(&self) -> &'static str {
        "silent"
    }
    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "silent".to_owned(),
            ..ClaudeDriver::default().capabilities()
        }
    }
    fn command(&self, _: &RunRequest) -> Result<CommandSpec, String> {
        Err("never run".to_owned())
    }
    fn decoder(&self) -> Box<dyn Decoder> {
        ClaudeDriver::default().decoder()
    }
}

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
}

impl Rig {
    async fn new() -> anyhow::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        std::fs::write(base.join("login"), LOGIN)?;
        std::fs::write(base.join("reply"), REPLY)?;
        // It answers after its two requests and stays until it is stopped, as the real one does.
        let script = base.join("claude");
        let body = format!(
            "#!/bin/sh\necho \"$1\" >> '{base}/starts'\ncase \"$1\" in\n  auth) exec /bin/cat '{base}/login' ;;\n  \
             -p) read -r a; read -r b; /bin/sleep 0.3; /bin/cat '{base}/reply'; exec /bin/cat > /dev/null ;;\nesac\n",
            base = base.display()
        );
        std::fs::write(&script, body)?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        let program = script.to_str().unwrap_or_default().to_owned();
        let binary = Binary {
            name: Box::leak(program.into_boxed_str()),
            aliases: &[],
            override_env: "OT_TEST_LIMITS_UNSET_BIN",
            version_args: &["--version"],
            install: Install::NONE,
        };
        let config = Config {
            model_dir: base.join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config)
            .await?
            .with_drivers(
                Drivers::default()
                    .with("claude", Arc::new(StandIn(binary)))
                    .with("silent", Arc::new(Silent)),
            );
        let module = service.clone().into_rpc();
        Ok(Self {
            dir,
            service,
            module,
        })
    }

    async fn call(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = params {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        Ok(self.module.call(method, object).await?)
    }

    async fn allow(&self, allowed: bool) -> anyhow::Result<()> {
        let params = json!({"agent": "claude", "kind": "limits", "allowed": allowed});
        self.call("usage.consent.set", params).await?;
        Ok(())
    }

    async fn limits(&self, method: &str) -> anyhow::Result<UsageLimits> {
        Ok(serde_json::from_value(self.call(method, json!({})).await?)?)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// How often the stand-in was started for a login, and for limits.
    fn starts(&self) -> (usize, usize) {
        let log = std::fs::read_to_string(self.file("starts")).unwrap_or_default();
        let count = |what: &str| log.lines().filter(|line| *line == what).count();
        (count("auth"), count("-p"))
    }

    /// Make the stored reading six minutes older.
    async fn age(&self) -> anyhow::Result<()> {
        sqlx::query(
            "UPDATE usage_limits SET asked_at = asked_at - 360000, read_at = read_at - 360000",
        )
        .execute(self.service.store().pool())
        .await?;
        Ok(())
    }
}

#[tokio::test]
async fn no_cli_is_started_until_the_user_allows_it() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let gaps = |limits: UsageLimits| -> Vec<(String, Option<LimitsGap>)> {
        limits
            .accounts
            .into_iter()
            .map(|account| (account.provider.unwrap_or_default(), account.gap))
            .collect()
    };
    let refused = vec![
        ("claude".to_owned(), Some(LimitsGap::NotAllowed)),
        ("silent".to_owned(), Some(LimitsGap::NotReported)),
    ];
    assert_eq!(gaps(rig.limits("usage.limits.refresh").await?), refused);
    rig.allow(false).await?;
    assert_eq!(gaps(rig.limits("usage.limits.refresh").await?), refused);
    assert_eq!(gaps(rig.limits("usage.limits.get").await?), refused);
    assert!(
        rig.call("usage.limits.refresh", json!({"agent": "goose"}))
            .await
            .is_err()
    );
    rig.allow(true).await?;
    assert_eq!(gaps(rig.limits("usage.limits.get").await?)[0].1, None);
    assert_eq!(rig.starts(), (0, 0));

    // What was read stays, marked, once the user refuses again.
    rig.limits("usage.limits.refresh").await?;
    rig.allow(false).await?;
    rig.age().await?;
    let limits = rig.limits("usage.limits.refresh").await?;
    assert_eq!(limits.accounts[0].gap, Some(LimitsGap::NotAllowed));
    assert_eq!(limits.accounts[0].windows.len(), 2);
    assert_eq!(rig.starts(), (1, 1));
    Ok(())
}

#[tokio::test]
async fn callers_at_once_share_a_read_and_it_lasts_five_minutes() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.allow(true).await?;
    let (one, two) = tokio::join!(
        rig.limits("usage.limits.refresh"),
        rig.limits("usage.limits.refresh")
    );
    let (one, two) = (one?, two?);
    assert_eq!(one.accounts, two.accounts);
    let claude = &one.accounts[0];
    assert_eq!(claude.account.as_deref(), Some("org-1:dev@example.com"));
    assert_eq!(claude.plan.as_deref(), Some("max"));
    assert_eq!(claude.windows.len(), 2);
    assert_eq!(claude.gap, None);
    assert!(claude.read_at.is_some());
    assert_eq!(rig.starts(), (1, 1));
    let again = rig.limits("usage.limits.refresh").await?;
    assert_eq!(again.accounts, one.accounts);
    assert_eq!(rig.limits("usage.limits.get").await?, again);
    assert_eq!(rig.starts(), (1, 1));

    rig.age().await?;
    rig.limits("usage.limits.refresh").await?;
    assert_eq!(rig.starts(), (2, 2));
    Ok(())
}

/// Every byte of the database, its log included.
fn stored_bytes(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("otd.db"))
        {
            bytes.extend(std::fs::read(path)?);
        }
    }
    Ok(bytes)
}

#[tokio::test]
async fn nothing_of_claudes_sessions_or_activity_is_stored() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.allow(true).await?;
    rig.limits("usage.limits.refresh").await?;
    let windows: String = sqlx::query_scalar("SELECT windows FROM usage_limits")
        .fetch_one(rig.service.store().pool())
        .await?;
    let windows: Value = serde_json::from_str(&windows)?;
    let resets = 1_799_035_200_000_i64;
    assert_eq!(
        windows,
        json!([
            {"id": "seven_day", "label": "Weekly", "kind": "weekly", "durationMinutes": 10080,
             "usedPercent": 25.0, "resetsAt": resets},
            {"id": "model:fable", "label": "Weekly (Fable)", "kind": "weekly",
             "durationMinutes": null, "usedPercent": 0.0, "resetsAt": resets},
        ])
    );
    let bytes = stored_bytes(rig.dir.path())?;
    let holds = |text: &str| {
        bytes
            .windows(text.len())
            .any(|part| part == text.as_bytes())
    };
    assert!(holds("seven_day"), "the reading is in these files");
    for private in ["00000000-0000-4000-8000-00000000000a", "made-up", "Made-up"] {
        assert!(REPLY.contains(private));
        assert!(!holds(private), "{private} was stored");
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_read_keeps_the_last_good_one_and_says_so() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.allow(true).await?;
    rig.limits("usage.limits.refresh").await?;
    rig.age().await?;
    let good = rig.limits("usage.limits.get").await?.accounts.remove(0);
    std::fs::write(
        rig.file("reply"),
        r#"{"type":"control_response","response":{"subtype":"error","request_id":"ot-limits","error":"x"}}
"#,
    )?;
    let before = UnixMillis::now();
    let failed = rig.limits("usage.limits.refresh").await?.accounts.remove(0);
    assert_eq!(failed.windows, good.windows);
    assert_eq!(failed.read_at, good.read_at);
    let Some(LimitsGap::Failed { at, message }) = failed.gap else {
        anyhow::bail!("the failure is not reported");
    };
    assert!(at >= before);
    assert!(message.contains("could not report"), "{message}");
    // A failure is not tried again at once either.
    rig.limits("usage.limits.refresh").await?;
    assert_eq!(rig.starts(), (2, 2));
    Ok(())
}

#[tokio::test]
async fn a_login_with_no_subscription_is_named_and_looked_at_again() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    rig.allow(true).await?;
    std::fs::write(rig.file("login"), r#"{"loggedIn":false}"#)?;
    let limits = rig.limits("usage.limits.refresh").await?;
    assert_eq!(limits.accounts[0].gap, Some(LimitsGap::NotSignedIn));
    std::fs::write(rig.file("login"), r#"{"apiKeySource":"apiKeyHelper"}"#)?;
    rig.limits("usage.limits.refresh").await?;
    let limits = rig.limits("usage.limits.get").await?;
    assert_eq!(limits.accounts[0].gap, Some(LimitsGap::ApiKey));
    assert_eq!(rig.starts(), (2, 0));
    std::fs::write(rig.file("login"), LOGIN)?;
    let limits = rig.limits("usage.limits.refresh").await?;
    assert_eq!(limits.accounts[0].gap, None);
    assert_eq!(limits.accounts[0].windows.len(), 2);
    Ok(())
}
