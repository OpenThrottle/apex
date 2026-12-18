//! "Allow on every run of <schedule>" (plan 01a2804e) through a real `otd`, its scheduler and runner,
//! and a stand-in `claude`: a supervised Claude schedule is run now, its run asks to run a shell
//! command, the user answers with the schedule choice, and the next run is answered from the
//! schedule's list without a card. The stand-in plays `fixtures/replays/claude/permission-prompt-allow`
//! with the command of each run put in, logs its argv and every answer the daemon writes back.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use crate::common::{self, Daemon, Timing};
use ot_agents::replay::Recording;
use ot_client::domain::{
    ApprovalState, ChatAccess, ChatId, ChatTurnId, CheckoutKind, NewCheckout, NewRepository,
    NewSchedule, PermissionChoice, Schedule, ScheduleId, TurnStatus,
};
use ot_client::{ChatTurnEvents, Client, OtApiClient, ScheduleGrantOffer, TurnSettings};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// The recorded command, replaced by each run's own.
const RECORDED: &str = "echo hello > out.txt";

struct Rig {
    dir: tempfile::TempDir,
    _otd: Daemon,
    client: Client,
    schedule: ScheduleId,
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
        let schedule: NewSchedule = serde_json::from_value(serde_json::json!({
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
        let schedule = client.scheduling_create(schedule).await?.schedule.id;
        Ok(Self {
            dir,
            _otd: otd,
            client,
            schedule,
        })
    }

    async fn schedule(&self) -> anyhow::Result<Schedule> {
        Ok(self
            .client
            .scheduling_get(self.schedule)
            .await?
            .ok_or_else(|| anyhow::anyhow!("schedule gone"))?
            .schedule)
    }

    /// Run the schedule now, its run asking to run `command`; the chat and turn.
    async fn run_now(&self, command: &str) -> anyhow::Result<(ChatId, ChatTurnId)> {
        script_run(self.dir.path(), command)?;
        let started = self.client.scheduling_run_now(self.schedule).await?;
        Ok((started.chat.id, started.turn.id))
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
) -> anyhow::Result<Option<ScheduleGrantOffer>> {
    Ok(client
        .chat_permission_schedule_offer(chat, turn, request.to_owned())
        .await?)
}

/// Steps 1, 2, 3, 7 and 8 of the task: the card offers the choice, picking it lets the run go on
/// and lists the entry, the schedule keeps its approval and timing, and the next run's matching
/// request is answered by the schedule without a card.
#[tokio::test]
async fn allow_on_every_run_reaches_the_next_scheduled_run() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let client = &rig.client;
    let before = rig.schedule().await?;
    assert_eq!(before.approval_state, ApprovalState::Approved);
    assert!(before.enabled && before.next_fire_at.is_some());

    // 1. The run asks, and the card offers "Allow on every run of Daily poster".
    let (chat, turn) = rig.run_now("git log --oneline -5").await?;
    let first = asked(client, chat, turn).await?;
    let request = request_id(&first)?;
    let offered = offer(client, chat, turn, &request)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no schedule offer on a scheduled turn"))?;
    assert_eq!(offered.schedule_name, "Daily poster");
    assert_eq!((offered.refused.as_deref(), offered.full), (None, false));
    let entries: Vec<&str> = offered.scopes.iter().map(|s| s.entry.as_str()).collect();
    assert!(entries.contains(&"git log *"), "{entries:?}");
    let family = offered
        .scopes
        .iter()
        .find(|s| s.entry == "git log *")
        .ok_or_else(|| anyhow::anyhow!("no family scope"))?;

    // 2. Picking it lets the run go on, and the schedule lists the entry.
    client
        .chat_permission_respond(
            chat,
            turn,
            request.clone(),
            PermissionChoice::AllowOnSchedule,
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
    let after = rig.schedule().await?;
    assert_eq!(after.draft.allowed_commands, ["git status", "git log *"]);
    let forms = client
        .scheduling_allowed_command_forms("claude".to_owned(), after.draft.allowed_commands.clone())
        .await?;
    assert_eq!(forms.len(), 2, "{forms:?}");

    // 7. A user write: approval, the switch and the timing are as they were.
    assert_eq!(after.approval_state, before.approval_state);
    assert_eq!(after.enabled, before.enabled);
    assert_eq!(after.next_fire_at, before.next_fire_at);
    assert_eq!(after.anchor_at, before.anchor_at);

    // 3 and 8. The next run carries the entry to Claude, and its matching request is answered by
    // the schedule's list: no card, the answer written to the agent.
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

    // 5. A follow-up the user types in the schedule's thread asks, but offers no schedule choice.
    script_run(rig.dir.path(), "git log -3")?;
    let sent = client
        .chat_send(
            Some(chat),
            "and the last three commits".to_owned(),
            None,
            Some(TurnSettings {
                subject: None,
                model: None,
                effort: None,
                access: Some(ChatAccess::Supervised),
                targets: None,
                worktree: None,
                plan_id: None,
                browser: None,
                browser_profile_id: None,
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
    let mut draft = rig.schedule().await?.draft;
    draft.allowed_commands = (0..20).map(|n| format!("echo step{n}")).collect();
    client.scheduling_update(rig.schedule, draft).await?;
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
            PermissionChoice::AllowOnSchedule,
            None,
            None,
        )
        .await;
    assert!(
        common::is_code(&refused, ot_client::codes::ALLOWED_COMMANDS_FULL),
        "{refused:?}"
    );
    assert_eq!(rig.schedule().await?.draft.allowed_commands.len(), 20);
    client
        .chat_permission_respond(chat, turn, request, PermissionChoice::Deny, None, None)
        .await?;
    settled(client, chat, turn).await?;
    Ok(())
}
