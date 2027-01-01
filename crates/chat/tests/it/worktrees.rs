//! An automation chat turn in a new worktree, and the cleanup of an automation's old ones, on
//! temporary git repositories (plan 9be2c046, D5).

use std::ops::Not;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use ot_agents::claude::ClaudeDecoder;
use ot_agents::{AgentDriver, CommandSpec, Decoder, DriverCapabilities, Drivers, RunRequest};
use ot_chat::automation_worktrees::{self, KeepPolicy, cleanup_automation};
use ot_chat::worktrees::{create_command_worktrees, create_turn_worktrees};
use ot_chat::{ChatConfig, ChatRunner};
use ot_git::Git;
use ot_jobs::{Jobs, Worker, WorkerConfig};
use ot_store::domain::{
    Automation, AutomationAction, AutomationDraft, AutomationRunStatus, AutomationRunTrigger,
    AutomationSpec, BranchNaming, ChatAccess, ChatTurn, CheckoutId, CheckoutKind, Destination,
    MisfirePolicy, NewAutomation, NewCheckout, NewRepository, Patch, RepositoryId, SettingsScope,
    TurnStatus, UnixMillis, Weekday, Workspace, WorktreeRepository, WorktreeRequest,
    WorktreeSettings, WorktreeSettingsPatch,
};
use ot_store::{CommandEnd, Store};
use ot_textgen::{FakeGenerator, TextGen, TextKind};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

mod prepared;
mod pull_request;

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: i64 = 1_796_126_400_000;

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn commit(dir: &Path, file: &str, message: &str) -> anyhow::Result<()> {
    std::fs::write(dir.join(file), message)?;
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "-m", message])?;
    Ok(())
}

struct World {
    dir: tempfile::TempDir,
    store: Store,
    git: Git,
    repository: RepositoryId,
    origin: PathBuf,
    primary: PathBuf,
    root: PathBuf,
}

impl World {
    /// A repository with a bare `origin` and a clone as its primary checkout. Without a remote
    /// when `remote` is false.
    async fn new(remote: bool) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = ot_platform::files::canonicalize(dir.path())?;
        let origin = base.join("origin.git");
        let primary = base.join("apex");
        std::fs::create_dir_all(&primary)?;
        git(&primary, &["init", "-q", "-b", "main"])?;
        commit(&primary, "a.txt", "first")?;
        if remote {
            std::fs::create_dir_all(&origin)?;
            git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
            git(
                &primary,
                &["remote", "add", "origin", origin.to_str().context("path")?],
            )?;
            git(&primary, &["push", "-q", "-u", "origin", "main"])?;
        }
        let store = Store::open(&base.join("otd.db")).await?;
        let repository = store
            .register_repository(NewRepository {
                id: None,
                name: "apex".to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(Self {
            root: base.join("worktrees"),
            dir,
            store,
            git: Git::new("git"),
            repository: repository.id,
            origin,
            primary,
        })
    }

    async fn automation(&self, base_branch: Option<&str>) -> anyhow::Result<Automation> {
        Ok(self
            .store
            .create_automation(
                NewAutomation {
                    id: None,
                    draft: AutomationDraft {
                        name: "Nightly triage".to_owned(),
                        prompt: "look".to_owned(),
                        driver: "claude".to_owned(),
                        model: None,
                        effort: None,
                        access: ChatAccess::FullAccess,
                        destination: Destination::NewChat,
                        when_busy: Default::default(),
                        compact_between_runs: true,
                        workspace: Workspace::NewWorktree {
                            repository_id: self.repository,
                            base_branch: base_branch.map(str::to_owned),
                            additional_repositories: Vec::new(),
                        },
                        spec: AutomationSpec::AtTime {
                            time: "09:00".to_owned(),
                            weekdays: Weekday::WEEKDAYS.to_vec(),
                        },
                        timezone: "UTC".to_owned(),
                        misfire: MisfirePolicy::RunOnce,
                        action: Default::default(),
                        overlap: Default::default(),
                        if_interrupted: Default::default(),
                        agent_access: Default::default(),
                        timeout_minutes: 15,
                        notify_on_success: false,
                        allowed_commands: Vec::new(),
                        keep_worktrees: 5,
                        keep_days: None,
                        tags: Vec::new(),
                    },
                    enabled: true,
                    imported_cron: None,
                    idempotency_key: None,
                },
                UnixMillis(NOW),
            )
            .await?)
    }

    /// Fire the automation `minutes` after `NOW`: the turn and the worktree request it carries.
    async fn fire(
        &self,
        automation: &Automation,
        minutes: i64,
    ) -> anyhow::Result<(ChatTurn, WorktreeRequest)> {
        let at = UnixMillis(NOW + minutes * 60_000);
        let fired = self
            .store
            .fire_automation(automation.id, AutomationRunTrigger::RunNow, at, at)
            .await?;
        let request = self
            .store
            .chat_turn_worktree(fired.turn.id)
            .await?
            .context("the turn has no worktree request")?;
        Ok((fired.turn, request))
    }

    async fn make_worktree(
        &self,
        turn: &ChatTurn,
        request: &WorktreeRequest,
    ) -> anyhow::Result<ot_store::domain::Checkout> {
        let made = create_turn_worktrees(
            &self.store,
            &self.git,
            &self.root,
            &WorktreeSettings::built_in(self.root.to_string_lossy()),
            turn.id,
            request,
            &CancellationToken::new(),
        )
        .await?;
        let [one] = made.checkouts.as_slice() else {
            anyhow::bail!("expected one worktree");
        };
        ensure!(made.thread_folder.is_none());
        Ok(one.clone())
    }

    /// What the daemon does moments after a thread settles (a run with nothing to report settles its
    /// own), here with no action to run: cleanup leaves the worktree alone until then.
    async fn act_on_settles(&self) -> anyhow::Result<()> {
        for settle in self.store.due_settles().await? {
            ensure!(self.store.claim_settle(settle, &[]).await?);
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_remote_base_is_fetched_and_the_worktree_registered_everywhere() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    // origin moves on after the clone: only a fetch finds it.
    let other = ot_platform::files::canonicalize(w.dir.path())?.join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.origin.to_str().context("path")?,
            other.to_str().context("path")?,
        ],
    )?;
    commit(&other, "b.txt", "second")?;
    git(&other, &["push", "-q", "origin", "main"])?;
    let new_tip = git(&other, &["rev-parse", "HEAD"])?;
    ensure!(git(&w.primary, &["rev-parse", "origin/main"])? != new_tip);

    let automation = w.automation(None).await?;
    let (turn, request) = w.fire(&automation, 0).await?;
    assert_eq!(request.branch, "automation/nightly-triage/20261201-1200");
    let checkout = w.make_worktree(&turn, &request).await?;

    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    assert_eq!(checkout.branch.as_deref(), Some(request.branch.as_str()));
    assert!(Path::new(&checkout.path).starts_with(&w.root));
    assert_eq!(
        git(Path::new(&checkout.path), &["rev-parse", "HEAD"])?,
        new_tip
    );
    // The local main was not touched.
    assert_ne!(git(&w.primary, &["rev-parse", "main"])?, new_tip);

    // The turn's targets, its chat and the run snapshot carry the checkout.
    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    assert_eq!(turn.targets, vec![checkout.id]);
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    assert_eq!(chat.targets, vec![checkout.id]);
    let run = w
        .store
        .automation_run_for_turn(turn.id)
        .await?
        .context("run")?;
    assert_eq!(run.checkout_id, Some(checkout.id));
    assert_eq!(run.checkout_path.as_deref(), Some(checkout.path.as_str()));
    Ok(())
}

#[tokio::test]
async fn a_remote_branch_base_is_fetched_first_and_the_worktree_tracks_it() -> anyhow::Result<()> {
    // A pull request's head branch (plan 01a29e9e): pushed by someone else, never fetched here.
    let w = World::new(true).await?;
    let other = ot_platform::files::canonicalize(w.dir.path())?.join("other");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.origin.to_str().context("path")?,
            other.to_str().context("path")?,
        ],
    )?;
    git(&other, &["checkout", "-q", "-b", "feat/pr-head"])?;
    commit(&other, "pr.txt", "the pull request's work")?;
    git(&other, &["push", "-q", "origin", "feat/pr-head"])?;
    let head = git(&other, &["rev-parse", "HEAD"])?;
    ensure!(
        git(&w.primary, &["branch", "-r"])?
            .contains("feat/pr-head")
            .not()
    );

    let automation = w.automation(None).await?;
    let (turn, mut request) = w.fire(&automation, 0).await?;
    request.base = Some("origin/feat/pr-head".to_owned());
    request.branch = "feat/pr-head".to_owned();
    let checkout = w.make_worktree(&turn, &request).await?;

    assert_eq!(checkout.branch.as_deref(), Some("feat/pr-head"));
    let path = Path::new(&checkout.path);
    assert_eq!(git(path, &["rev-parse", "HEAD"])?, head);
    assert_eq!(
        git(path, &["rev-parse", "--abbrev-ref", "@{upstream}"])?,
        "origin/feat/pr-head"
    );
    // The primary checkout stays on its branch.
    assert_eq!(git(&w.primary, &["branch", "--show-current"])?, "main");
    Ok(())
}

fn write_project_file(primary: &Path, text: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(primary.join(".openthrottle"))?;
    std::fs::write(primary.join(".openthrottle/project.json"), text)?;
    Ok(())
}

/// The project file reaches an automation run's worktree, a setting beats it, and one that cannot be
/// read leaves the built-in default (plan 01a2bf50).
#[tokio::test]
async fn the_project_file_says_where_a_worktree_starts_until_a_setting_does() -> anyhow::Result<()>
{
    let w = World::new(true).await?;
    // The local main is one commit ahead of origin's.
    let remote = git(&w.primary, &["rev-parse", "HEAD"])?;
    commit(&w.primary, "b.txt", "local only")?;
    let local = git(&w.primary, &["rev-parse", "HEAD"])?;
    let automation = w.automation(None).await?;
    let start = async |minutes| -> anyhow::Result<String> {
        let (turn, request) = w.fire(&automation, minutes).await?;
        let checkout = w.make_worktree(&turn, &request).await?;
        git(Path::new(&checkout.path), &["rev-parse", "HEAD"])
    };

    assert_eq!(start(0).await?, remote);
    write_project_file(&w.primary, r#"{"worktree": {"startFromRemote": false}}"#)?;
    assert_eq!(start(1).await?, local);
    write_project_file(&w.primary, "{ not json")?;
    assert_eq!(start(2).await?, remote);
    write_project_file(&w.primary, r#"{"worktree": {"startFromRemote": false}}"#)?;
    w.store
        .set_worktree_settings(
            SettingsScope::Global,
            WorktreeSettingsPatch {
                start_from_remote: Patch::Set(true),
                ..WorktreeSettingsPatch::default()
            },
        )
        .await?;
    assert_eq!(start(3).await?, remote);
    Ok(())
}

/// The project file's `submodules` reaches a chat's worktree; without it they stay empty.
#[tokio::test]
async fn the_project_file_initialises_a_chat_worktrees_submodules() -> anyhow::Result<()> {
    let mut w = World::new(false).await?;
    let library = ot_platform::files::canonicalize(w.dir.path())?.join("library");
    std::fs::create_dir_all(&library)?;
    git(&library, &["init", "-q", "-b", "main"])?;
    commit(&library, "lib.txt", "lib")?;
    git(
        &w.primary,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            library.to_str().context("path")?,
            "library",
        ],
    )?;
    git(&w.primary, &["commit", "-q", "-m", "add the submodule"])?;
    // Git refuses a submodule at a file path unless it is told otherwise.
    let allowing = w.dir.path().join("git-allowing-files");
    std::fs::write(
        &allowing,
        "#!/bin/sh\nexec git -c protocol.file.allow=always \"$@\"\n",
    )?;
    ot_platform::files::set_mode(&allowing, 0o755)?;
    w.git = Git::new(allowing.to_str().context("path")?);

    let make = async |branch: &str| -> anyhow::Result<PathBuf> {
        let request = WorktreeRequest {
            repository_id: w.repository,
            branch: branch.to_owned(),
            base: None,
            additional_repositories: Vec::new(),
            prepared: None,
        };
        let turn = w.chat_turn(&request).await?;
        Ok(PathBuf::from(w.make_worktree(&turn, &request).await?.path))
    };
    assert!(!make("chat/plain").await?.join("library/lib.txt").exists());
    write_project_file(&w.primary, r#"{"worktree": {"submodules": "top"}}"#)?;
    assert!(make("chat/top").await?.join("library/lib.txt").is_file());
    Ok(())
}

#[tokio::test]
async fn a_second_clone_is_never_branched_from() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    // A second clone of the same remote, at a path that sorts before the primary.
    let clone = ot_platform::files::canonicalize(w.dir.path())?.join("a-clone");
    git(
        w.dir.path(),
        &[
            "clone",
            "-q",
            w.origin.to_str().context("path")?,
            clone.to_str().context("path")?,
        ],
    )?;
    w.store
        .register_checkout(NewCheckout {
            repository_id: w.repository,
            kind: CheckoutKind::Clone,
            path: clone.to_string_lossy().into_owned(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    let automation = w.automation(None).await?;
    let (turn, request) = w.fire(&automation, 0).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    // The worktree belongs to the primary's repository, and the clone has none.
    let common = git(
        Path::new(&checkout.path),
        &["rev-parse", "--git-common-dir"],
    )?;
    assert_eq!(Path::new(&common), w.primary.join(".git"));
    assert_eq!(
        git(&clone, &["worktree", "list", "--porcelain"])?
            .lines()
            .filter(|l| l.starts_with("worktree "))
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_local_base_branch_is_used_as_is() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    git(&w.primary, &["checkout", "-q", "-b", "develop"])?;
    commit(&w.primary, "d.txt", "develop work")?;
    let develop = git(&w.primary, &["rev-parse", "HEAD"])?;
    git(&w.primary, &["checkout", "-q", "main"])?;

    let automation = w.automation(Some("develop")).await?;
    let (turn, request) = w.fire(&automation, 0).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    assert_eq!(
        git(Path::new(&checkout.path), &["rev-parse", "HEAD"])?,
        develop
    );
    Ok(())
}

#[tokio::test]
async fn no_remote_falls_back_to_the_local_default_and_a_taken_branch_gets_a_suffix()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let automation = w.automation(None).await?;
    let (first, request) = w.fire(&automation, 0).await?;
    let (second, same) = w.fire(&automation, 0).await?;
    assert_eq!(request.branch, same.branch);

    let one = w.make_worktree(&first, &request).await?;
    let two = w.make_worktree(&second, &same).await?;
    assert_eq!(
        one.branch.as_deref(),
        Some("automation/nightly-triage/20261201-1200")
    );
    assert_eq!(
        two.branch.as_deref(),
        Some("automation/nightly-triage/20261201-1200-2")
    );
    assert_ne!(one.path, two.path);
    let main = git(&w.primary, &["rev-parse", "main"])?;
    assert_eq!(git(Path::new(&two.path), &["rev-parse", "HEAD"])?, main);
    Ok(())
}

/// A driver that records the request it was given and then exits without a result.
#[derive(Debug, Default)]
struct Probe {
    requests: Mutex<Vec<RunRequest>>,
    /// Report that it can be asked (permission prompts and questions), as Claude does.
    prompts: bool,
    /// Report that it takes `allowed_commands`, as Claude does.
    allowed: bool,
}

impl AgentDriver for Probe {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Probe".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 8,
            target_required: false,
            fork: false,
            permission_prompts: self.prompts,
            steer: false,
            native_compact: false,
            allowed_commands: self.allowed,
            hide_skills: true,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        self.requests
            .lock()
            .map_err(|e| e.to_string())?
            .push(request.clone());
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), "exit 0".into()],
            cwd: None,
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ClaudeDecoder::default())
    }
}

async fn run_turn(w: &World, probe: &Arc<Probe>, turn: &ChatTurn) -> anyhow::Result<ChatTurn> {
    run_turn_with(w, probe, turn, TextGen::disabled()).await
}

async fn run_turn_with(
    w: &World,
    probe: &Arc<Probe>,
    turn: &ChatTurn,
    textgen: TextGen,
) -> anyhow::Result<ChatTurn> {
    run_turn_keeping(
        w,
        probe,
        turn,
        textgen,
        ot_chat::snapshots::SNAPSHOT_TURNS_KEPT,
    )
    .await
}

async fn run_turn_keeping(
    w: &World,
    probe: &Arc<Probe>,
    turn: &ChatTurn,
    textgen: TextGen,
    snapshot_turns_kept: usize,
) -> anyhow::Result<ChatTurn> {
    let jobs = Jobs::new(w.store.pool().clone(), Duration::from_secs(30));
    let runner = ChatRunner::new(
        w.store.clone(),
        Drivers::default().with("claude", probe.clone()),
        ChatConfig {
            cancel_poll: Duration::from_millis(20),
            busy_poll: Duration::from_millis(20),
            worktrees_root: w.root.clone(),
            worktree_defaults: w.defaults(),
            textgen,
            snapshot_turns_kept,
            ..ChatConfig::default()
        },
    );
    let worker = Worker::new(
        jobs,
        Arc::new(runner),
        WorkerConfig {
            idle_poll: Duration::from_millis(20),
            retry_after: Duration::from_millis(50),
        },
    );
    let (shutdown, rx) = watch::channel(false);
    let handle = tokio::spawn(worker.run(rx));
    // Generous: a turn runs git dozens of times, which is slow on Windows and on a loaded machine.
    let deadline = Instant::now() + Duration::from_secs(90);
    let settled = loop {
        let now = w.store.get_chat_turn(turn.id).await?.context("turn gone")?;
        if now.status.is_settled() {
            break now;
        }
        ensure!(Instant::now() < deadline, "turn stuck {}", now.status);
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    shutdown.send(true)?;
    tokio::time::timeout(Duration::from_secs(10), handle).await??;
    Ok(settled)
}

/// A full-access automation turn has nobody to answer a question, so even on a driver that can be
/// asked it runs without prompts: the CLI refuses a question instead of waiting on it forever.
#[tokio::test]
async fn an_automation_full_access_turn_runs_without_prompts() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, _) = w.fire(&automation, 0).await?;
    let probe = Arc::new(Probe {
        prompts: true,
        ..Probe::default()
    });
    run_turn(&w, &probe, &turn).await?;
    let requests = probe.requests.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
    ensure!(requests.len() == 1, "one run: {requests:?}");
    ensure!(
        !requests[0].permission_prompts,
        "an automation full-access turn must not prompt"
    );
    Ok(())
}

/// The commands an automation allows travel with its turn into the run request, and a driver that
/// cannot take them refuses the run rather than run it blocked.
#[tokio::test]
async fn an_automation_turns_allowed_commands_reach_the_run_request() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let mut draft = automation.draft.clone();
    draft.allowed_commands = vec!["pnpm run social:x-post *".to_owned()];
    w.store
        .update_automation(automation.id, draft, UnixMillis(NOW))
        .await?;
    let (turn, _) = w.fire(&automation, 0).await?;
    let probe = Arc::new(Probe {
        allowed: true,
        ..Probe::default()
    });
    run_turn(&w, &probe, &turn).await?;
    {
        let requests = probe.requests.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        ensure!(requests.len() == 1, "one run: {requests:?}");
        assert_eq!(requests[0].allowed_commands, ["pnpm run social:x-post *"]);
    }

    let (second, _) = w.fire(&automation, 1).await?;
    let blind = Arc::new(Probe::default());
    let settled = run_turn(&w, &blind, &second).await?;
    assert_eq!(settled.status, TurnStatus::Failed);
    assert!(
        settled
            .outcome
            .as_deref()
            .is_some_and(|o| o.contains("cannot allow shell commands")),
        "{:?}",
        settled.outcome
    );
    ensure!(
        blind
            .requests
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .is_empty(),
        "the agent must not run"
    );
    Ok(())
}

#[tokio::test]
async fn the_runner_creates_the_worktree_and_runs_the_agent_in_it() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, _) = w.fire(&automation, 0).await?;
    let probe = Arc::new(Probe::default());
    // The probe ends without a result, so the turn fails; what matters is where it ran.
    run_turn(&w, &probe, &turn).await?;

    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    let [target] = turn.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", turn.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    let requests = probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].cwd.as_deref(), Some(Path::new(&checkout.path)));
    Ok(())
}

#[tokio::test]
async fn an_invalid_branch_fails_the_turn_with_a_clear_message() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, mut request) = w.fire(&automation, 0).await?;
    request.branch = "bad..name".to_owned();
    sqlx_set_worktree(&w, &turn, &request).await?;

    let probe = Arc::new(Probe::default());
    let settled = run_turn(&w, &probe, &turn).await?;
    assert_eq!(settled.status, TurnStatus::Failed);
    let outcome = settled.outcome.unwrap_or_default();
    assert!(
        outcome.contains("\"bad..name\" is not a valid branch name"),
        "{outcome}"
    );
    assert!(
        probe
            .requests
            .lock()
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .is_empty()
    );
    assert!(!w.root.exists() || std::fs::read_dir(&w.root)?.next().is_none());
    Ok(())
}

async fn sqlx_set_worktree(
    w: &World,
    turn: &ChatTurn,
    request: &WorktreeRequest,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE chat_turns SET worktree = ?2 WHERE id = ?1")
        .bind(turn.id.to_string())
        .bind(serde_json::to_string(request)?)
        .execute(w.store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn cleanup_keeps_the_newest_dirty_and_unpushed_worktrees() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let mut made = Vec::new();
    for minute in 1..=5 {
        let (turn, request) = w.fire(&automation, minute).await?;
        let checkout = w.make_worktree(&turn, &request).await?;
        // Settle the run so its worktree is not "in use".
        w.store.start_chat_turn(turn.id).await?;
        w.store
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
            .await?;
        w.act_on_settles().await?;
        made.push(checkout);
    }
    let [clean, dirty, unpushed, pushed, newest] = made.as_slice() else {
        anyhow::bail!("five worktrees expected");
    };
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;
    let pushed_branch = pushed.branch.clone().context("branch")?;
    commit(Path::new(&pushed.path), "p.txt", "published")?;
    git(
        Path::new(&pushed.path),
        &["push", "-q", "origin", &pushed_branch],
    )?;

    let policy = KeepPolicy {
        keep: 1,
        keep_days: None,
        now: UnixMillis(NOW + 3_600_000),
    };
    let removed = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    let mut gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    gone.sort();
    let mut expected = vec![clean.id, pushed.id];
    expected.sort();
    assert_eq!(gone, expected);

    for checkout in [clean, pushed] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(w.store.get_checkout(checkout.id).await?.is_none());
    }
    // Nothing was committed on the clean one: its branch goes. The pushed one has commits main
    // lacks, so its branch stays even though its worktree is gone.
    let clean_branch = clean.branch.clone().context("branch")?;
    assert!(git(&w.primary, &["branch", "--list", &clean_branch])?.is_empty());
    assert!(!git(&w.primary, &["branch", "--list", &pushed_branch])?.is_empty());
    for checkout in [dirty, unpushed, newest] {
        assert!(Path::new(&checkout.path).is_dir());
        assert!(w.store.get_checkout(checkout.id).await?.is_some());
    }
    Ok(())
}

/// A settled run's worktree, `minute` minutes after `NOW`.
async fn settled(
    w: &World,
    automation: &Automation,
    minute: i64,
) -> anyhow::Result<ot_store::domain::Checkout> {
    let (turn, request) = w.fire(automation, minute).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    w.act_on_settles().await?;
    Ok(checkout)
}

/// A worktree from before plan 73054dd5 is on a `schedule/...` branch: it is still listed, and the
/// cleanup removes it with its branch.
#[tokio::test]
async fn a_worktree_on_an_old_schedule_branch_is_still_listed_and_cleaned_up() -> anyhow::Result<()>
{
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, mut request) = w.fire(&automation, 1).await?;
    request.branch = "schedule/nightly-triage/20261201-1201".to_owned();
    let old = w.make_worktree(&turn, &request).await?;
    assert_eq!(old.branch.as_deref(), Some(request.branch.as_str()));
    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    w.act_on_settles().await?;
    let new = settled(&w, &automation, 2).await?;

    let listed = automation_worktrees::list(&w.store, &w.git, Some(automation.id)).await?;
    let listed: Vec<CheckoutId> = listed.iter().map(|x| x.checkout_id).collect();
    assert_eq!(listed, [new.id, old.id]);

    let policy = KeepPolicy {
        keep: 1,
        keep_days: None,
        now: UnixMillis(NOW + 3_600_000),
    };
    let removed = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    let gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    assert_eq!(gone, [old.id]);
    assert!(!Path::new(&old.path).exists());
    assert!(!branch_exists(&w, &request.branch)?);
    assert!(Path::new(&new.path).is_dir());
    Ok(())
}

fn branch_exists(w: &World, branch: &str) -> anyhow::Result<bool> {
    Ok(!git(&w.primary, &["branch", "--list", branch])?.is_empty())
}

async fn set_run_time(
    w: &World,
    checkout: &ot_store::domain::Checkout,
    at: i64,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE automation_runs SET started_at = ?2 WHERE checkout_id = ?1")
        .bind(checkout.id.to_string())
        .bind(at)
        .execute(w.store.pool())
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_age_limit_removes_old_clean_worktrees_within_the_count_but_never_dirty_ones()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let old_clean = settled(&w, &automation, 1).await?;
    let old_dirty = settled(&w, &automation, 2).await?;
    let young = settled(&w, &automation, 3).await?;
    let day = 24 * 3_600_000;
    set_run_time(&w, &old_clean, NOW - 40 * day).await?;
    set_run_time(&w, &old_dirty, NOW - 41 * day).await?;
    set_run_time(&w, &young, NOW - day).await?;
    std::fs::write(Path::new(&old_dirty.path).join("scratch.txt"), "wip")?;

    // Plenty of room by count, but 30 days is the limit.
    let policy = KeepPolicy {
        keep: 10,
        keep_days: Some(30),
        now: UnixMillis(NOW),
    };
    let removed = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    let gone: Vec<CheckoutId> = removed.iter().map(|r| r.checkout_id).collect();
    assert_eq!(gone, vec![old_clean.id]);
    assert!(
        Path::new(&old_dirty.path).is_dir(),
        "dirty stays however old"
    );
    assert!(Path::new(&young.path).is_dir());

    // No age limit: nothing more goes by count.
    let policy = KeepPolicy {
        keep: 10,
        keep_days: None,
        now: UnixMillis(NOW),
    };
    assert!(
        cleanup_automation(&w.store, &w.git, automation.id, policy)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
async fn listing_reports_state_size_and_the_run_of_each_worktree() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let clean = settled(&w, &automation, 1).await?;
    let dirty = settled(&w, &automation, 2).await?;
    let unpushed = settled(&w, &automation, 3).await?;
    let missing = settled(&w, &automation, 4).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;
    std::fs::remove_dir_all(&missing.path)?;

    let listed = automation_worktrees::list(&w.store, &w.git, Some(automation.id)).await?;
    let state = |id: CheckoutId| listed.iter().find(|x| x.checkout_id == id);
    use ot_api::AutomationWorktreeState as S;
    assert_eq!(listed.len(), 4);
    assert_eq!(state(clean.id).map(|x| x.state), Some(S::Clean));
    let dirty_row = state(dirty.id).context("dirty")?;
    assert!(dirty_row.dirty && !dirty_row.unpushed && dirty_row.state == S::Dirty);
    let unpushed_row = state(unpushed.id).context("unpushed")?;
    assert!(!unpushed_row.dirty && unpushed_row.unpushed && unpushed_row.state == S::Unpushed);
    assert_eq!(state(missing.id).map(|x| x.state), Some(S::Missing));
    assert_eq!(
        state(clean.id).and_then(|x| x.automation_name.as_deref()),
        Some("Nightly triage")
    );
    let summary = ot_api::summarize_automation_worktrees(&listed, &[]);
    assert_eq!((summary.total, summary.dirty, summary.unpushed), (4, 1, 1));

    let sizes = automation_worktrees::sizes(&w.store, &[clean.id, missing.id]).await?;
    assert_eq!(sizes.len(), 2);
    assert!(sizes[0].bytes.is_some_and(|b| b > 0) && !sizes[0].capped);
    assert_eq!(sizes[1].bytes, None, "a folder that is gone has no size");
    Ok(())
}

#[tokio::test]
async fn removing_needs_force_for_work_that_exists_nowhere_else() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let dirty = settled(&w, &automation, 1).await?;
    let unpushed = settled(&w, &automation, 2).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;

    let report =
        automation_worktrees::remove(&w.store, &w.git, &[dirty.id, unpushed.id], false).await?;
    assert!(report.removed.is_empty());
    assert_eq!(report.kept.len(), 2);
    assert!(
        report.kept[0].reason.contains("uncommitted"),
        "{:?}",
        report.kept
    );
    assert!(
        report.kept[1].reason.contains("not pushed"),
        "{:?}",
        report.kept
    );
    assert!(Path::new(&dirty.path).is_dir() && Path::new(&unpushed.path).is_dir());

    // Confirmed, one at a time: the folder goes, but the branch holding unpushed commits stays.
    let report = automation_worktrees::remove(&w.store, &w.git, &[unpushed.id], true).await?;
    assert_eq!(report.removed.len(), 1);
    assert!(!report.removed[0].branch_deleted);
    assert!(!Path::new(&unpushed.path).exists());
    assert!(branch_exists(
        &w,
        unpushed.branch.as_deref().context("branch")?
    )?);

    let report = automation_worktrees::remove(&w.store, &w.git, &[dirty.id], true).await?;
    assert_eq!(report.removed.len(), 1);
    assert!(
        report.removed[0].branch_deleted,
        "nothing committed beyond its base"
    );
    assert!(!Path::new(&dirty.path).exists());
    assert!(w.store.get_checkout(dirty.id).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn remove_clean_leaves_everything_that_needs_a_confirm() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let clean = settled(&w, &automation, 1).await?;
    let dirty = settled(&w, &automation, 2).await?;
    let unpushed = settled(&w, &automation, 3).await?;
    let other = settled(&w, &automation, 4).await?;
    std::fs::write(Path::new(&dirty.path).join("scratch.txt"), "wip")?;
    commit(Path::new(&unpushed.path), "u.txt", "local only")?;

    let report = automation_worktrees::remove_clean(&w.store, &w.git, Some(automation.id)).await?;
    let mut gone: Vec<CheckoutId> = report.removed.iter().map(|r| r.checkout_id).collect();
    gone.sort();
    let mut expected = vec![clean.id, other.id];
    expected.sort();
    assert_eq!(gone, expected);
    assert!(report.kept.is_empty(), "dirty ones are not even tried");
    assert!(Path::new(&dirty.path).is_dir() && Path::new(&unpushed.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_running_worktree_is_never_removed_even_with_force() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, request) = w.fire(&automation, 1).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    w.store.start_chat_turn(turn.id).await?;
    let report = automation_worktrees::remove(&w.store, &w.git, &[checkout.id], true).await?;
    assert!(report.removed.is_empty());
    assert!(report.kept[0].reason.contains("run is working"));
    assert!(Path::new(&checkout.path).is_dir());
    Ok(())
}

#[tokio::test]
async fn a_worktree_with_a_settle_script_to_finish_is_never_removed_even_with_force()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let (turn, request) = w.fire(&automation, 1).await?;
    let checkout = w.make_worktree(&turn, &request).await?;
    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    // With nothing to report, that settled the thread too.
    let report = automation_worktrees::remove(&w.store, &w.git, &[checkout.id], true).await?;
    assert!(report.removed.is_empty());
    assert!(report.kept[0].reason.contains("when a thread settles"));
    // Acted on, with nothing to run there.
    w.act_on_settles().await?;
    let report = automation_worktrees::remove(&w.store, &w.git, &[checkout.id], true).await?;
    assert_eq!(report.removed.len(), 1);
    Ok(())
}

#[tokio::test]
async fn pruning_deletes_only_merged_or_empty_branches_and_never_pushed_unmerged_ones()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    // Four leftover branches whose worktrees are long gone, two of them from before automations had
    // their name.
    git(&w.primary, &["branch", "schedule/empty/20261201-0900"])?;
    git(&w.primary, &["branch", "automation/merged/20261201-0900"])?;
    git(&w.primary, &["branch", "automation/pushed/20261201-0900"])?;
    git(&w.primary, &["branch", "schedule/local/20261201-0900"])?;
    // An unrelated branch is never looked at.
    git(&w.primary, &["branch", "feature/mine"])?;

    for (branch, file, push) in [
        ("automation/merged/20261201-0900", "m.txt", false),
        ("automation/pushed/20261201-0900", "p.txt", true),
        ("schedule/local/20261201-0900", "l.txt", false),
    ] {
        let dir = w.dir.path().join(format!("tmp-{file}"));
        git(
            &w.primary,
            &[
                "worktree",
                "add",
                "-q",
                dir.to_str().context("path")?,
                branch,
            ],
        )?;
        commit(&dir, file, "work")?;
        if push {
            git(&dir, &["push", "-q", "origin", branch])?;
        }
        git(
            &w.primary,
            &[
                "worktree",
                "remove",
                "--force",
                dir.to_str().context("path")?,
            ],
        )?;
    }
    // Merge one branch into main and publish main.
    git(
        &w.primary,
        &[
            "merge",
            "-q",
            "--no-edit",
            "automation/merged/20261201-0900",
        ],
    )?;
    git(&w.primary, &["push", "-q", "origin", "main"])?;

    let report = automation_worktrees::prune_branches(&w.store, &w.git).await?;
    let deleted: Vec<&str> = report
        .iter()
        .filter(|b| b.deleted)
        .map(|b| b.branch.as_str())
        .collect();
    let mut deleted = deleted;
    deleted.sort_unstable();
    assert_eq!(
        deleted,
        [
            "automation/merged/20261201-0900",
            "schedule/empty/20261201-0900"
        ]
    );
    assert!(
        branch_exists(&w, "automation/pushed/20261201-0900")?,
        "pushed and unmerged"
    );
    assert!(
        branch_exists(&w, "schedule/local/20261201-0900")?,
        "never pushed but has commits"
    );
    assert!(branch_exists(&w, "feature/mine")?);
    let kept: Vec<_> = report.iter().filter(|b| !b.deleted).collect();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().any(|b| b.reason.contains("pushed commits")));
    assert!(kept.iter().any(|b| b.reason.contains("never pushed")));
    Ok(())
}

#[tokio::test]
async fn pruning_leaves_the_branch_of_a_worktree_that_still_exists() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let automation = w.automation(None).await?;
    let checkout = settled(&w, &automation, 1).await?;
    let report = automation_worktrees::prune_branches(&w.store, &w.git).await?;
    assert!(report.is_empty());
    assert!(branch_exists(
        &w,
        checkout.branch.as_deref().context("branch")?
    )?);
    Ok(())
}

/// A chat started in a new worktree (plan 01a2344c, not an automation) gets it when its first turn
/// starts, and keeps it as its working directory for every later turn.
#[tokio::test]
async fn a_chat_started_in_a_new_worktree_works_there() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "Fix the flaky test".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let request = WorktreeRequest {
        repository_id: w.repository,
        base: None,
        branch: "chat/flaky".to_owned(),
        additional_repositories: Vec::new(),
        prepared: None,
    };
    let turn = w
        .store
        .send_chat_turn_in_worktree(
            ot_store::domain::NewChatTurn {
                chat_id: chat.id,
                prompt: "fix it".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            },
            &request,
        )
        .await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &turn).await?;

    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    let [target] = chat.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", chat.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    assert_eq!(checkout.branch.as_deref(), Some("chat/flaky"));
    let requests = probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].cwd.as_deref(), Some(Path::new(&checkout.path)));
    Ok(())
}

/// Submodules, Start from remote and Sparse checkout hold for a thread's worktree as they do for a
/// loop run's (OT plan 01a2bf4f, decision 12), per repository.
#[tokio::test]
async fn a_threads_worktree_follows_the_creation_settings() -> anyhow::Result<()> {
    let mut w = World::new(true).await?;
    let base = ot_platform::files::canonicalize(w.dir.path())?;
    // The submodule is a local path, which git clones from only when told to.
    let program = base.join("git-test");
    std::fs::write(
        &program,
        "#!/bin/sh\nGIT_ALLOW_PROTOCOL=file exec git \"$@\"\n",
    )?;
    ot_platform::files::set_mode(&program, 0o755)?;
    w.git = Git::new(&program);
    let leaf = base.join("leaf");
    std::fs::create_dir_all(&leaf)?;
    git(&leaf, &["init", "-q", "-b", "main"])?;
    commit(&leaf, "leaf.txt", "leaf")?;
    let leaf = leaf.to_str().context("path")?;
    let allow = "protocol.file.allow=always";
    git(
        &w.primary,
        &["-c", allow, "submodule", "add", "-q", leaf, "leaf"],
    )?;
    commit(&w.primary, ".sparse", "/a.txt\n/leaf\n")?;
    git(&w.primary, &["push", "-q", "origin", "main"])?;
    // Only the local branch has this one.
    commit(&w.primary, "local.txt", "local")?;

    let set = async |patch| {
        w.store
            .set_worktree_settings(SettingsScope::Repository(w.repository), patch)
            .await
    };
    let make = async |branch: &str| {
        let request = set_request(w.repository, &[], branch);
        let turn = w.chat_turn(&request).await?;
        let made = w.make_set(&turn, &request).await?;
        let path = PathBuf::from(&made.checkouts[0].path);
        ensure!(git(&path, &["status", "--porcelain"])?.is_empty());
        let notices: Vec<String> = made.notices.into_iter().map(|n| n.text).collect();
        anyhow::Ok((path, notices))
    };

    let (path, notices) = make("chat/defaults").await?;
    assert_eq!(notices, Vec::<String>::new());
    assert!(!path.join("leaf/leaf.txt").exists() && !path.join("local.txt").exists());

    set(WorktreeSettingsPatch {
        submodules: Patch::Set(ot_store::domain::Submodules::Top),
        start_from_remote: Patch::Set(false),
        ..WorktreeSettingsPatch::default()
    })
    .await?;
    let (path, _) = make("chat/local").await?;
    assert!(path.join("leaf/leaf.txt").is_file() && path.join("local.txt").is_file());

    set(WorktreeSettingsPatch {
        sparse_patterns_path: Patch::Set("./.sparse".to_owned()),
        ..WorktreeSettingsPatch::default()
    })
    .await?;
    let (path, notices) = make("chat/sparse").await?;
    assert_eq!(notices, Vec::<String>::new());
    assert!(path.join("a.txt").is_file() && path.join("leaf/leaf.txt").is_file());
    assert!(!path.join("local.txt").exists() && !path.join(".sparse").exists());
    assert!(w.primary.join("local.txt").is_file());
    assert!(git(&w.primary, &["status", "--porcelain"])?.is_empty());

    set(WorktreeSettingsPatch {
        sparse_patterns_path: Patch::Set("gone".to_owned()),
        ..WorktreeSettingsPatch::default()
    })
    .await?;
    let (path, notices) = make("chat/full").await?;
    assert!(path.join("local.txt").is_file());
    let [notice] = notices.as_slice() else {
        anyhow::bail!("expected one notice, got {notices:?}");
    };
    assert!(
        notice.starts_with("apex: ") && notice.contains("the pattern file gone is not in"),
        "{notice}"
    );
    Ok(())
}

/// `fast_clone` fills a thread's worktree from the repository's cache, and only while it is on.
#[tokio::test]
async fn a_threads_worktree_is_cloned_when_the_setting_is_on() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let caches = w.primary.with_file_name("caches");
    let git_with = ot_git::Git::new("git").with_worktree_caches(Some(caches.clone()));
    let mut held = Vec::new();
    for (branch, on) in [("chat/plain", false), ("chat/cloned", true)] {
        w.store
            .set_worktree_settings(
                SettingsScope::Repository(w.repository),
                WorktreeSettingsPatch {
                    fast_clone: Patch::Set(on),
                    ..WorktreeSettingsPatch::default()
                },
            )
            .await?;
        let request = set_request(w.repository, &[], branch);
        let turn = w.chat_turn(&request).await?;
        let made = create_turn_worktrees(
            &w.store,
            &git_with,
            &w.root,
            &w.defaults(),
            turn.id,
            &request,
            &CancellationToken::new(),
        )
        .await?;
        let path = PathBuf::from(&made.checkouts[0].path);
        assert!(git(&path, &["status", "--porcelain", "--ignored"])?.is_empty());
        assert_eq!(caches.is_dir(), on && cfg!(target_os = "macos"), "{branch}");
        held.push(git(&path, &["ls-files", "-s"])?);
    }
    assert_eq!(held[0], held[1]);
    Ok(())
}

/// Start a chat asking to fix a flaky test in a new worktree, with the repository's worktree
/// settings `patch` and a text model that answers `answer`. `typed` is a branch the user named;
/// without one the request carries the thread's static name, as the service gives it. Returns the
/// branch it got, the chat's id prefix and the system prompt of each branch name asked for.
async fn named_thread(
    w: &World,
    patch: WorktreeSettingsPatch,
    answer: &str,
    typed: Option<&str>,
) -> anyhow::Result<(String, String, Vec<String>)> {
    w.store
        .set_worktree_settings(SettingsScope::Repository(w.repository), patch)
        .await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "New thread".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let resolved = w
        .store
        .resolve_worktree_settings(
            Some(w.repository),
            ot_store::domain::ProjectWorktreeDefaults::default(),
            &w.defaults(),
        )
        .await?;
    let request = WorktreeRequest {
        repository_id: w.repository,
        base: None,
        branch: typed.map_or_else(|| resolved.thread_branch(chat.id), str::to_owned),
        additional_repositories: Vec::new(),
        prepared: None,
    };
    let turn = w
        .store
        .send_chat_turn_in_worktree(
            ot_store::domain::NewChatTurn {
                chat_id: chat.id,
                prompt: "fix the flaky test".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            },
            &request,
        )
        .await?;
    let probe = Arc::new(Probe::default());
    let fake = Arc::new(FakeGenerator::new([
        Ok(answer.to_owned()),
        Ok("Flaky test".to_owned()),
    ]));
    run_turn_with(w, &probe, &turn, TextGen::new(fake.clone())).await?;
    let asked = fake
        .prompts()
        .into_iter()
        .filter(|p| p.kind == TextKind::BranchName)
        .map(|p| p.system)
        .collect();
    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    let [target] = chat.targets.as_slice() else {
        anyhow::bail!("expected one target, got {:?}", chat.targets);
    };
    let checkout = w.store.get_checkout(*target).await?.context("checkout")?;
    let id8 = chat.id.to_string()[..8].to_owned();
    Ok((checkout.branch.context("no branch")?, id8, asked))
}

fn naming(mode: BranchNaming) -> WorktreeSettingsPatch {
    WorktreeSettingsPatch {
        branch_naming: Patch::Set(mode),
        branch_instructions: Patch::Set("start with matt/".to_owned()),
        ..WorktreeSettingsPatch::default()
    }
}

/// A new worktree on the thread's static branch name is named for the prompt as the repository's
/// branch naming asks (OT plans f2995bf7, 01a2bf4f); `staticPrefix` never asks the model.
#[tokio::test]
async fn a_default_chat_branch_is_named_for_the_prompt() -> anyhow::Result<()> {
    for mode in BranchNaming::ALL {
        let w = World::new(true).await?;
        let (branch, id8, asked) = named_thread(&w, naming(mode), "fix/Flaky Test", None).await?;
        let expected = match mode {
            BranchNaming::Generated => format!("chat/flaky-test-{id8}"),
            BranchNaming::Semantic => format!("fix/flaky-test-{id8}"),
            BranchNaming::Custom => "fix/flaky-test".to_owned(),
            BranchNaming::StaticPrefix => format!("chat/{id8}"),
        };
        assert_eq!(branch, expected);
        assert_eq!(asked.len(), usize::from(mode != BranchNaming::StaticPrefix));
        assert_eq!(
            asked
                .iter()
                .any(|system| system.ends_with("start with matt/")),
            mode == BranchNaming::Custom,
            "the instructions reach the model for custom names only"
        );
    }
    Ok(())
}

/// A reply that is no name, or one git could not make beside the branches there are, leaves the
/// static name.
#[tokio::test]
async fn an_unusable_branch_name_falls_back_to_the_static_one() -> anyhow::Result<()> {
    for (mode, answer) in [
        (BranchNaming::Semantic, "bugfix/flaky test"),
        (BranchNaming::Semantic, "test/flaky"),
        (BranchNaming::Custom, "  "),
        (BranchNaming::Custom, "test/flaky"),
        (BranchNaming::Custom, "feature"),
    ] {
        let w = World::new(true).await?;
        // `test/...` cannot exist beside `test`, nor `feature` beside `feature/...`.
        git(&w.primary, &["branch", "test"])?;
        git(&w.primary, &["branch", "feature/old"])?;
        let (branch, id8, asked) = named_thread(&w, naming(mode), answer, None).await?;
        assert_eq!(branch, format!("chat/{id8}"), "{mode:?} {answer:?}");
        assert_eq!(asked.len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_custom_name_that_is_taken_is_numbered() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    git(&w.primary, &["branch", "fix/flaky"])?;
    let (branch, ..) = named_thread(&w, naming(BranchNaming::Custom), "fix/flaky", None).await?;
    assert_eq!(branch, "fix/flaky-2");
    Ok(())
}

/// A branch prefix the user set is a thread's too, generated or static.
#[tokio::test]
async fn a_set_branch_prefix_names_a_threads_branch() -> anyhow::Result<()> {
    for (mode, prefix, expected) in [
        (BranchNaming::Generated, "team", "team/flaky-test-{id}"),
        (BranchNaming::StaticPrefix, "team", "team/{id}"),
        (BranchNaming::Generated, "", "flaky-test-{id}"),
        (BranchNaming::StaticPrefix, "", "chat-{id}"),
    ] {
        let w = World::new(true).await?;
        let patch = WorktreeSettingsPatch {
            branch_prefix: Patch::Set(prefix.to_owned()),
            ..naming(mode)
        };
        let (branch, id8, _) = named_thread(&w, patch, "flaky test", None).await?;
        assert_eq!(branch, expected.replace("{id}", &id8));
    }
    Ok(())
}

#[tokio::test]
async fn a_branch_the_user_typed_is_never_renamed() -> anyhow::Result<()> {
    for mode in BranchNaming::ALL {
        let w = World::new(true).await?;
        let (branch, _, asked) =
            named_thread(&w, naming(mode), "fix/other", Some("chat/mine")).await?;
        assert_eq!(branch, "chat/mine");
        assert!(asked.is_empty(), "{mode:?}");
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Several repositories on one thread branch (OT plan a2a61f62, decisions 7, 8 and 10).
// ---------------------------------------------------------------------------------------------

impl World {
    /// Another repository with a clone of a bare origin as its primary checkout, under the same
    /// temporary folder. Returns its id and primary path.
    async fn add_repo(&self, name: &str) -> anyhow::Result<(RepositoryId, PathBuf)> {
        let base = ot_platform::files::canonicalize(self.dir.path())?;
        let primary = base.join(name);
        std::fs::create_dir_all(&primary)?;
        git(&primary, &["init", "-q", "-b", "main"])?;
        commit(&primary, "a.txt", "first")?;
        let origin = base.join(format!("{name}-origin.git"));
        std::fs::create_dir_all(&origin)?;
        git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
        git(
            &primary,
            &["remote", "add", "origin", origin.to_str().context("path")?],
        )?;
        git(&primary, &["push", "-q", "-u", "origin", "main"])?;
        self.register_primary(name, &primary)
            .await
            .map(|id| (id, primary))
    }

    async fn register_primary(&self, name: &str, primary: &Path) -> anyhow::Result<RepositoryId> {
        let repository = self
            .store
            .register_repository(NewRepository {
                id: None,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        self.store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        Ok(repository.id)
    }

    fn defaults(&self) -> WorktreeSettings {
        WorktreeSettings::built_in(self.root.to_string_lossy())
    }

    /// A chat with a first turn that carries `request`.
    async fn chat_turn(&self, request: &WorktreeRequest) -> anyhow::Result<ChatTurn> {
        let chat = self
            .store
            .create_chat(ot_store::domain::NewChat {
                id: None,
                title: "Cross-repo change".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?;
        Ok(self
            .store
            .send_chat_turn_in_worktree(
                ot_store::domain::NewChatTurn {
                    chat_id: chat.id,
                    prompt: "do it".to_owned(),
                    model: None,
                    effort: None,
                    access: ChatAccess::Supervised,
                    targets: Vec::new(),
                    enqueue: false,
                    subject: None,
                    attachments: Vec::new(),
                },
                request,
            )
            .await?)
    }

    async fn make_set(
        &self,
        turn: &ChatTurn,
        request: &WorktreeRequest,
    ) -> Result<ot_chat::worktrees::ThreadWorktrees, ot_chat::worktrees::WorktreeError> {
        create_turn_worktrees(
            &self.store,
            &self.git,
            &self.root,
            &self.defaults(),
            turn.id,
            request,
            &CancellationToken::new(),
        )
        .await
    }
}

fn set_request(first: RepositoryId, more: &[RepositoryId], branch: &str) -> WorktreeRequest {
    WorktreeRequest {
        repository_id: first,
        base: None,
        branch: branch.to_owned(),
        additional_repositories: more
            .iter()
            .map(|id| ot_store::domain::WorktreeRepository {
                repository_id: *id,
                base: None,
            })
            .collect(),
        prepared: None,
    }
}

fn branches(dir: &Path) -> anyhow::Result<Vec<String>> {
    Ok(git(dir, &["branch", "--format=%(refname:short)"])?
        .lines()
        .map(str::to_owned)
        .collect())
}

#[tokio::test]
async fn three_repositories_get_three_worktrees_in_one_thread_folder() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let (c, _) = w.add_repo("web").await?;
    let request = set_request(w.repository, &[b, c], "chat/cross");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;

    assert_eq!(made.branch, "chat/cross");
    let folder = made.thread_folder.clone().context("thread folder")?;
    assert_eq!(folder, w.root.join("chat-cross"));
    let paths: Vec<PathBuf> = made
        .checkouts
        .iter()
        .map(|c| PathBuf::from(&c.path))
        .collect();
    assert_eq!(
        paths,
        vec![
            folder.join("apex"),
            folder.join("billing"),
            folder.join("web")
        ]
    );
    for checkout in &made.checkouts {
        assert_eq!(checkout.kind, CheckoutKind::Worktree);
        assert!(checkout.managed);
        assert_eq!(checkout.branch.as_deref(), Some("chat/cross"));
        assert_eq!(
            git(Path::new(&checkout.path), &["branch", "--show-current"])?,
            "chat/cross"
        );
    }
    assert!(branches(&b_primary)?.contains(&"chat/cross".to_owned()));

    // Targets in selection order on the turn and the chat, and the thread folder on the chat.
    let ids: Vec<CheckoutId> = made.checkouts.iter().map(|c| c.id).collect();
    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    assert_eq!(turn.targets, ids);
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    assert_eq!(chat.targets, ids);
    assert_eq!(
        chat.thread_folder.as_deref(),
        Some(folder.to_string_lossy().as_ref())
    );
    Ok(())
}

#[tokio::test]
async fn a_branch_taken_in_one_repository_moves_the_whole_set_to_the_same_suffix()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let (c, c_primary) = w.add_repo("web").await?;
    // Taken in B only, and `-2` taken in C: the set lands on `-3` everywhere.
    git(&b_primary, &["branch", "chat/cross"])?;
    git(&c_primary, &["branch", "chat/cross-2"])?;
    let request = set_request(w.repository, &[b, c], "chat/cross");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;

    assert_eq!(made.branch, "chat/cross-3");
    for checkout in &made.checkouts {
        assert_eq!(checkout.branch.as_deref(), Some("chat/cross-3"));
    }
    assert_eq!(made.thread_folder, Some(w.root.join("chat-cross-3")));
    // The repositories that had neither name gained only the new one.
    assert_eq!(
        branches(&w.primary)?,
        vec!["chat/cross-3".to_owned(), "main".to_owned()]
    );
    Ok(())
}

#[tokio::test]
async fn a_failure_in_the_third_repository_leaves_nothing_behind() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let (c, c_primary) = w.add_repo("web").await?;
    let mut request = set_request(w.repository, &[b, c], "chat/cross");
    request.additional_repositories[1].base = Some("no-such-ref".to_owned());
    let turn = w.chat_turn(&request).await?;
    let err = w
        .make_set(&turn, &request)
        .await
        .err()
        .context("must fail")?;
    assert!(err.to_string().starts_with("web: "), "{err}");

    for primary in [&w.primary, &b_primary, &c_primary] {
        assert_eq!(branches(primary)?, vec!["main".to_owned()]);
        assert_eq!(git(primary, &["worktree", "list"])?.lines().count(), 1);
    }
    let checkouts = w.store.list_checkouts(None).await?;
    assert!(
        checkouts.iter().all(|c| c.kind == CheckoutKind::Primary),
        "{checkouts:?}"
    );
    assert!(!w.root.join("chat-cross").exists());
    let chat = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    assert!(chat.targets.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_parent_covers_its_submodule_and_a_lone_submodule_gets_its_own_worktree()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    // `libs/shared` is a submodule of apex, and a repository of its own.
    let base = ot_platform::files::canonicalize(w.dir.path())?;
    let shared_origin = base.join("shared-origin");
    std::fs::create_dir_all(&shared_origin)?;
    git(&shared_origin, &["init", "-q", "-b", "main"])?;
    commit(&shared_origin, "s.txt", "shared")?;
    git(
        &w.primary,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            shared_origin.to_str().context("path")?,
            "libs/shared",
        ],
    )?;
    git(&w.primary, &["commit", "-q", "-m", "add the submodule"])?;
    let shared = w
        .register_primary("shared", &w.primary.join("libs/shared"))
        .await?;
    let (other, _) = w.add_repo("web").await?;

    let request = set_request(w.repository, &[shared, other], "chat/mono");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;
    // The submodule is dropped: apex and web remain, in a thread folder.
    assert_eq!(made.checkouts.len(), 2);
    assert_eq!(
        made.checkouts
            .iter()
            .map(|c| c.repository_id)
            .collect::<Vec<_>>(),
        vec![w.repository, other]
    );

    // Parent plus submodule alone is one worktree in today's single-repository layout.
    let request = set_request(w.repository, &[shared], "chat/just-apex");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;
    assert_eq!(made.checkouts.len(), 1);
    assert!(made.thread_folder.is_none());

    // The submodule without its parent keeps its own worktree.
    let request = set_request(shared, &[other], "chat/alone");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;
    assert_eq!(
        made.checkouts
            .iter()
            .map(|c| c.repository_id)
            .collect::<Vec<_>>(),
        vec![shared, other]
    );
    Ok(())
}

#[tokio::test]
async fn one_repository_keeps_todays_layout() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let request = set_request(w.repository, &[], "chat/flaky");
    let turn = w.chat_turn(&request).await?;
    let made = w.make_set(&turn, &request).await?;
    assert!(made.thread_folder.is_none());
    let [one] = made.checkouts.as_slice() else {
        anyhow::bail!("one worktree expected");
    };
    // `<root>/<repo>-<branch slug>`, as before multi-repository threads.
    assert_eq!(PathBuf::from(&one.path), w.root.join("apex-chat-flaky"));
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    assert_eq!(chat.targets, vec![one.id]);
    assert_eq!(chat.thread_folder, None);
    Ok(())
}

#[tokio::test]
async fn the_runner_works_in_the_thread_folder_with_every_worktree_as_an_extra_directory()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let request = set_request(w.repository, &[b], "chat/cross");
    let turn = w.chat_turn(&request).await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &turn).await?;

    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    let folder = PathBuf::from(chat.thread_folder.clone().context("thread folder")?);
    let mut paths = Vec::new();
    for id in &chat.targets {
        paths.push(PathBuf::from(
            w.store.get_checkout(*id).await?.context("checkout")?.path,
        ));
    }
    let requests = probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].cwd.as_deref(), Some(folder.as_path()));
    assert_eq!(requests[0].add_dirs, paths);
    Ok(())
}

#[test]
fn without_a_thread_folder_the_first_target_is_the_working_directory() {
    let targets = vec![
        PathBuf::from("/a"),
        PathBuf::from("/b"),
        PathBuf::from("/c"),
    ];
    let (cwd, rest) = ot_chat::working_directories(None, targets.clone());
    assert_eq!(cwd, Some(PathBuf::from("/a")));
    assert_eq!(rest, vec![PathBuf::from("/b"), PathBuf::from("/c")]);
    // A turn pointed outside the folder falls back to the same rule.
    let (cwd, rest) = ot_chat::working_directories(Some("/thread"), targets);
    assert_eq!(cwd, Some(PathBuf::from("/a")));
    assert_eq!(rest.len(), 2);
}

/// A thread's per-run worktrees as one unit: cleanup removes them together, and a dirty one keeps
/// the whole set.
#[tokio::test]
async fn an_automation_turn_with_a_set_is_cleaned_up_as_one_thread() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let automation = w.automation(None).await?;
    let (turn, mut request) = w.fire(&automation, 0).await?;
    request.additional_repositories = vec![ot_store::domain::WorktreeRepository {
        repository_id: b,
        base: None,
    }];
    let made = w.make_set(&turn, &request).await?;
    let [first, second] = made.checkouts.as_slice() else {
        anyhow::bail!("two worktrees expected");
    };
    let folder = made.thread_folder.clone().context("thread folder")?;
    assert!(folder.starts_with(&w.root));
    // The run snapshot names the first; the chat targets both.
    let run = w
        .store
        .automation_run_for_turn(turn.id)
        .await?
        .context("run")?;
    assert_eq!(run.checkout_id, Some(first.id));
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    assert_eq!(chat.targets, vec![first.id, second.id]);
    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    w.act_on_settles().await?;

    // The list shows one entry for the thread.
    let listed = automation_worktrees::list(&w.store, &w.git, Some(automation.id)).await?;
    let [entry] = listed.as_slice() else {
        anyhow::bail!("one entry expected, got {listed:?}");
    };
    assert_eq!(entry.thread_checkout_ids, vec![first.id, second.id]);

    // One dirty worktree keeps the set, reported once.
    std::fs::write(Path::new(&second.path).join("scratch.txt"), "wip")?;
    let report = automation_worktrees::remove(&w.store, &w.git, &[first.id], false).await?;
    assert!(report.removed.is_empty());
    assert_eq!(report.kept.len(), 1);
    assert!(
        report.kept[0].reason.contains("billing"),
        "{:?}",
        report.kept
    );
    for checkout in [first, second] {
        assert!(Path::new(&checkout.path).is_dir());
        assert!(w.store.get_checkout(checkout.id).await?.is_some());
    }

    // Cleaned up, the set goes together, and so does the thread folder.
    std::fs::remove_file(Path::new(&second.path).join("scratch.txt"))?;
    let policy = KeepPolicy {
        keep: 0,
        keep_days: None,
        now: UnixMillis(NOW + 3_600_000),
    };
    let removed = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    assert_eq!(removed.len(), 2);
    for checkout in [first, second] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(w.store.get_checkout(checkout.id).await?.is_none());
    }
    assert!(!folder.exists());
    // Nothing was committed: both branches went with them.
    assert!(
        !branches(&w.primary)?
            .iter()
            .any(|b| b.starts_with("automation/"))
    );
    assert!(
        !branches(&b_primary)?
            .iter()
            .any(|b| b.starts_with("automation/"))
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Repositories added to a running thread (OT plan a2a61f62, decision 11).
// ---------------------------------------------------------------------------------------------

fn recorded(probe: &Arc<Probe>) -> anyhow::Result<Vec<RunRequest>> {
    Ok(probe
        .requests
        .lock()
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .clone())
}

async fn follow_up(
    w: &World,
    chat: ot_store::domain::ChatId,
    prompt: &str,
) -> anyhow::Result<ChatTurn> {
    let targets = w.store.get_chat(chat).await?.context("chat")?.targets;
    Ok(w.store
        .send_chat_turn(ot_store::domain::NewChatTurn {
            chat_id: chat,
            prompt: prompt.to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets,
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?)
}

async fn primary_id(w: &World, repository: RepositoryId) -> anyhow::Result<CheckoutId> {
    w.store
        .list_checkouts(Some(repository))
        .await?
        .into_iter()
        .find(|c| c.kind == CheckoutKind::Primary)
        .map(|c| c.id)
        .context("primary checkout")
}

async fn path_of(w: &World, id: CheckoutId) -> anyhow::Result<PathBuf> {
    Ok(PathBuf::from(
        w.store.get_checkout(id).await?.context("checkout")?.path,
    ))
}

#[tokio::test]
async fn a_thread_folder_chat_gains_a_worktree_on_the_thread_branch_and_is_told_once()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let (c, c_primary) = w.add_repo("web").await?;
    let request = set_request(w.repository, &[b], "chat/cross");
    let first = w.chat_turn(&request).await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &first).await?;
    let chat_id = first.chat_id;
    let folder = PathBuf::from(
        w.store
            .get_chat(chat_id)
            .await?
            .context("chat")?
            .thread_folder
            .context("thread folder")?,
    );

    // Queued, not applied: nothing changes until a turn starts.
    let queued = w
        .store
        .add_chat_pending_repository(chat_id, c, None)
        .await?;
    assert_eq!(queued.pending_repository_ids, vec![c]);
    assert_eq!(queued.targets.len(), 2);
    assert!(!folder.join("web").exists());

    let second = follow_up(&w, chat_id, "go on").await?;
    run_turn(&w, &probe, &second).await?;

    let chat = w.store.get_chat(chat_id).await?.context("chat")?;
    assert!(chat.pending_repository_ids.is_empty());
    assert_eq!(chat.targets.len(), 3);
    let added = chat.targets[2];
    let checkout = w.store.get_checkout(added).await?.context("checkout")?;
    assert_eq!(PathBuf::from(&checkout.path), folder.join("web"));
    assert_eq!(checkout.repository_id, c);
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    assert_eq!(checkout.branch.as_deref(), Some("chat/cross"));
    assert!(branches(&c_primary)?.contains(&"chat/cross".to_owned()));
    // The turn recorded the same targets.
    let turn = w.store.get_chat_turn(second.id).await?.context("turn")?;
    assert_eq!(turn.targets, chat.targets);

    let requests = recorded(&probe)?;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].cwd.as_deref(), Some(folder.as_path()));
    assert!(requests[1].add_dirs.contains(&folder.join("web")));
    let note = format!(
        "Repositories added to this thread: web at {}.",
        folder.join("web").display()
    );
    assert_eq!(requests[1].prompt, format!("{note}\n\ngo on"));
    assert_eq!(requests[0].prompt, "do it");
    // The transcript keeps the prompt as typed.
    assert_eq!(turn.prompt, "go on");

    // Only the first turn after the addition carries the note.
    let third = follow_up(&w, chat_id, "and again").await?;
    run_turn(&w, &probe, &third).await?;
    let requests = recorded(&probe)?;
    assert_eq!(requests[2].prompt, "and again");
    assert!(requests[2].add_dirs.contains(&folder.join("web")));
    Ok(())
}

#[tokio::test]
async fn a_primary_checkout_chat_gains_the_primary_checkout_of_the_new_repository()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let apex = primary_id(&w, w.repository).await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "Primary".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![apex],
        })
        .await?;
    w.store
        .add_chat_pending_repository(chat.id, b, None)
        .await?;
    let turn = follow_up(&w, chat.id, "look").await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &turn).await?;

    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    let billing = primary_id(&w, b).await?;
    assert_eq!(chat.targets, vec![apex, billing]);
    assert_eq!(chat.thread_folder, None);
    assert!(chat.pending_repository_ids.is_empty());
    let requests = recorded(&probe)?;
    assert_eq!(requests[0].cwd.as_deref(), Some(w.primary.as_path()));
    assert_eq!(requests[0].add_dirs, vec![b_primary.clone()]);
    assert!(requests[0].prompt.starts_with(&format!(
        "Repositories added to this thread: billing at {}.",
        b_primary.display()
    )));
    // No worktree was made for it.
    assert!(!w.root.exists() || std::fs::read_dir(&w.root)?.next().is_none());
    Ok(())
}

#[tokio::test]
async fn a_single_repository_worktree_chat_gets_a_sibling_and_keeps_its_working_directory()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let first = w
        .chat_turn(&set_request(w.repository, &[], "chat/solo"))
        .await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &first).await?;
    let chat = w.store.get_chat(first.chat_id).await?.context("chat")?;
    let own = path_of(&w, chat.targets[0]).await?;
    assert_eq!(own, w.root.join("apex-chat-solo"));
    assert_eq!(chat.thread_folder, None);

    w.store
        .add_chat_pending_repository(chat.id, b, None)
        .await?;
    let second = follow_up(&w, chat.id, "more").await?;
    run_turn(&w, &probe, &second).await?;

    let chat = w.store.get_chat(chat.id).await?.context("chat")?;
    assert_eq!(chat.thread_folder, None);
    assert_eq!(chat.targets.len(), 2);
    assert_eq!(path_of(&w, chat.targets[0]).await?, own);
    let sibling = path_of(&w, chat.targets[1]).await?;
    assert_eq!(sibling, w.root.join("billing-chat-solo"));
    assert!(branches(&b_primary)?.contains(&"chat/solo".to_owned()));
    let requests = recorded(&probe)?;
    assert_eq!(requests[1].cwd.as_deref(), Some(own.as_path()));
    assert_eq!(requests[1].add_dirs, vec![sibling]);
    Ok(())
}

#[tokio::test]
async fn a_branch_name_taken_in_the_added_repository_fails_only_that_addition() -> anyhow::Result<()>
{
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let (c, c_primary) = w.add_repo("web").await?;
    let first = w
        .chat_turn(&set_request(w.repository, &[b], "chat/cross"))
        .await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &first).await?;
    let before = w.store.get_chat(first.chat_id).await?.context("chat")?;
    git(&c_primary, &["branch", "chat/cross"])?;

    w.store
        .add_chat_pending_repository(first.chat_id, c, None)
        .await?;
    let second = follow_up(&w, first.chat_id, "next").await?;
    run_turn(&w, &probe, &second).await?;

    let after = w.store.get_chat(first.chat_id).await?.context("chat")?;
    // The thread is intact and keeps its branch; the row is gone; the user sees why.
    assert_eq!(after.targets, before.targets);
    assert_eq!(after.thread_folder, before.thread_folder);
    assert!(after.pending_repository_ids.is_empty());
    assert!(
        !PathBuf::from(after.thread_folder.context("folder")?)
            .join("web")
            .exists()
    );
    let events = w.store.chat_events_after(first.chat_id, 0, 200).await?;
    let warning = events
        .iter()
        .find(|event| event.kind == "warning")
        .context("a warning")?;
    let text = warning.payload.to_string();
    assert!(
        text.contains("web") && text.contains("chat/cross"),
        "{text}"
    );
    assert_eq!(recorded(&probe)?[1].prompt, "next");
    Ok(())
}

#[tokio::test]
async fn pending_repositories_are_idempotent_removable_and_survive_a_reopen() -> anyhow::Result<()>
{
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let (c, _) = w.add_repo("web").await?;
    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "Pending".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    w.store
        .add_chat_pending_repository(chat.id, b, Some("main"))
        .await?;
    w.store
        .add_chat_pending_repository(chat.id, c, None)
        .await?;
    // A repeat keeps the place and the first base.
    let again = w
        .store
        .add_chat_pending_repository(chat.id, b, Some("other"))
        .await?;
    assert_eq!(again.pending_repository_ids, vec![b, c]);
    let rows = w.store.chat_pending_repositories(chat.id).await?;
    assert_eq!(rows[0].base.as_deref(), Some("main"));

    let reopened =
        Store::open(&ot_platform::files::canonicalize(w.dir.path())?.join("otd.db")).await?;
    let reread = reopened.get_chat(chat.id).await?.context("chat")?;
    assert_eq!(reread.pending_repository_ids, vec![b, c]);

    let removed = w.store.remove_chat_pending_repository(chat.id, b).await?;
    assert_eq!(removed.pending_repository_ids, vec![c]);
    // Removing one that is not queued is a no-op.
    let removed = w.store.remove_chat_pending_repository(chat.id, b).await?;
    assert_eq!(removed.pending_repository_ids, vec![c]);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// A repository's own worktree commands (OT plan a2a61f62, decisions 14 and 15).
// ---------------------------------------------------------------------------------------------

mod custom {
    use super::*;
    use ot_chat::worktrees::{RepoWorktree, WorktreeError, create_repo_worktree_with};
    use ot_git::custom_worktree::{CommandRunner, command_hash};
    use ot_git::loop_config::list_hash;
    use ot_store::domain::WorktreeCommandKind;

    /// Makes the worktree with git itself, then leaves marks the tests look for.
    const CREATE: &str = r#"git -C "$OT_REPO_PATH" worktree add -q -b "$OT_BRANCH" "$OT_WORKTREE_PATH" "$OT_BASE_REF" && env | grep '^OT_' > "$OT_WORKTREE_PATH/.env-dump" && { cygpath -m "$PWD" 2>/dev/null || pwd; } > "$OT_WORKTREE_PATH/.cwd" && touch "$OT_WORKTREE_PATH/.made-by-custom""#;
    /// The same without marks, so the worktree stays clean.
    const PLAIN_CREATE: &str = r#"git -C "$OT_REPO_PATH" worktree add -q -b "$OT_BRANCH" "$OT_WORKTREE_PATH" "$OT_BASE_REF""#;
    const REMOVE: &str = r#"git -C "$OT_REPO_PATH" worktree remove --force "$OT_WORKTREE_PATH" && touch "$(dirname "$OT_REPO_PATH")/removed-$(basename "$OT_REPO_PATH")""#;

    fn write_config(primary: &Path, create: Option<&str>, remove: Option<&str>) {
        let mut object = serde_json::Map::new();
        if let Some(create) = create {
            object.insert("create".to_owned(), create.into());
        }
        if let Some(remove) = remove {
            object.insert("remove".to_owned(), remove.into());
        }
        let dir = primary.join(".openthrottle");
        std::fs::create_dir_all(&dir).expect("config dir");
        std::fs::write(
            dir.join("worktree.json"),
            serde_json::Value::Object(object).to_string(),
        )
        .expect("config file");
    }

    async fn approve(
        w: &World,
        repository: RepositoryId,
        kind: WorktreeCommandKind,
        command: &str,
    ) -> anyhow::Result<()> {
        w.store
            .approve_worktree_command(repository, kind, &command_hash(command), command)
            .await?;
        Ok(())
    }

    fn runner() -> CommandRunner {
        CommandRunner::new(ot_agents::search_path::host_env())
    }

    async fn make_one(
        w: &World,
        runner: &CommandRunner,
    ) -> Result<ot_chat::worktrees::MadeWorktree, WorktreeError> {
        let repository = w
            .store
            .get_repository(w.repository)
            .await?
            .ok_or_else(|| WorktreeError::Failed("repository".to_owned()))?;
        create_repo_worktree_with(
            &w.store,
            &w.git,
            runner,
            RepoWorktree {
                repository: &repository,
                defaults: &w.defaults(),
                primary: &w.primary,
                base: None,
                branch: "chat/custom",
                root: &w.root,
                folder: "apex-custom",
                prepared: None,
            },
            &CancellationToken::new(),
        )
        .await
    }

    async fn registered_worktrees(w: &World) -> anyhow::Result<usize> {
        Ok(w.store
            .list_checkouts(None)
            .await?
            .iter()
            .filter(|c| c.kind == CheckoutKind::Worktree)
            .count())
    }

    #[tokio::test]
    async fn an_unapproved_create_command_is_not_run_and_the_turn_is_told() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        write_config(&w.primary, Some(CREATE), None);
        let made = make_one(&w, &runner()).await?;
        let path = PathBuf::from(&made.checkout.path);
        assert!(path.is_dir());
        assert!(!path.join(".made-by-custom").exists());
        assert!(!made.custom);
        assert!(made.branch_created);
        assert_eq!(made.notices.len(), 1, "{:?}", made.notices);
        assert!(
            made.notices[0].starts_with("apex: .openthrottle/worktree.json has a create command that is not approved; used git worktree."),
            "{:?}",
            made.notices
        );

        // An approval of another text, or of another kind, does not cover it either.
        std::fs::remove_dir_all(&path)?;
        git(&w.primary, &["worktree", "prune"])?;
        git(&w.primary, &["branch", "-D", "chat/custom"])?;
        w.store.deregister_checkout(&made.checkout.path).await?;
        approve(&w, w.repository, WorktreeCommandKind::Create, "echo other").await?;
        approve(&w, w.repository, WorktreeCommandKind::Remove, CREATE).await?;
        let again = make_one(&w, &runner()).await?;
        assert!(!again.custom);
        assert!(
            !Path::new(&again.checkout.path)
                .join(".made-by-custom")
                .exists()
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_approved_create_command_makes_the_worktree_with_the_contract_env()
    -> anyhow::Result<()> {
        let w = World::new(false).await?;
        write_config(&w.primary, Some(CREATE), None);
        approve(&w, w.repository, WorktreeCommandKind::Create, CREATE).await?;
        let made = make_one(&w, &runner()).await?;
        let path = PathBuf::from(&made.checkout.path);
        assert!(made.custom && made.branch_created && made.notices.is_empty());
        assert!(path.join(".made-by-custom").exists());
        assert_eq!(path, w.root.join("apex-custom"));

        // Registered like any managed worktree.
        assert_eq!(made.checkout.kind, CheckoutKind::Worktree);
        assert!(made.checkout.managed);
        assert_eq!(made.checkout.branch.as_deref(), Some("chat/custom"));
        let listed = w.store.get_checkout(made.checkout.id).await?;
        assert!(listed.is_some());

        let env = std::fs::read_to_string(path.join(".env-dump"))?;
        let want = [
            format!("OT_REPO_PATH={}", ot_store::domain::stored_path(&w.primary)),
            format!("OT_WORKTREE_PATH={}", ot_store::domain::stored_path(&path)),
            "OT_BRANCH=chat/custom".to_owned(),
            "OT_BASE_REF=main".to_owned(),
        ];
        for line in &want {
            assert!(
                env.lines().any(|l| l.replace('\\', "/") == *line),
                "{line} not in:\n{env}"
            );
        }
        // The command ran in the primary checkout.
        let cwd = std::fs::read_to_string(path.join(".cwd"))?;
        assert_eq!(
            ot_platform::files::canonicalize(PathBuf::from(cwd.trim()))?,
            w.primary
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_file_that_changes_after_approval_is_unapproved_again() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        write_config(&w.primary, Some(CREATE), None);
        approve(&w, w.repository, WorktreeCommandKind::Create, CREATE).await?;
        let changed = format!("{CREATE} && true");
        write_config(&w.primary, Some(&changed), None);
        let made = make_one(&w, &runner()).await?;
        assert!(!made.custom);
        assert!(
            !Path::new(&made.checkout.path)
                .join(".made-by-custom")
                .exists()
        );
        assert_eq!(made.notices.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_create_command_that_makes_nothing_fails_the_turn_and_registers_nothing()
    -> anyhow::Result<()> {
        let w = World::new(false).await?;
        write_config(&w.primary, Some("echo did nothing"), None);
        approve(
            &w,
            w.repository,
            WorktreeCommandKind::Create,
            "echo did nothing",
        )
        .await?;
        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        assert!(err.to_string().contains("did not make a worktree"), "{err}");
        assert!(err.to_string().contains("did nothing"), "{err}");
        assert_eq!(registered_worktrees(&w).await?, 0);
        assert!(!w.root.join("apex-custom").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_create_command_that_lands_on_the_wrong_branch_fails_and_is_taken_back()
    -> anyhow::Result<()> {
        let w = World::new(false).await?;
        let wrong = r#"git -C "$OT_REPO_PATH" worktree add -q -b elsewhere "$OT_WORKTREE_PATH" "$OT_BASE_REF""#;
        write_config(&w.primary, Some(wrong), None);
        approve(&w, w.repository, WorktreeCommandKind::Create, wrong).await?;
        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        assert!(err.to_string().contains("not on \"chat/custom\""), "{err}");
        assert_eq!(registered_worktrees(&w).await?, 0);
        assert!(!w.root.join("apex-custom").exists());
        assert_eq!(git(&w.primary, &["worktree", "list"])?.lines().count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_failing_create_command_shows_its_output() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        let failing = "echo boom-on-stdout; echo boom-on-stderr >&2; exit 3";
        write_config(&w.primary, Some(failing), None);
        approve(&w, w.repository, WorktreeCommandKind::Create, failing).await?;
        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        let text = err.to_string();
        assert!(
            text.contains("boom-on-stdout") && text.contains("boom-on-stderr"),
            "{text}"
        );
        assert!(
            text.contains(if cfg!(windows) {
                "exit code: 3"
            } else {
                "exit status: 3"
            }),
            "{text}"
        );
        assert_eq!(registered_worktrees(&w).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_create_command_past_its_timeout_is_killed() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        let slow = "sleep 30";
        write_config(&w.primary, Some(slow), None);
        approve(&w, w.repository, WorktreeCommandKind::Create, slow).await?;
        let started = Instant::now();
        let err = make_one(&w, &runner().with_timeout(Duration::from_millis(500)))
            .await
            .err()
            .context("must fail")?;
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(registered_worktrees(&w).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn an_approved_remove_command_runs_at_cleanup_and_a_failing_one_keeps_the_worktree()
    -> anyhow::Result<()> {
        let w = World::new(true).await?;
        let automation = w.automation(None).await?;
        let failing = "echo cannot-remove-now >&2; exit 1";
        write_config(&w.primary, None, Some(failing));
        approve(&w, w.repository, WorktreeCommandKind::Remove, failing).await?;
        let one = settled(&w, &automation, 1).await?;

        let report = automation_worktrees::remove(&w.store, &w.git, &[one.id], false).await?;
        assert!(report.removed.is_empty());
        assert_eq!(report.kept.len(), 1, "{:?}", report.kept);
        assert!(
            report.kept[0].reason.contains("cannot-remove-now"),
            "{:?}",
            report.kept
        );
        assert!(Path::new(&one.path).is_dir());
        assert!(w.store.get_checkout(one.id).await?.is_some());

        // The file changes: the old approval no longer covers it, so git removes it.
        write_config(&w.primary, None, Some(REMOVE));
        let report = automation_worktrees::remove(&w.store, &w.git, &[one.id], false).await?;
        assert_eq!(report.removed.len(), 1, "{:?}", report.kept);
        assert!(!w.dir.path().join("removed-apex").exists());

        // Approved, it runs and the worktree is gone.
        let two = settled(&w, &automation, 2).await?;
        approve(&w, w.repository, WorktreeCommandKind::Remove, REMOVE).await?;
        let report = automation_worktrees::remove(&w.store, &w.git, &[two.id], false).await?;
        assert_eq!(report.removed.len(), 1, "{:?}", report.kept);
        assert!(
            ot_platform::files::canonicalize(w.dir.path())?
                .join("removed-apex")
                .exists()
        );
        assert!(!Path::new(&two.path).exists());
        assert!(w.store.get_checkout(two.id).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_set_rolls_back_by_each_repositorys_own_remove_command() -> anyhow::Result<()>
    {
        let w = World::new(false).await?;
        let (b, b_primary) = w.add_repo("billing").await?;
        let (c, c_primary) = w.add_repo("web").await?;
        // billing makes and removes its own worktrees; apex has a remove command that is not
        // approved; web's create fails.
        write_config(&b_primary, Some(PLAIN_CREATE), Some(REMOVE));
        approve(&w, b, WorktreeCommandKind::Create, PLAIN_CREATE).await?;
        approve(&w, b, WorktreeCommandKind::Remove, REMOVE).await?;
        write_config(&w.primary, None, Some(REMOVE));
        let mut request = set_request(w.repository, &[b, c], "chat/cross");
        request.additional_repositories[1].base = Some("no-such-ref".to_owned());
        let turn = w.chat_turn(&request).await?;
        let err = w
            .make_set(&turn, &request)
            .await
            .err()
            .context("must fail")?;
        assert!(err.to_string().starts_with("web: "), "{err}");

        let base = ot_platform::files::canonicalize(w.dir.path())?;
        assert!(
            base.join("removed-billing").exists(),
            "billing's remove command ran"
        );
        assert!(
            !base.join("removed-apex").exists(),
            "apex's was never approved"
        );
        for primary in [&w.primary, &b_primary, &c_primary] {
            assert_eq!(branches(primary)?, vec!["main".to_owned()]);
            assert_eq!(git(primary, &["worktree", "list"])?.lines().count(), 1);
        }
        assert!(
            w.store
                .list_checkouts(None)
                .await?
                .iter()
                .all(|c| c.kind == CheckoutKind::Primary)
        );
        assert!(!w.root.join("chat-cross").exists());
        Ok(())
    }

    /// Logs each run beside the primary checkout, and fails while the worktree holds `fail`.
    const SETUP: &str = r#"echo "$OT_BRANCH $(cygpath -m "$PWD" 2>/dev/null || pwd)" >> "$OT_REPO_PATH/../setup-log"; if [ -e fail ]; then echo setup-broke; exit 1; fi"#;
    /// Fails in a new worktree.
    const BROKEN_SETUP: &str = "echo setup-broke; exit 1";

    /// Commit a `setup` list, so that new worktrees check it out.
    fn commit_setup(primary: &Path, command: &str) -> anyhow::Result<()> {
        let dir = primary.join(".openthrottle");
        std::fs::create_dir_all(&dir)?;
        let config = serde_json::json!({ "setup": { "commands": [command] } });
        std::fs::write(dir.join("worktree.json"), config.to_string())?;
        git(primary, &["add", "-A"])?;
        git(primary, &["commit", "-m", "setup"])?;
        Ok(())
    }

    async fn approve_setup(w: &World, command: &str) -> anyhow::Result<()> {
        let hash = list_hash(&[command.to_owned()]);
        w.store
            .approve_worktree_command(
                w.repository,
                WorktreeCommandKind::WorktreeSetup,
                &hash,
                command,
            )
            .await?;
        Ok(())
    }

    fn setup_runs(w: &World) -> anyhow::Result<Vec<String>> {
        let log = ot_platform::files::canonicalize(w.dir.path())?.join("setup-log");
        Ok(std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect())
    }

    #[tokio::test]
    async fn an_approved_setup_list_runs_in_the_new_worktree() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        commit_setup(&w.primary, SETUP)?;
        approve_setup(&w, SETUP).await?;
        let made = make_one(&w, &runner()).await?;
        assert!(made.notices.is_empty(), "{:?}", made.notices);
        assert_eq!(
            setup_runs(&w)?,
            vec![format!("chat/custom {}", made.checkout.path)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_unapproved_setup_list_is_not_run_and_the_turn_is_told() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        commit_setup(&w.primary, SETUP)?;
        let made = make_one(&w, &runner()).await?;
        assert!(Path::new(&made.checkout.path).is_dir());
        assert_eq!(made.notices.len(), 1, "{:?}", made.notices);
        assert!(
            made.notices[0].contains("setup list that is not approved"),
            "{:?}",
            made.notices
        );
        assert_eq!(made.notices[0].unapproved_create, Some(w.repository));
        assert!(setup_runs(&w)?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_failing_setup_is_the_error_and_the_new_worktree_is_rolled_back() -> anyhow::Result<()>
    {
        let w = World::new(false).await?;
        commit_setup(&w.primary, BROKEN_SETUP)?;
        approve_setup(&w, BROKEN_SETUP).await?;
        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        assert!(err.to_string().contains("setup-broke"), "{err}");
        assert!(!w.root.join("apex-custom").exists());
        assert_eq!(branches(&w.primary)?, vec!["main".to_owned()]);
        assert_eq!(registered_worktrees(&w).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_reused_worktree_is_set_up_again_and_survives_a_failure() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        commit_setup(&w.primary, SETUP)?;
        approve_setup(&w, SETUP).await?;
        let made = make_one(&w, &runner()).await?;
        let path = PathBuf::from(&made.checkout.path);
        make_one(&w, &runner()).await?;
        assert_eq!(setup_runs(&w)?.len(), 2);

        std::fs::write(path.join("fail"), "")?;
        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        assert!(err.to_string().contains("setup-broke"), "{err}");
        assert!(path.join("fail").exists());
        assert!(branch_exists(&w, "chat/custom")?);
        assert_eq!(registered_worktrees(&w).await?, 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_later_turn_sets_the_chats_worktree_up_again() -> anyhow::Result<()> {
        let w = World::new(false).await?;
        commit_setup(&w.primary, SETUP)?;
        approve_setup(&w, SETUP).await?;
        let probe = Arc::new(Probe {
            requests: Mutex::new(Vec::new()),
            prompts: false,
            allowed: false,
        });
        let first = w
            .chat_turn(&set_request(w.repository, &[], "chat/again"))
            .await?;
        let first = run_turn(&w, &probe, &first).await?;
        assert_eq!(recorded(&probe)?.len(), 1, "{:?}", first.outcome);
        assert_eq!(setup_runs(&w)?.len(), 1);

        let second = follow_up(&w, first.chat_id, "more").await?;
        let second = run_turn(&w, &probe, &second).await?;
        assert_eq!(recorded(&probe)?.len(), 2, "{:?}", second.outcome);
        assert_eq!(setup_runs(&w)?.len(), 2);

        let path = path_of(&w, second.targets[0]).await?;
        std::fs::write(path.join("fail"), "")?;
        let third = follow_up(&w, first.chat_id, "again").await?;
        let third = run_turn(&w, &probe, &third).await?;
        assert_eq!(third.status, TurnStatus::Failed);
        assert!(
            third
                .outcome
                .as_deref()
                .is_some_and(|e| e.contains("setup-broke")),
            "{:?}",
            third.outcome
        );
        assert!(path.join("fail").exists(), "the worktree stays");
        assert_eq!(recorded(&probe)?.len(), 2, "the agent did not run");
        Ok(())
    }

    /// Commit a `setup` and a `teardown` list, so that new worktrees check them out.
    fn commit_lists(primary: &Path, setup: Option<&str>, teardown: &str) -> anyhow::Result<()> {
        let dir = primary.join(".openthrottle");
        std::fs::create_dir_all(&dir)?;
        let mut config = serde_json::json!({ "teardown": { "commands": [teardown] } });
        if let Some(setup) = setup {
            config["setup"] = serde_json::json!({ "commands": [setup] });
        }
        std::fs::write(dir.join("worktree.json"), config.to_string())?;
        git(primary, &["add", "-A"])?;
        git(primary, &["commit", "-m", "lists"])?;
        git(primary, &["push", "origin", "main"])?;
        Ok(())
    }

    async fn approve_teardown(w: &World, command: &str) -> anyhow::Result<()> {
        let hash = list_hash(&[command.to_owned()]);
        w.store
            .approve_worktree_command(
                w.repository,
                WorktreeCommandKind::WorktreeTeardown,
                &hash,
                command,
            )
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn an_automation_worktree_goes_only_after_its_approved_teardown_succeeds()
    -> anyhow::Result<()> {
        let w = World::new(true).await?;
        let automation = w.automation(None).await?;
        // Fails until the file beside the primary checkout is there.
        let teardown = r#"if [ ! -e "$OT_REPO_PATH/../ready" ]; then echo not-ready; exit 1; fi; { cygpath -m "$PWD" 2>/dev/null || pwd -P; } > "$OT_REPO_PATH/../torn-down""#;
        commit_lists(&w.primary, None, teardown)?;
        let one = settled(&w, &automation, 1).await?;
        let path = ot_platform::files::canonicalize(Path::new(&one.path))?;
        let base = ot_platform::files::canonicalize(w.dir.path())?;

        // Unapproved, then failing: kept both times, and the report says why.
        for why in ["not approved", "not-ready"] {
            let report = automation_worktrees::remove(&w.store, &w.git, &[one.id], false).await?;
            assert!(report.removed.is_empty());
            assert_eq!(report.kept.len(), 1, "{:?}", report.kept);
            assert!(report.kept[0].reason.contains(why), "{:?}", report.kept);
            assert!(path.is_dir());
            assert!(w.store.get_checkout(one.id).await?.is_some());
            approve_teardown(&w, teardown).await?;
        }

        std::fs::write(base.join("ready"), "")?;
        let report = automation_worktrees::remove(&w.store, &w.git, &[one.id], false).await?;
        assert_eq!(report.removed.len(), 1, "{:?}", report.kept);
        let mark = std::fs::read_to_string(base.join("torn-down"))?;
        assert_eq!(Path::new(mark.trim()), path);
        assert!(!path.exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_missing_automation_worktree_needs_no_teardown() -> anyhow::Result<()> {
        let w = World::new(true).await?;
        let automation = w.automation(None).await?;
        commit_lists(&w.primary, None, "exit 1")?;
        let one = settled(&w, &automation, 1).await?;
        std::fs::remove_dir_all(&one.path)?;

        let report = automation_worktrees::remove(&w.store, &w.git, &[one.id], false).await?;
        assert_eq!(report.removed.len(), 1, "{:?}", report.kept);
        assert_eq!(git(&w.primary, &["worktree", "list"])?.lines().count(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn a_rollback_tears_down_and_goes_on_when_that_fails() -> anyhow::Result<()> {
        let w = World::new(true).await?;
        let teardown = r#"touch "$OT_REPO_PATH/../torn-down"; exit 1"#;
        commit_lists(&w.primary, Some(BROKEN_SETUP), teardown)?;
        approve_setup(&w, BROKEN_SETUP).await?;
        approve_teardown(&w, teardown).await?;

        let err = make_one(&w, &runner()).await.err().context("must fail")?;
        assert!(err.to_string().contains("setup-broke"), "{err}");
        assert!(
            ot_platform::files::canonicalize(w.dir.path())?
                .join("torn-down")
                .exists()
        );
        assert!(!w.root.join("apex-custom").exists());
        assert_eq!(branches(&w.primary)?, vec!["main".to_owned()]);
        assert_eq!(registered_worktrees(&w).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_set_where_one_repository_makes_its_own_worktree_registers_all_of_them()
    -> anyhow::Result<()> {
        let w = World::new(false).await?;
        let (b, b_primary) = w.add_repo("billing").await?;
        write_config(&b_primary, Some(CREATE), None);
        approve(&w, b, WorktreeCommandKind::Create, CREATE).await?;
        let request = set_request(w.repository, &[b], "chat/cross");
        let turn = w.chat_turn(&request).await?;
        let made = w.make_set(&turn, &request).await?;
        assert_eq!(made.checkouts.len(), 2);
        let folder = made.thread_folder.context("thread folder")?;
        assert!(folder.join("billing/.made-by-custom").exists());
        assert!(!folder.join("apex/.made-by-custom").exists());
        assert!(made.notices.is_empty());
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Snapshots at each turn start, and the rewind note (OT plan a2a61f62, decisions 16 and 17).
// ---------------------------------------------------------------------------------------------

fn snapshot_refs(dir: &Path) -> anyhow::Result<Vec<String>> {
    Ok(git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/openthrottle/snapshots/",
        ],
    )?
    .lines()
    .map(str::to_owned)
    .collect())
}

async fn run_keeping(
    w: &World,
    probe: &Arc<Probe>,
    turn: &ChatTurn,
    kept: usize,
) -> anyhow::Result<ChatTurn> {
    run_turn_keeping(w, probe, turn, TextGen::disabled(), kept).await
}

#[tokio::test]
async fn every_turn_start_snapshots_every_repository_and_keeps_the_last_few() -> anyhow::Result<()>
{
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let request = set_request(w.repository, &[b], "chat/snap");
    let first = w.chat_turn(&request).await?;
    let chat_id = first.chat_id;
    let probe = Arc::new(Probe::default());
    run_keeping(&w, &probe, &first, 2).await?;

    let rows = w.store.turn_snapshots(first.id).await?;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let chat = w.store.get_chat(chat_id).await?.context("chat")?;
    let folder = PathBuf::from(chat.thread_folder.context("thread folder")?);
    assert_eq!(rows[0].path, folder.join("apex").to_string_lossy());
    assert_eq!(rows[1].path, folder.join("billing").to_string_lossy());
    for row in &rows {
        let dir = Path::new(&row.path);
        let want = format!("refs/openthrottle/snapshots/{chat_id}/{}", first.id);
        assert_eq!(row.ref_name, want);
        assert_eq!(git(dir, &["rev-parse", &want])?, row.commit_sha);
        assert_eq!(
            row.head_sha.as_deref(),
            Some(git(dir, &["rev-parse", "HEAD"])?.as_str())
        );
        assert_eq!(row.branch.as_deref(), Some("chat/snap"));
        assert!(row.checkout_id.is_some());
        // The turn settled, so each repository has an end-of-turn snapshot too.
        let end = format!("refs/openthrottle/snapshots/{chat_id}/{}-end", first.id);
        assert_eq!(row.end_ref_name.as_deref(), Some(end.as_str()));
        assert_eq!(
            row.end_commit_sha.as_deref(),
            Some(git(dir, &["rev-parse", &end])?.as_str())
        );
    }

    // A file the agent left untracked is in the next turn's snapshot.
    std::fs::write(folder.join("apex").join("scratch.txt"), "wip")?;
    let second = follow_up(&w, chat_id, "again").await?;
    run_keeping(&w, &probe, &second, 2).await?;
    let rows = w.store.turn_snapshots(second.id).await?;
    let listed = git(
        Path::new(&rows[0].path),
        &["ls-tree", "-r", "--name-only", &rows[0].commit_sha],
    )?;
    assert!(listed.lines().any(|l| l == "scratch.txt"), "{listed}");

    // With two kept, the third turn takes the first turn's snapshots away, rows and refs.
    let third = follow_up(&w, chat_id, "and again").await?;
    run_keeping(&w, &probe, &third, 2).await?;
    assert!(w.store.turn_snapshots(first.id).await?.is_empty());
    assert_eq!(w.store.turn_snapshots(second.id).await?.len(), 2);
    assert_eq!(w.store.turn_snapshots(third.id).await?.len(), 2);
    for name in ["apex", "billing"] {
        let refs = snapshot_refs(&folder.join(name))?;
        // Two turns kept, a start and an end ref each.
        assert_eq!(refs.len(), 4, "{name}: {refs:?}");
        assert!(!refs.iter().any(|r| r.contains(&first.id.to_string())));
    }
    // The agent was never touched by any of it.
    assert_eq!(recorded(&probe)?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_submodule_is_snapshotted_as_a_repository_of_its_own() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let base = ot_platform::files::canonicalize(w.dir.path())?;
    let shared_origin = base.join("shared-origin");
    std::fs::create_dir_all(&shared_origin)?;
    git(&shared_origin, &["init", "-q", "-b", "main"])?;
    commit(&shared_origin, "s.txt", "shared")?;
    git(
        &w.primary,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            shared_origin.to_str().context("path")?,
            "libs/shared",
        ],
    )?;
    git(&w.primary, &["commit", "-q", "-m", "add the submodule"])?;
    std::fs::write(w.primary.join("libs/shared/local.txt"), "mine")?;

    let chat = w
        .store
        .create_chat(ot_store::domain::NewChat {
            id: None,
            title: "On primary".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![primary_id(&w, w.repository).await?],
        })
        .await?;
    let turn = follow_up(&w, chat.id, "go").await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &turn).await?;

    let rows = w.store.turn_snapshots(turn.id).await?;
    let paths: Vec<&str> = rows.iter().map(|r| r.path.as_str()).collect();
    let sub = w.primary.join("libs/shared");
    assert_eq!(
        paths,
        [&w.primary, &sub].map(|path| ot_store::domain::stored_path(path))
    );
    assert!(rows[0].checkout_id.is_some());
    assert!(rows[1].checkout_id.is_none());
    let listed = git(&sub, &["ls-tree", "-r", "--name-only", &rows[1].commit_sha])?;
    assert!(listed.lines().any(|l| l == "local.txt"), "{listed}");
    assert!(git(&sub, &["rev-parse", &rows[1].ref_name]).is_ok());
    Ok(())
}

#[tokio::test]
async fn a_rewind_leaves_a_one_time_note_ahead_of_the_next_prompt() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (b, _) = w.add_repo("billing").await?;
    let request = set_request(w.repository, &[b], "chat/note");
    let first = w.chat_turn(&request).await?;
    let probe = Arc::new(Probe::default());
    run_turn(&w, &probe, &first).await?;
    let chat_id = first.chat_id;

    let marker = w
        .store
        .append_rewind_marker(
            chat_id,
            ot_store::domain::ChatTurnId::new_v7(),
            "Rewound 2 repositories to before turn 1.",
            "The working trees were rewound to their state before turn 1; re-read files before editing.",
        )
        .await?;
    assert_eq!(marker.kind, ot_store::domain::ChatTurnKind::RewindMarker);
    assert_eq!(marker.status, TurnStatus::Completed);
    assert_eq!(marker.seq, 2);
    assert!(marker.job_id.is_none());

    let next = follow_up(&w, chat_id, "carry on").await?;
    run_turn(&w, &probe, &next).await?;
    let again = follow_up(&w, chat_id, "once more").await?;
    run_turn(&w, &probe, &again).await?;
    let requests = recorded(&probe)?;
    assert_eq!(
        requests[1].prompt,
        "The working trees were rewound to their state before turn 1; re-read files before editing.\n\ncarry on"
    );
    assert_eq!(requests[2].prompt, "once more");
    // The turns before the marker are as they were.
    let turns = w.store.list_chat_turns(chat_id).await?;
    assert_eq!(turns[0].id, first.id);
    assert_eq!(turns[0].prompt, "do it");
    assert_eq!(turns[0].kind, ot_store::domain::ChatTurnKind::Prompt);
    Ok(())
}

#[tokio::test]
async fn cleaning_up_a_thread_deletes_its_snapshot_refs_and_rows() -> anyhow::Result<()> {
    let w = World::new(true).await?;
    let (b, b_primary) = w.add_repo("billing").await?;
    let automation = w.automation(None).await?;
    let (turn, mut request) = w.fire(&automation, 0).await?;
    request.additional_repositories = vec![ot_store::domain::WorktreeRepository {
        repository_id: b,
        base: None,
    }];
    let made = w.make_set(&turn, &request).await?;
    let chat = w.store.get_chat(turn.chat_id).await?.context("chat")?;
    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    let warnings = ot_chat::snapshots::snapshot_turn(
        &w.store,
        &w.git,
        &chat,
        &turn,
        50,
        &CancellationToken::new(),
    )
    .await?;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(w.store.turn_snapshots(turn.id).await?.len(), 2);
    // The refs live in the primary checkouts' repositories (a worktree shares them).
    assert_eq!(snapshot_refs(&w.primary)?.len(), 1);
    assert_eq!(snapshot_refs(&b_primary)?.len(), 1);

    w.store.start_chat_turn(turn.id).await?;
    w.store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    w.act_on_settles().await?;
    let policy = KeepPolicy {
        keep: 0,
        keep_days: None,
        now: UnixMillis(NOW + 3_600_000),
    };
    let removed = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    assert_eq!(removed.len(), made.checkouts.len());
    assert!(w.store.turn_snapshots(turn.id).await?.is_empty());
    assert!(snapshot_refs(&w.primary)?.is_empty());
    assert!(snapshot_refs(&b_primary)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_commands_worktrees_of_two_repositories_have_no_chat_and_are_cleaned_as_one()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    let (other, _) = w.add_repo("web").await?;
    let made = w.automation(None).await?;
    let mut draft = made.draft.clone();
    draft.action = AutomationAction::Command {
        command: "make".to_owned(),
    };
    draft.workspace = Workspace::NewWorktree {
        repository_id: w.repository,
        base_branch: None,
        additional_repositories: vec![WorktreeRepository {
            repository_id: other,
            base: None,
        }],
    };
    let at = UnixMillis(NOW);
    let automation = w.store.update_automation(made.id, draft, at).await?;
    let fired = w
        .store
        .fire_command(
            automation.id,
            ot_api::domain::AutomationRunId::new_v7(),
            AutomationRunTrigger::RunNow,
            at,
            at,
        )
        .await?;
    let request = fired.worktree.context("a worktree request")?;
    let set = create_command_worktrees(
        &w.store,
        &w.git,
        &w.root,
        &WorktreeSettings::built_in(w.root.to_string_lossy()),
        fired.run.id,
        &request,
        &CancellationToken::new(),
    )
    .await?;
    let [first, second] = set.checkouts.as_slice() else {
        anyhow::bail!("expected two worktrees");
    };
    let run = w.store.get_automation_run(fired.run.id).await?;
    let run = run.context("the run")?;
    assert_eq!(run.checkout_path.as_deref(), Some(first.path.as_str()));
    assert_eq!((run.chat_id, run.turn_id), (None, None));
    // Both count as in use, though the run names only the first.
    for checkout in [first, second] {
        let usage = w.store.checkout_usage(checkout.id, at).await?;
        assert_eq!(usage.open_command_runs, 1, "{}", checkout.path);
    }

    let policy = KeepPolicy {
        keep: 0,
        keep_days: None,
        now: at,
    };
    let kept = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    assert!(kept.is_empty(), "never while the run is unfinished");
    let end = CommandEnd {
        status: AutomationRunStatus::Completed,
        exit_code: Some(0),
        outcome: None,
    };
    w.store.settle_command_run(run.id, &end, at).await?;

    // Work in the second repository keeps both.
    let wip = Path::new(&second.path).join("wip.txt");
    std::fs::write(&wip, "wip")?;
    let kept = cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    assert!(kept.is_empty(), "one is dirty");
    std::fs::remove_file(&wip)?;
    cleanup_automation(&w.store, &w.git, automation.id, policy).await?;
    for checkout in [first, second] {
        assert!(!Path::new(&checkout.path).exists());
        assert!(w.store.get_checkout(checkout.id).await?.is_none());
    }
    let folder = Path::new(&first.path).parent().context("a folder")?;
    assert!(!folder.exists(), "the empty folder goes too");
    Ok(())
}
