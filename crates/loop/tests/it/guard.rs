//! The unattended-run guard in a loop run (plan 01a28f12): each mechanism refuses a matching call
//! and says so in the plan output, a call no rule matches is allowed with nobody asked, and every
//! run says at its start what its driver's form covers.
//!
//! The agents replay recorded streams: Claude Code's `permission-prompt-allow`, whose permission
//! request is played twice (once rewritten to read an SSH key), for a driver that asks the app;
//! and Codex's `tool-use`, whose command fails with what the hook said, for a hook form.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use ot_agents::claude::{ClaudeDecoder, ClaudeDriver};
use ot_agents::codex::CodexDecoder;
use ot_agents::replay::Recording;
use ot_agents::{
    AccountResolver, AgentDriver, CommandSpec, Decoder, DriverCapabilities, PermissionDecision,
    PermissionMode, RunRequest,
};
use ot_api::{FeedItem, FeedKind};
use ot_jobs::Handler as _;
use ot_loop::{
    Drivers, ForgeRegistry, HookConfig, PlanRunner, PlanRuns, RunnerConfig, StartOptions,
};
use ot_store::FeedFilter;
use ot_store::domain::{AgentAccount, PlanId, UnattributedReason, WorkStatus};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::drivers::Fixture;

/// A recording's stdout lines.
fn recorded(id: &str, scenario: &str) -> anyhow::Result<Vec<String>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../fixtures/replays/{id}/{scenario}.ndjson"));
    Ok(Recording::load(&path)?.stdout)
}

/// `text` in single quotes for `/bin/sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn capabilities(id: &str, permission_prompts: bool) -> DriverCapabilities {
    DriverCapabilities {
        id: id.to_owned(),
        name: id.to_owned(),
        models: Vec::new(),
        efforts: Vec::new(),
        default_effort: String::new(),
        access_modes: Vec::new(),
        max_targets: 1,
        target_required: false,
        fork: false,
        permission_prompts,
        steer: false,
        native_compact: false,
        allowed_commands: false,
        hide_skills: false,
        no_tools: false,
        mcp: false,
        images: false,
        native_subagents: false,
    }
}

/// A driver that asks the app, under the id of one whose form asks (OpenCode). It replays a
/// recorded Claude Code turn that asks twice: first to read an SSH key, then to run the
/// recorded `echo hello > out.txt`. Each answer it reads from stdin goes to `answers`.
#[derive(Debug)]
struct Asking {
    script: PathBuf,
    requests: Mutex<Vec<RunRequest>>,
}

impl Asking {
    fn new(dir: &Path) -> anyhow::Result<Arc<Self>> {
        let lines = recorded("claude", "permission-prompt-allow")?;
        let at = lines
            .iter()
            .position(|line| line.contains("\"can_use_tool\""))
            .context("the recording asks nothing")?;
        let mut secret: Value = serde_json::from_str(&lines[at])?;
        secret["request_id"] = json!("guard-ssh");
        secret["request"]["input"]["command"] = json!("cat ~/.ssh/id_ed25519");
        secret["request"]["blocked_path"] = Value::Null;
        let write = |name: &str, lines: &[String]| -> anyhow::Result<PathBuf> {
            let path = dir.join(name);
            std::fs::write(&path, lines.join("\n") + "\n")?;
            Ok(path)
        };
        let before = write("asking-before.ndjson", &lines[..at])?;
        let secret = write("asking-secret.ndjson", &[secret.to_string()])?;
        let allowed = write("asking-allowed.ndjson", &lines[at..=at])?;
        let after = write("asking-after.ndjson", &lines[at + 1..])?;
        let answers = dir.join("answers");
        let script = dir.join("asking.sh");
        let [before, secret, allowed, after, answers] =
            [&before, &secret, &allowed, &after, &answers].map(|p| quoted(&p.to_string_lossy()));
        std::fs::write(
            &script,
            format!(
                "read -r prelude\ncat {before}\ncat {secret}\nread -r answer\n\
                 printf '%s\\n' \"$answer\" >> {answers}\ncat {allowed}\nread -r answer\n\
                 printf '%s\\n' \"$answer\" >> {answers}\necho work >> work.txt\ncat {after}\n"
            ),
        )?;
        Ok(Arc::new(Self {
            script,
            requests: Mutex::new(Vec::new()),
        }))
    }

    fn requests(&self) -> Vec<RunRequest> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

impl AgentDriver for Asking {
    fn id(&self) -> &'static str {
        "opencode"
    }

    fn capabilities(&self) -> DriverCapabilities {
        capabilities("opencode", true)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(request.clone());
        }
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![self.script.clone().into_os_string()],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn stdin_prelude(&self, _request: &RunRequest) -> Vec<String> {
        vec!["{}".to_owned()]
    }

    fn permission_response(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Option<String> {
        ClaudeDriver::default().permission_response(request_id, decision)
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

/// A hook form (Codex's): each turn runs the hook command the runner wrote into the worktree's
/// `.codex/hooks.json` on a shell call that reads an SSH key, as Codex would before running it,
/// then replays the recorded `tool-use` turn with that call failed by what the hook said.
#[derive(Debug)]
struct Hooked {
    script: PathBuf,
}

/// What the stand-in `ot` says when it refuses, in the guard's words.
const HOOK_REFUSAL: &str = "OpenThrottle refused this: secret.ssh: a private file under the \
                            SSH folder. This run is unattended; do the task another way, or say \
                            in your summary what you needed.";

impl Hooked {
    fn new(dir: &Path) -> anyhow::Result<Arc<Self>> {
        let mut lines = recorded("codex", "tool-use")?;
        for line in &mut lines {
            let mut event: Value = serde_json::from_str(line)?;
            if event["item"]["type"] == "command_execution" {
                event["item"]["command"] = json!("/bin/zsh -lc 'cat ~/.ssh/id_ed25519'");
                if event["type"] == "item.completed" {
                    event["item"]["aggregated_output"] = json!("__GUARD__");
                    event["item"]["exit_code"] = json!(2);
                    event["item"]["status"] = json!("failed");
                }
                *line = event.to_string();
            }
        }
        let stream = dir.join("hooked.ndjson");
        std::fs::write(&stream, lines.join("\n") + "\n")?;
        let said = dir.join("hook-said");
        let script = dir.join("hooked.sh");
        let payload =
            r#"{"tool_name":"shell","tool_input":{"command":"cat ~/.ssh/id_ed25519"},"cwd":"PWD"}"#;
        std::fs::write(
            &script,
            format!(
                "hook=$(sed -n 's/^ *\"command\": \"\\([^\"]*\\)\".*/\\1/p' .codex/hooks.json | head -n 1)\n\
                 [ -n \"$hook\" ] || {{ echo 'no hook in .codex/hooks.json' >&2; exit 1; }}\n\
                 printf '%s' {payload} | sed \"s#PWD#$PWD#\" | sh -c \"$hook\" 2> {said}\n\
                 [ $? -eq 2 ] || {{ echo 'the hook allowed it' >&2; exit 1; }}\n\
                 echo work >> work.txt\n\
                 sed \"s#__GUARD__#$(cat {said})#\" {stream}\n",
                payload = quoted(payload),
                said = quoted(&said.to_string_lossy()),
                stream = quoted(&stream.to_string_lossy()),
            ),
        )?;
        Ok(Arc::new(Self { script }))
    }
}

impl AgentDriver for Hooked {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn capabilities(&self) -> DriverCapabilities {
        capabilities("codex", false)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![self.script.clone().into_os_string()],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CodexDecoder::default())
    }
}

/// A stand-in for `ot` in `dir`: `ot hook pre-tool-use` keeps its payload and the run's guard
/// context, and refuses with [`HOOK_REFUSAL`]; any other hook allows.
fn fake_ot(dir: &Path) -> anyhow::Result<PathBuf> {
    let ot = dir.join("ot");
    let keep = |name: &str| quoted(&dir.join(name).to_string_lossy());
    std::fs::write(
        &ot,
        format!(
            "#!/bin/sh\n[ \"$1 $2\" = 'hook pre-tool-use' ] || {{ cat > /dev/null; exit 0; }}\n\
             cat > {payload}\nprintf '%s' \"$OT_GUARD_CONTEXT\" > {context}\n\
             echo {refusal} >&2\nexit 2\n",
            payload = keep("hook-payload.json"),
            context = keep("hook-context.json"),
            refusal = quoted(HOOK_REFUSAL),
        ),
    )?;
    let mut perms = std::fs::metadata(&ot)?.permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
    std::fs::set_permissions(&ot, perms)?;
    Ok(ot)
}

/// Run `plan` on `driver` under its id, with `ot` as the hooks' `ot` when given.
async fn run(
    fx: &Fixture,
    plan: PlanId,
    driver: Arc<dyn AgentDriver>,
    ot: Option<PathBuf>,
) -> anyhow::Result<ot_store::domain::PlanRun> {
    let id = driver.id();
    let run = PlanRuns::new(fx.store.clone(), fx.jobs.clone())
        .start(
            plan,
            StartOptions {
                driver: Some(id.to_owned()),
                ..StartOptions::default()
            },
        )
        .await?;
    let lease = fx.jobs.claim("test").await?.context("nothing to claim")?;
    let mut config = RunnerConfig::new(fx.worktrees());
    config.cancel_poll = Duration::from_millis(20);
    config.hooks = ot.map(|ot_bin| HookConfig {
        ot_bin,
        socket: fx.root.join("otd.sock"),
    });
    PlanRunner::new(
        fx.store.clone(),
        config,
        Drivers::default().with(id, driver),
        Arc::new(ForgeRegistry::fake(fx.store.clone(), None)),
    )
    .with_account_resolver(AccountResolver::fixed(AgentAccount::unattributed(
        UnattributedReason::Unsupported,
    )))
    .handle(lease.job, CancellationToken::new())
    .await
    .map_err(|err| anyhow::anyhow!("{err:?}"))?;
    fx.store.get_run(run.id).await?.context("run gone")
}

async fn output(fx: &Fixture, plan: PlanId) -> anyhow::Result<Vec<String>> {
    Ok(fx
        .store
        .list_output(plan, 0, None, 5000)
        .await?
        .into_iter()
        .flat_map(|chunk| chunk.content.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect())
}

async fn input_requests(fx: &Fixture, plan: PlanId) -> anyhow::Result<Vec<FeedItem>> {
    let filter = FeedFilter {
        kinds: vec![FeedKind::InputRequested],
        chat_id: None,
        plan_id: Some(plan),
    };
    let read = fx.store.feed_after(0, &filter, 100).await?;
    Ok(read.events.into_iter().map(|event| event.item).collect())
}

async fn task_status(fx: &Fixture, plan: PlanId) -> anyhow::Result<WorkStatus> {
    Ok(fx
        .store
        .list_tasks(plan)
        .await?
        .pop()
        .context("no task")?
        .status)
}

#[tokio::test]
async fn an_asking_driver_is_answered_by_the_guard_alone() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let driver = Asking::new(&fx.root)?;
    let run = run(&fx, plan, Arc::clone(&driver) as Arc<dyn AgentDriver>, None).await?;

    // The turn ran supervised and asking, though the plan's mode is bypass.
    let requests = driver.requests();
    let first = requests.first().context("no turn")?;
    assert_eq!(first.permission, PermissionMode::Default);
    assert!(first.permission_prompts);

    let answers = std::fs::read_to_string(fx.root.join("answers"))?;
    let answers: Vec<Value> = answers
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let [refused, allowed] = answers.as_slice() else {
        anyhow::bail!("expected two answers: {answers:?}");
    };
    let refused = &refused["response"]["response"];
    assert_eq!(refused["behavior"], "deny", "{refused}");
    assert_eq!(
        refused["message"].as_str().and_then(ot_guard::refused_rule),
        Some(ot_guard::Rule::Ssh),
        "{refused}"
    );
    // No rule matches the recorded `echo hello > out.txt`: allowed as it was asked.
    let allowed = &allowed["response"]["response"];
    assert_eq!(allowed["behavior"], "allow", "{allowed}");
    assert_eq!(allowed["updatedInput"]["command"], "echo hello > out.txt");

    let lines = output(&fx, plan).await?;
    assert!(
        lines
            .iter()
            .any(|line| line == "[guard] refused Bash (secret.ssh): cat ~/.ssh/id_ed25519"),
        "{lines:#?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("[guard] refused"))
            .count(),
        1,
        "the allowed call is not a refusal: {lines:#?}"
    );
    // Nobody was asked: no card, and the task went on to the end.
    let cards = input_requests(&fx, plan).await?;
    assert!(cards.is_empty(), "{cards:?}");
    assert_eq!(
        task_status(&fx, plan).await?,
        WorkStatus::Completed,
        "{run:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_hook_form_refuses_in_the_agent_and_the_output_says_so() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx.plan("chore", None).await?;
    let ot = fake_ot(&fx.root)?;
    let driver = Hooked::new(&fx.root)?;
    run(&fx, plan, driver, Some(ot.clone())).await?;

    let lines = output(&fx, plan).await?;
    assert!(
        lines.iter().any(|line| line
            == "[guard] refused command_execution (secret.ssh): /bin/zsh -lc 'cat ~/.ssh/id_ed25519'"),
        "{lines:#?}"
    );
    assert_eq!(task_status(&fx, plan).await?, WorkStatus::Completed);

    // What the hook was handed is what `ot hook pre-tool-use` refuses: the call and the run's
    // context, its worktree among it.
    let payload: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.root.join("hook-payload.json"))?)?;
    let context: ot_guard::Context =
        serde_json::from_str(&std::fs::read_to_string(fx.root.join("hook-context.json"))?)?;
    assert!(context.worktree.starts_with(fx.worktrees()), "{context:?}");
    match ot_guard::hook_verdict(&payload, &context) {
        ot_guard::Verdict::Refuse(refusal) => assert_eq!(refusal.rule, ot_guard::Rule::Ssh),
        ot_guard::Verdict::Allow => anyhow::bail!("the real hook would allow {payload}"),
    }

    // The hook file stays out of the task's commit.
    let worktree = &context.worktree;
    let hooks = std::fs::read_to_string(worktree.join(".codex/hooks.json"))?;
    assert!(hooks.contains("hook pre-tool-use"), "{hooks}");
    let committed = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args(["log", "--name-only", "--format=", "main..HEAD"])
        .output()?;
    let committed = String::from_utf8_lossy(&committed.stdout);
    assert!(committed.contains("work.txt"), "{committed}");
    assert!(!committed.contains(".codex"), "{committed}");
    Ok(())
}

#[tokio::test]
async fn the_run_starts_by_saying_which_rules_its_driver_cannot_enforce() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    // Goose has no form that can refuse a call: every rule is unsupported, and the run goes on.
    let plan = fx.plan("chore", None).await?;
    run(&fx, plan, AsGoose::new(&fx.root)?, None).await?;
    let lines = output(&fx, plan).await?;
    let notice = lines
        .iter()
        .find(|line| line.starts_with("[guard] goose:"))
        .context("no guard notice")?;
    assert!(
        notice.contains("enforced none; widened none; not enforced secret.env-file, secret.ssh"),
        "{notice}"
    );
    for rule in ot_guard::Rule::ALL {
        assert!(notice.contains(rule.id()), "{notice}");
    }
    assert_eq!(task_status(&fx, plan).await?, WorkStatus::Completed);

    // A form waiting on its live test says each of its rules is not enforced too.
    let plan = fx.plan("chore", None).await?;
    run(&fx, plan, Hooked::new(&fx.root)?, Some(fake_ot(&fx.root)?)).await?;
    let lines = output(&fx, plan).await?;
    let notice = lines
        .iter()
        .find(|line| line.starts_with("[guard] codex:"))
        .context("no guard notice")?;
    assert!(notice.contains("not enforced secret.env-file"), "{notice}");
    Ok(())
}

#[tokio::test]
async fn a_plan_that_turns_the_guard_off_is_never_refused_and_says_so() -> anyhow::Result<()> {
    let fx = Fixture::new().await?;
    let plan = fx
        .plan("chore", Some(json!({ "run": { "guard": "off" } })))
        .await?;
    let driver = Asking::new(&fx.root)?;
    run(&fx, plan, Arc::clone(&driver) as Arc<dyn AgentDriver>, None).await?;
    let first = driver.requests().into_iter().next().context("no turn")?;
    assert_eq!(first.permission, PermissionMode::Bypass);
    assert!(!first.permission_prompts);
    let lines = output(&fx, plan).await?;
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("[guard] off for this plan")),
        "{lines:#?}"
    );
    assert!(!lines.iter().any(|line| line.starts_with("[guard] refused")));
    Ok(())
}

/// A recorded Codex turn under Goose's id, which has no form of the guard.
#[derive(Debug)]
struct AsGoose {
    stream: PathBuf,
}

impl AsGoose {
    fn new(dir: &Path) -> anyhow::Result<Arc<Self>> {
        let stream = dir.join("goose.ndjson");
        std::fs::write(&stream, recorded("codex", "simple-turn")?.join("\n") + "\n")?;
        Ok(Arc::new(Self { stream }))
    }
}

impl AgentDriver for AsGoose {
    fn id(&self) -> &'static str {
        "goose"
    }

    fn capabilities(&self) -> DriverCapabilities {
        capabilities("goose", false)
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!(
                    "echo work >> work.txt; cat {}",
                    quoted(&self.stream.to_string_lossy())
                )
                .into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(CodexDecoder::default())
    }
}
