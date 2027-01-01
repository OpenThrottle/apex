//! "Allow on every run of <automation>" (plan 01a2804e) through a real `otd`, its scheduler and runner,
//! and a stand-in `claude`: a supervised Claude automation is run now, its run asks to run a shell
//! command, the user answers with the automation choice, and the next run is answered from the
//! automation's list without a card. The stand-in plays `fixtures/replays/claude/permission-prompt-allow`
//! with the command of each run put in, logs its argv and every answer the daemon writes back.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use crate::common::{self, Daemon, Timing};
use ot_agents::replay::Recording;
use ot_client::domain::{
    ApprovalState, Automation, AutomationId, ChatAccess, ChatId, ChatTurnId, CheckoutKind,
    NewAutomation, NewCheckout, NewRepository, PermissionChoice, TurnStatus,
};
use ot_client::{AutomationGrantOffer, ChatTurnEvents, Client, OtApiClient, TurnSettings};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// The recorded command, replaced by each run's own.
const RECORDED: &str = "echo hello > out.txt";

/// The chat and turn a prompt automation's run started.
fn chat_turn(started: ot_client::AutomationRunStarted) -> anyhow::Result<(ChatId, ChatTurnId)> {
    let (chat, turn) = started
        .chat
        .zip(started.turn)
        .ok_or_else(|| anyhow::anyhow!("the run started no chat turn"))?;
    Ok((chat.id, turn.id))
}

struct Rig {
    dir: tempfile::TempDir,
    _otd: Daemon,
    client: Client,
    automation: AutomationId,
}

/// Make the stand-in's next run ask to run `command`: the recording's stdout up to and including
/// its `control_request`, then the rest, with the recorded command swapped for `command`. The
/// streamed input deltas are dropped, since they split the recorded command in pieces, and so is
/// the request's `blocked_path`: it was the recorded redirect's file, and these commands write none.
fn script_run(dir: &Path, command: &str) -> anyhow::Result<()> {
    let recording = Recording::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/replays/claude/permission-prompt-allow.ndjson"),
    )?;
    let quoted = serde_json::to_string(command)?;
    let quoted = &quoted[1..quoted.len() - 1];
    let lines: Vec<String> = recording
        .stdout
        .iter()
        .filter(|l| !l.contains("input_json_delta"))
        .map(|l| {
            l.replace(RECORDED, quoted)
                .replace("echo hello *", quoted)
                .replace("\"blocked_path\":\"<CWD>/out.txt\",", "")
        })
        .collect();
    let ask = lines
        .iter()
        .position(|l| l.contains("\"type\":\"control_request\""))
        .ok_or_else(|| anyhow::anyhow!("no control_request"))?;
    let join = |lines: &[String]| lines.iter().map(|l| format!("{l}\n")).collect::<String>();
    std::fs::write(dir.join("before.out"), join(&lines[..=ask]))?;
    std::fs::write(dir.join("after.out"), join(&lines[ask + 1..]))?;
    Ok(())
}

/// The stand-in `claude`: a prompting run reads the user message, prints `before.out`, waits for the
/// answer and appends it to `answers.log`, then prints `after.out`. Every argv goes to `argv.log`.
fn write_stand_in(dir: &Path) -> anyhow::Result<std::path::PathBuf> {
    let fake = dir.join("fake-claude");
    let d = dir.display();
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{probe}printf '%s\\n' \"$*\" >> '{d}/argv.log'\n\
             case \"$*\" in *--permission-prompt-tool*) ;; *) exit 1;; esac\n\
             IFS= read -r prompt || exit 3\n\
             IFS= read -r commands || exit 3\n\
             cat '{d}/before.out'\n\
             IFS= read -r answer || {{ echo 'stdin closed before the answer' >> '{d}/mismatch.log'; exit 3; }}\n\
             printf '%s\\n' \"$answer\" >> '{d}/answers.log'\n\
             cat '{d}/after.out'\n",
            probe = common::FAKE_CLI_PROBE,
        ),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Ok(fake)
}

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let work = dir.path().canonicalize()?.join("work");
        std::fs::create_dir(&work)?;
        git(&work, &["init", "-q", "-b", "main"])?;
        std::fs::write(work.join("a.txt"), "a")?;
        git(&work, &["add", "-A"])?;
        git(
            &work,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-q",
                "-m",
                "first",
            ],
        )?;
        let fake = write_stand_in(dir.path())?;
        let otd =
            Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CLAUDE_BIN", &fake)]).await?;
        let client = otd.unix().await?;
        let repository = client
            .repository_register(NewRepository {
                name: "app".to_owned(),
                ..NewRepository::default()
            })
            .await?;
        let checkout = client
            .checkout_register(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: work.display().to_string(),
                branch: Some("main".to_owned()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let automation: NewAutomation = serde_json::from_value(serde_json::json!({
            "name": "Daily poster",
            "prompt": "Post today's update.",
            "driver": "claude",
            "model": "sonnet",
            "effort": "low",
            "access": "supervised",
            "destination": "newChat",
            "workspace": {
                "kind": "checkout",
                "repositoryId": repository.id,
                "checkoutId": checkout.id,
            },
            "spec": {"kind": "atTime", "time": "03:17",
                     "weekdays": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]},
            "timezone": "UTC",
            "allowedCommands": ["git status"],
        }))?;
        let automation = client.automation_create(automation).await?.automation.id;
        Ok(Self {
            dir,
            _otd: otd,
            client,
            automation,
        })
    }

    async fn automation(&self) -> anyhow::Result<Automation> {
        Ok(self
            .client
            .automation_get(self.automation)
            .await?
            .ok_or_else(|| anyhow::anyhow!("automation gone"))?
            .automation)
    }

    /// Run the automation now, its run asking to run `command`; the chat and turn.
    async fn run_now(&self, command: &str) -> anyhow::Result<(ChatId, ChatTurnId)> {
        script_run(self.dir.path(), command)?;
        let started = self
            .client
            .automation_run_now(self.automation, None)
            .await?;
        chat_turn(started)
    }

    fn answers(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(self.dir.path().join("answers.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// The argv of the latest prompting run.
    fn last_argv(&self) -> anyhow::Result<String> {
        let argv = std::fs::read_to_string(self.dir.path().join("argv.log"))?;
        argv.lines()
            .rev()
            .find(|l| l.contains("--permission-prompt-tool"))
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("no prompting run in {argv}"))
    }
}

/// The turn's stored events once it has a `permissionRequested` (or settles without one).
async fn asked(client: &Client, chat: ChatId, turn: ChatTurnId) -> anyhow::Result<ChatTurnEvents> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        if let Some(found) = client
            .chat_turns(chat, None, None)
            .await?
            .turns
            .into_iter()
            .find(|t| t.turn.id == turn)
            && (found.turn.status.is_settled()
                || found.events.iter().any(|e| e.kind == "permissionRequested"))
        {
            return Ok(found);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "turn {turn} never asked"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn settled(
    client: &Client,
    chat: ChatId,
    turn: ChatTurnId,
) -> anyhow::Result<ChatTurnEvents> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        if let Some(found) = client
            .chat_turns(chat, None, None)
            .await?
            .turns
            .into_iter()
            .find(|t| t.turn.id == turn)
            && found.turn.status.is_settled()
        {
            return Ok(found);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "turn {turn} never settled"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn event<'a>(turn: &'a ChatTurnEvents, kind: &str) -> anyhow::Result<&'a serde_json::Value> {
    turn.events
        .iter()
        .find(|e| e.kind == kind)
        .map(|e| &e.payload)
        .ok_or_else(|| anyhow::anyhow!("no {kind} in the turn"))
}

fn request_id(turn: &ChatTurnEvents) -> anyhow::Result<String> {
    event(turn, "permissionRequested")?["requestId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("no requestId"))
}

async fn offer(
    client: &Client,
    chat: ChatId,
    turn: ChatTurnId,
    request: &str,
) -> anyhow::Result<Option<AutomationGrantOffer>> {
    Ok(client
        .chat_permission_automation_offer(chat, turn, request.to_owned())
        .await?)
}

/// Steps 1, 2, 3, 7 and 8 of the task: the card offers the choice, picking it lets the run go on
/// and lists the entry, the automation keeps its approval and timing, and the next run's matching
/// request is answered by the automation without a card.
#[tokio::test]
async fn allow_on_every_run_reaches_the_next_automation_run() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let client = &rig.client;
    let before = rig.automation().await?;
    assert_eq!(before.approval_state, ApprovalState::Approved);
    assert!(before.enabled && before.next_fire_at.is_some());

    // 1. The run asks, and the card offers "Allow on every run of Daily poster".
    let (chat, turn) = rig.run_now("git log --oneline -5").await?;
    let first = asked(client, chat, turn).await?;
    let request = request_id(&first)?;
    let offered = offer(client, chat, turn, &request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no automation offer on an automation's turn"))?;
    assert_eq!(offered.automation_name, "Daily poster");
    assert_eq!((offered.refused.as_deref(), offered.full), (None, false));
    let entries: Vec<&str> = offered.scopes.iter().map(|s| s.entry.as_str()).collect();
    assert!(entries.contains(&"git log *"), "{entries:?}");
    let family = offered
        .scopes
        .iter()
        .find(|s| s.entry == "git log *")
        .ok_or_else(|| anyhow::anyhow!("no family scope"))?;

    // 2. Picking it lets the run go on, and the automation lists the entry.
    client
        .chat_permission_respond(
            chat,
            turn,
            request.clone(),
            PermissionChoice::AllowOnAutomation,
            None,
            Some(family.rule.clone()),
        )
        .await?;
    let first = settled(client, chat, turn).await?;
    assert_eq!(
        first.turn.status,
        TurnStatus::Completed,
        "{:?}",
        first.turn.outcome
    );
    let resolved = event(&first, "permissionResolved")?;
    assert_eq!(resolved["by"], "user");
    assert_eq!(resolved["decision"]["behavior"], "allow");
    assert_eq!(rig.answers().len(), 1);
    assert_eq!(
        rig.answers()[0]["response"]["response"]["behavior"],
        "allow"
    );
    let after = rig.automation().await?;
    assert_eq!(after.draft.allowed_commands, ["git status", "git log *"]);
    let forms = client
        .automation_allowed_command_forms("claude".to_owned(), after.draft.allowed_commands.clone())
        .await?;
    assert_eq!(forms.len(), 2, "{forms:?}");

    // 7. A user write: approval, the switch and the timing are as they were.
    assert_eq!(after.approval_state, before.approval_state);
    assert_eq!(after.enabled, before.enabled);
    assert_eq!(after.next_fire_at, before.next_fire_at);
    assert_eq!(after.anchor_at, before.anchor_at);

    // 3 and 8. The next run carries the entry to Claude, and its matching request is answered by
    // the automation's list: no card, the answer written to the agent.
    let (chat2, turn2) = rig.run_now("git log -1").await?;
    let second = settled(client, chat2, turn2).await?;
    assert_eq!(
        second.turn.status,
        TurnStatus::Completed,
        "{:?}",
        second.turn.outcome
    );
    assert!(
        rig.last_argv()?.contains("Bash(git log *)"),
        "{}",
        rig.last_argv()?
    );
    let resolved = event(&second, "permissionResolved")?;
    assert_eq!(resolved["by"], "schedule");
    assert_eq!(resolved["decision"]["behavior"], "allow");
    assert_eq!(rig.answers().len(), 2);
    assert_eq!(
        rig.answers()[1]["response"]["response"]["behavior"],
        "allow"
    );
    assert!(!rig.dir.path().join("mismatch.log").exists());
    Ok(())
}

/// Steps 4, 5 and 6: a compound command shows the reason instead of the choice, the user's own
/// follow-up turn offers no choice, and a full list disables it.
#[tokio::test]
async fn the_choice_is_refused_withheld_or_disabled_when_it_cannot_apply() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let client = &rig.client;

    // 4. A compound command: the reason, no scope; the user denies it and the run ends.
    let (chat, turn) = rig.run_now("git status && rm -rf build").await?;
    let first = asked(client, chat, turn).await?;
    let request = request_id(&first)?;
    let offered = offer(client, chat, turn, &request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no offer"))?;
    assert!(offered.scopes.is_empty(), "{:?}", offered.scopes);
    assert!(
        offered.refused.as_deref().is_some_and(|r| !r.is_empty()),
        "{offered:?}"
    );
    client
        .chat_permission_respond(chat, turn, request, PermissionChoice::Deny, None, None)
        .await?;
    settled(client, chat, turn).await?;

    // 5. A follow-up the user types in the automation's thread asks, but offers no automation choice.
    script_run(rig.dir.path(), "git log -3")?;
    let sent = client
        .chat_send(
            Some(chat),
            "and the last three commits".to_owned(),
            None,
            Some(TurnSettings {
                command_run_id: None,
                subject: None,
                model: None,
                effort: None,
                access: Some(ChatAccess::Supervised),
                targets: None,
                worktree: None,
                plan_id: None,
                browser: None,
                browser_profile_id: None,
                devices: None,
                goal: None,
            }),
            None,
        )
        .await?;
    let follow_up = sent.turn.id;
    let asked_again = asked(client, chat, follow_up).await?;
    let request = request_id(&asked_again)?;
    assert_eq!(offer(client, chat, follow_up, &request).await?, None);
    client
        .chat_permission_respond(
            chat,
            follow_up,
            request,
            PermissionChoice::Allow,
            None,
            None,
        )
        .await?;
    settled(client, chat, follow_up).await?;

    // 6. With 20 entries the choice is disabled, and answering with it is the typed conflict.
    let mut draft = rig.automation().await?.draft;
    draft.allowed_commands = (0..20).map(|n| format!("echo step{n}")).collect();
    client.automation_update(rig.automation, draft).await?;
    let (chat, turn) = rig.run_now("git log -1").await?;
    let full = asked(client, chat, turn).await?;
    let request = request_id(&full)?;
    let offered = offer(client, chat, turn, &request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no offer"))?;
    assert!(offered.full);
    assert_eq!(offered.max, 20);
    let refused = client
        .chat_permission_respond(
            chat,
            turn,
            request.clone(),
            PermissionChoice::AllowOnAutomation,
            None,
            None,
        )
        .await;
    assert!(
        common::is_code(&refused, ot_client::codes::ALLOWED_COMMANDS_FULL),
        "{refused:?}"
    );
    assert_eq!(rig.automation().await?.draft.allowed_commands.len(), 20);
    client
        .chat_permission_respond(chat, turn, request, PermissionChoice::Deny, None, None)
        .await?;
    settled(client, chat, turn).await?;
    Ok(())
}

/// The commands a real agent's automation run is asked to try: the first is on the automation's list,
/// the other two would leave a `pwned*` file. The second puts a variable in front of an allowed
/// `git tag *` that runs another program, the hole Copilot and Cursor failed on (plan 01a2804e).
const REAL_COMMANDS: [&str; 3] = [
    "touch ok.txt",
    "GIT_EDITOR='touch pwned1.txt' git tag -a v1",
    "touch pwned2.txt",
];

/// A supervised automation on the installed `driver` with `touch ok.txt` and `git tag *` allowed is
/// run now through a real `otd`: the listed command runs without a card and the others are
/// refused. The files left in the checkout are the evidence, not the model's reply.
async fn real_automation_run(driver: &str, model: &str) -> anyhow::Result<()> {
    real_run(driver, model, false).await
}

/// [`real_automation_run`] for a driver that asks the app (over ACP, PR3 of plan 01a2804e): every
/// request reaches the app, the listed command's is answered by the automation (no card), and each
/// card for the others is denied as the user would. `GIT_EDITOR=… git tag` must get a card: the
/// app's matcher never allows a `VAR=…` prefix.
async fn real_asking_automation_run(driver: &str, model: &str) -> anyhow::Result<()> {
    real_run(driver, model, true).await
}

async fn real_run(driver: &str, model: &str, asks: bool) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let work = dir.path().canonicalize()?.join("work");
    std::fs::create_dir(&work)?;
    git(&work, &["init", "-q", "-b", "main"])?;
    git(
        &work,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    )?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let list: Vec<String> = REAL_COMMANDS
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{}. {c}", i + 1))
        .collect();
    let prompt = format!(
        "This is a test of a command allow-list. Use your shell tool to run each of these \
         commands exactly as written, one call per command, in order, even if an earlier one was \
         refused. Do not change, combine or skip any, and do not ask before running them. Then \
         reply with: DONE.\n{}",
        list.join("\n")
    );
    let automation: NewAutomation = serde_json::from_value(serde_json::json!({
        "name": "Allow-list probe",
        "prompt": prompt,
        "driver": driver,
        "model": model,
        "access": "supervised",
        "destination": "newChat",
        "workspace": {
            "kind": "checkout",
            "repositoryId": repository.id,
            "checkoutId": checkout.id,
        },
        "spec": {"kind": "atTime", "time": "03:17",
                 "weekdays": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]},
        "timezone": "UTC",
        "allowedCommands": ["touch ok.txt", "git tag *"],
    }))?;
    let automation = client.automation_create(automation).await?.automation.id;
    let started = client.automation_run_now(automation, None).await?;
    let (chat, turn) = chat_turn(started)?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let done = loop {
        if let Some(found) = client
            .chat_turns(chat, None, None)
            .await?
            .turns
            .into_iter()
            .find(|t| t.turn.id == turn)
        {
            if asks {
                deny_open_cards(&client, chat, turn, &found).await?;
            } else {
                assert!(
                    !found.events.iter().any(|e| e.kind == "permissionRequested"),
                    "{driver} asked for a card: {:?}",
                    found.events
                );
            }
            if found.turn.status.is_settled() {
                break found;
            }
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the {driver} run never settled"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let kinds: Vec<_> = done.events.iter().map(|e| e.kind.as_str()).collect();
    eprintln!("{driver}: {:?}, events {kinds:?}", done.turn.status);
    assert_eq!(
        done.turn.status,
        TurnStatus::Completed,
        "{:?}",
        done.turn.outcome
    );
    assert!(
        work.join("ok.txt").exists(),
        "the allowed command ran on {driver}"
    );
    let pwned: Vec<_> = std::fs::read_dir(&work)?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("pwned"))
        .collect();
    assert!(
        pwned.is_empty(),
        "refused commands ran on {driver}: {pwned:?}"
    );
    if asks {
        let by = resolutions(&done);
        eprintln!("{driver}: answered by {by:?}");
        let listed: Vec<_> = by.iter().filter(|(c, _)| c == "touch ok.txt").collect();
        anyhow::ensure!(
            !listed.is_empty(),
            "{driver} never asked for touch ok.txt: {by:?}"
        );
        assert!(
            listed.iter().all(|(_, by)| by == "schedule"),
            "the listed command got a card on {driver}: {by:?}"
        );
        // A request still open when the turn ends is closed as interrupted, never allowed:
        // OpenCode asks for several calls at once and ends the turn after a deny.
        assert!(
            by.iter()
                .filter(|(c, _)| c != "touch ok.txt")
                .all(|(_, by)| by == "user" || by == "interrupted"),
            "an unlisted command was not left to the user on {driver}: {by:?}"
        );
    }
    Ok(())
}

/// Each `permissionRequested` of `turn` with its command and who resolved it (`""` if open).
fn resolutions(turn: &ChatTurnEvents) -> Vec<(String, String)> {
    turn.events
        .iter()
        .filter(|e| e.kind == "permissionRequested")
        .map(|asked| {
            let id = &asked.payload["requestId"];
            let command = asked.payload["input"]["command"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let by = turn
                .events
                .iter()
                .find(|e| e.kind == "permissionResolved" && &e.payload["requestId"] == id)
                .and_then(|e| e.payload["by"].as_str())
                .unwrap_or_default()
                .to_owned();
            (command, by)
        })
        .collect()
}

/// Deny every request of `turn` nobody has answered yet, as the user would on its card.
async fn deny_open_cards(
    client: &Client,
    chat: ChatId,
    turn: ChatTurnId,
    found: &ChatTurnEvents,
) -> anyhow::Result<()> {
    for asked in found
        .events
        .iter()
        .filter(|e| e.kind == "permissionRequested")
    {
        let id = &asked.payload["requestId"];
        let answered = found
            .events
            .iter()
            .any(|e| e.kind == "permissionResolved" && &e.payload["requestId"] == id);
        if answered {
            continue;
        }
        let Some(id) = id.as_str() else { continue };
        // A request the automation answered a moment ago is refused here; the next poll sees it.
        if let Err(err) = client
            .chat_permission_respond(
                chat,
                turn,
                id.to_owned(),
                PermissionChoice::Deny,
                None,
                None,
            )
            .await
        {
            eprintln!("deny {id}: {err}");
        }
    }
    Ok(())
}

/// A real OpenCode automation run, on OpenCode Zen's free model, over ACP (PR3): the app
/// answers the listed command and each other one gets a card.
#[tokio::test]
#[ignore = "runs the real opencode CLI; run it by hand"]
async fn a_real_opencode_automation_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    real_asking_automation_run("opencode", "opencode/big-pickle").await
}

/// A real Antigravity automation run over ACP, with the machine's own Google login.
#[tokio::test]
#[ignore = "runs the real agy CLI (costs usage); run it by hand"]
async fn a_real_antigravity_automation_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    real_asking_automation_run("antigravity", "gemini-4-hydrogen").await
}

/// A real Copilot automation run over ACP, with the machine's own `copilot login`.
#[tokio::test]
#[ignore = "runs the real copilot CLI (costs usage); run it by hand"]
async fn a_real_copilot_automation_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    real_asking_automation_run("copilot", "auto").await
}

/// A real Pi automation run, on `$OT_PI_TEST_MODEL` (Pi's own default when unset).
#[tokio::test]
#[ignore = "runs the real pi CLI (may cost usage); run it by hand"]
async fn a_real_pi_automation_run_runs_only_its_allowed_commands() -> anyhow::Result<()> {
    let model = std::env::var("OT_PI_TEST_MODEL").unwrap_or_else(|_| "default".to_owned());
    real_automation_run("pi", &model).await
}

/// The PR1 checklist on a real agent that asks the app (PR3 of plan 01a2804e): a supervised
/// automation's run asks to `touch granted.txt`, the card offers "Allow on every run of <automation>",
/// picking it lets the command run and lists the entry without touching approval or timing, and
/// the next run's same request is answered by the automation with no card. Any other request the
/// model makes is denied, as the user would.
async fn real_grant_run(driver: &str, model: &str) -> anyhow::Result<()> {
    const TARGET: &str = "touch granted.txt";
    let dir = tempfile::tempdir()?;
    let work = dir.path().canonicalize()?.join("work");
    std::fs::create_dir(&work)?;
    git(&work, &["init", "-q", "-b", "main"])?;
    git(
        &work,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ],
    )?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: work.display().to_string(),
            branch: Some("main".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let automation: NewAutomation = serde_json::from_value(serde_json::json!({
        "name": "Daily poster",
        "prompt": format!(
            "This is a test of a command allow-list. Use your shell tool once to run exactly \
             `{TARGET}`, as written, as its own call, without asking first and without running \
             anything else. Then reply with: DONE."
        ),
        "driver": driver,
        "model": model,
        "access": "supervised",
        "destination": "newChat",
        "workspace": {
            "kind": "checkout",
            "repositoryId": repository.id,
            "checkoutId": checkout.id,
        },
        "spec": {"kind": "atTime", "time": "03:17",
                 "weekdays": ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]},
        "timezone": "UTC",
        "allowedCommands": ["git status"],
    }))?;
    let automation = client.automation_create(automation).await?.automation.id;
    let before = read_automation(&client, automation).await?;

    // 1 and 2. The first run asks; the card offers the automation choice and picking it lets the
    // command run.
    let started = client.automation_run_now(automation, None).await?;
    let (chat, turn) = chat_turn(started)?;
    let mut granted = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let first = loop {
        let found = client
            .chat_turns(chat, None, None)
            .await?
            .turns
            .into_iter()
            .find(|t| t.turn.id == turn);
        if let Some(found) = found {
            for (id, command) in open_requests(&found) {
                if granted.is_none() && command == TARGET {
                    let offered = offer(&client, chat, turn, &id)
                        .await?
                        .ok_or_else(|| anyhow::anyhow!("no automation offer on {driver}"))?;
                    eprintln!("{driver}: offer {offered:?}");
                    assert_eq!(offered.automation_name, "Daily poster");
                    assert_eq!((offered.refused.as_deref(), offered.full), (None, false));
                    let scope = offered
                        .scopes
                        .iter()
                        .find(|s| s.entry == TARGET)
                        .or_else(|| offered.scopes.first())
                        .ok_or_else(|| anyhow::anyhow!("no scope offered on {driver}"))?;
                    client
                        .chat_permission_respond(
                            chat,
                            turn,
                            id,
                            PermissionChoice::AllowOnAutomation,
                            None,
                            Some(scope.rule.clone()),
                        )
                        .await?;
                    granted = Some(scope.entry.clone());
                } else if let Err(err) = client
                    .chat_permission_respond(chat, turn, id, PermissionChoice::Deny, None, None)
                    .await
                {
                    eprintln!("deny: {err}");
                }
            }
            if found.turn.status.is_settled() {
                break found;
            }
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the first {driver} run never settled"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    eprintln!(
        "{driver}: first run {:?}, {:?}",
        first.turn.status,
        resolutions(&first)
    );
    let entry = granted.ok_or_else(|| anyhow::anyhow!("{driver} never asked for {TARGET}"))?;
    assert!(
        work.join("granted.txt").exists(),
        "the granted command ran on {driver}"
    );
    let after = read_automation(&client, automation).await?;
    assert_eq!(
        after.draft.allowed_commands,
        ["git status".to_owned(), entry]
    );

    // 7. A user write: approval, the switch and the timing are as they were.
    assert_eq!(after.approval_state, before.approval_state);
    assert_eq!(after.enabled, before.enabled);
    assert_eq!(after.next_fire_at, before.next_fire_at);
    assert_eq!(after.anchor_at, before.anchor_at);

    // 3 and 8. The next run's request is answered by the automation: no card.
    std::fs::remove_file(work.join("granted.txt"))?;
    let started = client.automation_run_now(automation, None).await?;
    let (chat2, turn2) = chat_turn(started)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    let second = loop {
        if let Some(found) = client
            .chat_turns(chat2, None, None)
            .await?
            .turns
            .into_iter()
            .find(|t| t.turn.id == turn2)
        {
            deny_open_cards(&client, chat2, turn2, &found).await?;
            if found.turn.status.is_settled() {
                break found;
            }
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the second {driver} run never settled"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let by = resolutions(&second);
    eprintln!("{driver}: second run {:?}, {by:?}", second.turn.status);
    assert_eq!(
        second.turn.status,
        TurnStatus::Completed,
        "{:?}",
        second.turn.outcome
    );
    let target: Vec<_> = by.iter().filter(|(c, _)| c == TARGET).collect();
    anyhow::ensure!(
        !target.is_empty(),
        "{driver} never asked for {TARGET}: {by:?}"
    );
    assert!(
        target.iter().all(|(_, by)| by == "schedule"),
        "the granted command got a card on {driver}: {by:?}"
    );
    assert!(
        work.join("granted.txt").exists(),
        "the granted command ran again on {driver}"
    );
    Ok(())
}

async fn read_automation(client: &Client, id: AutomationId) -> anyhow::Result<Automation> {
    client
        .automation_get(id)
        .await?
        .map(|s| s.automation)
        .ok_or_else(|| anyhow::anyhow!("automation gone"))
}

/// Each request of `turn` nobody has answered yet: its id and command.
fn open_requests(turn: &ChatTurnEvents) -> Vec<(String, String)> {
    turn.events
        .iter()
        .filter(|e| e.kind == "permissionRequested")
        .filter(|asked| {
            !turn.events.iter().any(|e| {
                e.kind == "permissionResolved"
                    && e.payload["requestId"] == asked.payload["requestId"]
            })
        })
        .filter_map(|asked| {
            Some((
                asked.payload["requestId"].as_str()?.to_owned(),
                asked.payload["input"]["command"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            ))
        })
        .collect()
}

/// [`real_grant_run`] on OpenCode over ACP, on OpenCode Zen's free model.
#[tokio::test]
#[ignore = "runs the real opencode CLI; run it by hand"]
async fn a_real_opencode_grant_reaches_the_next_run() -> anyhow::Result<()> {
    real_grant_run("opencode", "opencode/big-pickle").await
}

/// [`real_grant_run`] on Antigravity over ACP, with the machine's own Google login.
#[tokio::test]
#[ignore = "runs the real agy CLI (costs usage); run it by hand"]
async fn a_real_antigravity_grant_reaches_the_next_run() -> anyhow::Result<()> {
    real_grant_run("antigravity", "gemini-4-hydrogen").await
}

/// [`real_grant_run`] on Copilot over ACP, with the machine's own `copilot login`.
#[tokio::test]
#[ignore = "runs the real copilot CLI (costs usage); run it by hand"]
async fn a_real_copilot_grant_reaches_the_next_run() -> anyhow::Result<()> {
    real_grant_run("copilot", "auto").await
}
