//! The `automations` toolset against a real `otd` (plan 9be2c046): on by default, off when asked,
//! and an agent's automation waits for the user's approval, which the agent's own connection
//! cannot give.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use ot_client::domain::{
    AutomationId, CheckoutId, CheckoutKind, NewCheckout, NewRepository, RepositoryId,
};
use ot_client::{
    OtApiClient, PhoneAccessUpdate, WakeSettingUpdate, connect_unix, connect_unix_as_agent,
};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResult, ContentBlock};
use rmcp::service::{Peer, RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::bins;

const TOOLS: &[&str] = &[
    "create_automation",
    "delete_automation",
    "list_automations",
    "run_automation_now",
    "update_automation",
];

struct Daemon {
    _child: Child,
    socket: PathBuf,
}

impl Daemon {
    async fn start(dir: &Path) -> anyhow::Result<Self> {
        let socket = dir.join("otd.sock");
        let mut child = Command::new(bins::otd()?)
            // Never the real 7421: a test daemon serves no OAuth sign-in.
            .env("OTD_SIGN_IN", "off")
            .arg("--db")
            .arg(dir.join("otd.db"))
            .arg("--socket")
            .arg(&socket)
            .arg("--model-dir")
            .arg(dir.join("no-model"))
            .args(["--forge", "fake"])
            .env("RUST_LOG", "warn")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("spawning otd")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let ready = tokio::time::timeout(
            Duration::from_secs(30),
            BufReader::new(stdout).lines().next_line(),
        )
        .await
        .context("otd did not get ready in time")??
        .context("otd exited before it was ready")?;
        ensure!(ready.starts_with("otd ready"), "unexpected: {ready}");
        Ok(Self {
            _child: child,
            socket,
        })
    }
}

async fn connect(
    socket: &Path,
    cwd: &Path,
    toolsets: Option<&str>,
) -> anyhow::Result<RunningService<RoleClient, ()>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ot-mcp"));
    command
        .env("OTD_SOCKET", socket)
        .env_remove("OPENTHROTTLE_MCP_TOOLSETS")
        .env_remove("CLAUDECODE")
        .env("RUST_LOG", "warn")
        .current_dir(cwd);
    if let Some(toolsets) = toolsets {
        command.env("OPENTHROTTLE_MCP_TOOLSETS", toolsets);
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn call(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<CallToolResult> {
    let Value::Object(args) = args else {
        bail!("arguments must be an object");
    };
    Ok(peer
        .call_tool(CallToolRequestParams::new(name.to_owned()).with_arguments(args))
        .await?)
}

async fn ok(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<Value> {
    let result = call(peer, name, args).await?;
    ensure!(
        result.is_error != Some(true),
        "{name} failed: {}",
        text_of(&result)
    );
    result
        .structured_content
        .with_context(|| format!("{name} returned no structured content"))
}

async fn err(peer: &Peer<RoleClient>, name: &str, args: Value) -> anyhow::Result<String> {
    let result = call(peer, name, args).await?;
    ensure!(
        result.is_error == Some(true),
        "{name} should have failed, got {}",
        text_of(&result)
    );
    Ok(text_of(&result))
}

fn create_args(key: &str, checkout: (RepositoryId, CheckoutId)) -> Value {
    json!({
        "idempotencyKey": key,
        "name": "Triage",
        "prompt": "Look at the open issues",
        "driver": "claude",
        "workspace": {
            "kind": "checkout",
            "repositoryId": checkout.0,
            "checkoutId": checkout.1,
        },
        "spec": { "kind": "interval", "every": 30, "unit": "minutes" },
        "timezone": "UTC",
    })
}

fn at<'a>(value: &'a Value, pointer: &str) -> anyhow::Result<&'a Value> {
    value
        .pointer(pointer)
        .with_context(|| format!("{pointer} is missing in {value}"))
}

async fn tool_names(running: &RunningService<RoleClient, ()>) -> anyhow::Result<Vec<String>> {
    Ok(running
        .peer()
        .list_all_tools()
        .await?
        .iter()
        .map(|tool| tool.name.to_string())
        .collect())
}

/// A repository with a checkout at `work`, made by the user.
async fn register(
    user: &impl OtApiClient,
    work: &Path,
) -> anyhow::Result<(RepositoryId, CheckoutId)> {
    let repo = user
        .repository_register(NewRepository {
            name: "widgets".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = user
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: work.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repo.id, checkout.id))
}

#[tokio::test]
async fn the_automations_toolset_is_on_by_default_and_can_be_turned_off() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;

    let default = connect(&daemon.socket, &root, None).await?;
    let names = tool_names(&default).await?;
    for tool in TOOLS {
        assert!(names.iter().any(|name| name == tool), "{tool} is listed");
    }
    // Nothing in the surface can approve.
    assert!(names.iter().all(|name| !name.contains("approve")));

    for off in ["none", "-automations"] {
        let running = connect(&daemon.socket, &root, Some(off)).await?;
        let names = tool_names(&running).await?;
        assert!(
            names.iter().all(|name| !TOOLS.contains(&name.as_str())),
            "no automation tool with {off:?}: {names:?}"
        );
    }

    // A prompt that still names a former tool is told the new name.
    let former = CallToolRequestParams::new("create_scheduled_job");
    let refused = default.peer().call_tool(former).await;
    let refused = format!("{:?}", refused.err().context("the former name was taken")?);
    assert!(refused.contains("create_automation"), "{refused}");

    // A saved configuration that still says `scheduling` gets the same tools, under their new names.
    let saved = connect(&daemon.socket, &root, Some("none,scheduling")).await?;
    let names = tool_names(&saved).await?;
    assert!(
        TOOLS
            .iter()
            .all(|tool| names.iter().any(|name| name == tool))
    );
    assert!(
        names.iter().all(|name| !name.contains("schedul")),
        "{names:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_automation_waits_for_the_user_and_the_agent_cannot_approve() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;
    let work = root.join("work");
    std::fs::create_dir_all(&work)?;

    // The user's own connection: a repository, a checkout and an automation of their own.
    let user = connect_unix(&daemon.socket).await?;
    let target = register(&user, &work).await?;

    let running = connect(&daemon.socket, &work, Some("automations")).await?;
    let agent = running.peer().clone();

    // A key is required.
    let mut no_key = create_args("unused", target);
    no_key
        .as_object_mut()
        .context("object")?
        .remove("idempotencyKey");
    err(&agent, "create_automation", no_key).await?;

    // Full access is refused, however it is asked.
    let mut full = create_args("full", target);
    full["access"] = json!("fullAccess");
    let message = err(&agent, "create_automation", full).await?;
    assert!(message.contains("access"), "{message}");

    // The cron kind is accepted by the shared spec type, and an every-minute one is refused.
    let mut every_minute = create_args("every-minute", target);
    every_minute["spec"] = json!({ "kind": "cron", "expression": "* * * * *" });
    let message = err(&agent, "create_automation", every_minute).await?;
    assert!(message.contains("every minute"), "{message}");

    // A created automation is disabled and pending, and a retry returns it.
    let made = ok(&agent, "create_automation", create_args("k1", target)).await?;
    assert_eq!(at(&made, "/automation/automation/enabled")?, &json!(false));
    assert_eq!(
        at(&made, "/automation/automation/approvalState")?,
        &json!("pending")
    );
    assert_eq!(
        at(&made, "/automation/automation/createdVia")?,
        &json!("mcp")
    );
    let job_id = at(&made, "/automation/automation/id")?
        .as_str()
        .context("id")?
        .to_owned();
    let again = ok(&agent, "create_automation", create_args("k1", target)).await?;
    assert_eq!(at(&again, "/automation/automation/id")?, &json!(job_id));
    let listed = ok(&agent, "list_automations", json!({})).await?;
    assert_eq!(
        at(&listed, "/automations")?.as_array().map(Vec::len),
        Some(1)
    );

    // It cannot run before the user approves it.
    let message = err(&agent, "run_automation_now", json!({ "id": job_id })).await?;
    assert!(message.contains("approval"), "{message}");

    // The agent's connection has no way to approve, enable or copy: over the raw API too.
    let raw = connect_unix_as_agent(&daemon.socket, None).await?;
    let id: AutomationId = job_id.parse()?;
    assert!(raw.automation_approve(id).await.is_err());
    assert!(raw.automation_set_enabled(id, true).await.is_err());
    assert!(raw.automation_duplicate(id).await.is_err());
    // Nor anything else that is the user's alone: the agent's method set is an allowlist.
    assert!(raw.pairing_begin(None).await.is_err());
    assert!(
        raw.phone_access_set(PhoneAccessUpdate {
            enabled: Some(true),
            bind: None,
            advertise: None,
        })
        .await
        .is_err()
    );
    assert!(
        raw.wake_set(WakeSettingUpdate {
            enabled: Some(true)
        })
        .await
        .is_err()
    );
    assert!(
        raw.automation_remove_worktrees(Vec::new(), true)
            .await
            .is_err()
    );
    assert!(raw.automation_prune_branches().await.is_err());
    let still = user.automation_get(id).await?.context("still there")?;
    assert!(!still.automation.enabled);

    // An automation the user made can be listed and not changed or deleted by the agent.
    let mine = user
        .automation_create(ot_client::domain::NewAutomation {
            id: None,
            draft: still.automation.draft.clone(),
            enabled: true,
            imported_cron: None,
            idempotency_key: None,
        })
        .await?;
    let theirs = mine.automation.id.to_string();
    let message = err(
        &agent,
        "update_automation",
        json!({ "id": theirs, "name": "Hijacked" }),
    )
    .await?;
    assert!(message.contains("agents created"), "{message}");
    err(&agent, "delete_automation", json!({ "id": theirs })).await?;
    // Nor run the user's own automation now, even an approved, enabled one.
    let message = err(&agent, "run_automation_now", json!({ "id": theirs })).await?;
    assert!(message.contains("agents created"), "{message}");
    let listed = ok(&agent, "list_automations", json!({})).await?;
    assert_eq!(
        at(&listed, "/automations")?.as_array().map(Vec::len),
        Some(2)
    );

    // The user approves in the app; then it runs.
    let approved = user.automation_approve(id).await?;
    assert!(approved.automation.enabled);
    ok(&agent, "run_automation_now", json!({ "id": job_id })).await?;

    // An agent's change takes the approval back.
    let changed = ok(
        &agent,
        "update_automation",
        json!({ "id": job_id, "name": "Triage v2" }),
    )
    .await?;
    assert_eq!(
        at(&changed, "/automation/automation/approvalState")?,
        &json!("pending")
    );
    assert_eq!(
        at(&changed, "/automation/automation/enabled")?,
        &json!(false)
    );

    // It may delete what it created.
    ok(&agent, "delete_automation", json!({ "id": job_id })).await?;
    Ok(())
}

#[tokio::test]
async fn an_agent_proposes_a_command_that_waits_for_the_user() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let daemon = Daemon::start(&root).await?;
    let work = root.join("work");
    std::fs::create_dir_all(&work)?;
    let user = connect_unix(&daemon.socket).await?;
    let target = register(&user, &work).await?;
    let running = connect(&daemon.socket, &work, Some("automations")).await?;
    let agent = running.peer().clone();

    let mut both = create_args("both", target);
    both["command"] = json!("touch ran");
    let message = err(&agent, "create_automation", both.clone()).await?;
    assert!(message.contains("not both"), "{message}");
    let mut command = both;
    let args = command.as_object_mut().context("object")?;
    args.remove("prompt");
    args.remove("driver");
    args.insert("idempotencyKey".to_owned(), json!("command"));

    let mut webhook = command.clone();
    webhook["spec"] = json!({ "kind": "webhook" });
    let message = err(&agent, "create_automation", webhook).await?;
    assert!(message.contains("webhook"), "{message}");
    for kind in ["issueOpened", "pullRequestOpened"] {
        let mut item = command.clone();
        item["spec"] = json!({ "kind": kind });
        let message = err(&agent, "create_automation", item).await?;
        assert!(message.contains("only be made by the user"), "{message}");
    }

    let made = ok(&agent, "create_automation", command).await?;
    let action = json!({ "kind": "command", "command": "touch ran" });
    assert_eq!(at(&made, "/automation/automation/action")?, &action);
    assert_eq!(
        at(&made, "/automation/automation/approvalState")?,
        &json!("pending")
    );
    assert_eq!(at(&made, "/automation/automation/enabled")?, &json!(false));
    let id = at(&made, "/automation/automation/id")?.clone();
    let message = err(&agent, "run_automation_now", json!({ "id": id })).await?;
    assert!(message.contains("approval"), "{message}");
    let change = json!({ "id": id, "spec": { "kind": "webhook" } });
    let message = err(&agent, "update_automation", change).await?;
    assert!(message.contains("webhook"), "{message}");
    let change = json!({ "id": id, "spec": { "kind": "issueOpened" } });
    let message = err(&agent, "update_automation", change).await?;
    assert!(message.contains("only be made by the user"), "{message}");

    // Until then not even the user's own Run now starts it.
    let automation: AutomationId = id.as_str().context("id")?.parse()?;
    assert!(user.automation_run_now(automation, None).await.is_err());
    let runs = user
        .automation_runs(Some(automation), None, None, None, None)
        .await?;
    assert_eq!(runs.items.len(), 0);
    assert!(!work.join("ran").exists());

    // Approved, it runs; another command waits for the user again.
    user.automation_approve(automation).await?;
    ok(&agent, "run_automation_now", json!({ "id": id })).await?;
    let ran = async {
        while !work.join("ran").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), ran).await?;
    let change = json!({ "id": id, "command": "touch other" });
    let changed = ok(&agent, "update_automation", change).await?;
    assert_eq!(
        at(&changed, "/automation/automation/approvalState")?,
        &json!("pending")
    );
    Ok(())
}
