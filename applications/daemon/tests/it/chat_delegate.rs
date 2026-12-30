//! Delegated subagents through a real `otd` (plan 01a2344c): `chat.delegate`, `chat.children`, the
//! permission ceiling and starting a chat in a new worktree.

use crate::common;
use std::time::Duration;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    ChatAccess, ChatId, ChatSubject, CheckoutId, CheckoutKind, ChildState, NewCheckout,
    NewRepository, RepositoryId, TurnStatus, WorkStatus,
};
use ot_client::{
    CHILD_STARTED_EVENT, ChildStarted, Client, DelegateTarget, NewWorktree, OtApiClient,
    TurnSettings, codes,
};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

/// What [`start`]'s stand-in claude writes in its folder once a turn has really started it.
const AGENT_STARTED: &str = "agent-started";

/// `otd` with a stand-in claude that blocks without a word: every turn sits `RUNNING`.
async fn start(dir: &std::path::Path) -> anyhow::Result<Daemon> {
    use std::os::unix::fs::PermissionsExt as _;
    let fake = dir.join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{}case \"$*\" in *--session-id*) : > '{}';; esac\nexec sleep 30\n",
            common::FAKE_CLI_PROBE,
            dir.join(AGENT_STARTED).display()
        ),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Daemon::start_with_env(dir, FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await
}

async fn checkout(
    client: &Client,
    path: &std::path::Path,
) -> anyhow::Result<(RepositoryId, CheckoutId)> {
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
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repository.id, checkout.id))
}

fn settings(access: Option<ChatAccess>, targets: Option<Vec<CheckoutId>>) -> Option<TurnSettings> {
    Some(TurnSettings {
        access,
        targets,
        ..TurnSettings::default()
    })
}

async fn wait_running(client: &Client, chat: ChatId) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        if turns.iter().any(|t| t.turn.status == TurnStatus::Running) {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "no turn started running"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Wait until the agent itself runs. A turn is `RUNNING` a little earlier, before `otd` has checked
/// that its agent is on, so a test that then turns the agent off must wait for this instead.
async fn wait_agent_started(dir: &std::path::Path) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    while !dir.join(AGENT_STARTED).exists() {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the agent never started"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_delegated_child_inherits_its_parent_and_never_exceeds_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (_, target) = checkout(&client, dir.path()).await?;

    let parent = client
        .chat_send(
            None,
            "Coordinate the release".to_owned(),
            None,
            settings(Some(ChatAccess::AutoAcceptEdits), Some(vec![target])),
            None,
        )
        .await?;
    wait_running(&client, parent.chat.id).await?;

    // The defaults are the parent's: driver, model, effort, access and checkout.
    let child = client
        .chat_delegate(
            parent.chat.id,
            "Write the changelog".to_owned(),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(child.chat.parent_chat_id, Some(parent.chat.id));
    assert_eq!(child.chat.driver, parent.chat.driver);
    assert_eq!(child.chat.model, parent.chat.model);
    assert_eq!(child.chat.access, ChatAccess::AutoAcceptEdits);
    assert_eq!(child.chat.targets, vec![target]);
    assert!(!child.queued);

    // The parent's running turn carries the child's card.
    let events = client.chat_turns(parent.chat.id, None, None).await?.turns;
    let card = events
        .iter()
        .flat_map(|t| &t.events)
        .find(|e| e.kind == CHILD_STARTED_EVENT)
        .ok_or_else(|| anyhow::anyhow!("no childStarted event on the parent"))?;
    assert_eq!(card.turn_id, Some(parent.turn.id));
    let started: ChildStarted = serde_json::from_value(card.payload.clone())?;
    assert_eq!(started.child_chat_id, child.chat.id);
    assert_eq!(started.target, DelegateTarget::SameCheckout);

    // The Agents list.
    let children = client.chat_children(parent.chat.id).await?;
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].item.chat.id, child.chat.id);
    assert!(matches!(
        children[0].state,
        ChildState::Running | ChildState::Idle
    ));

    // The ceiling: more than the parent is refused, on delegation and when the user types into the
    // child; less is fine.
    let above = client
        .chat_delegate(
            parent.chat.id,
            "Ship it".to_owned(),
            None,
            settings(Some(ChatAccess::FullAccess), None),
            None,
            None,
            None,
        )
        .await;
    assert!(is_code(&above, codes::INVALID), "{above:?}");
    let below = client
        .chat_delegate(
            parent.chat.id,
            "Read the docs".to_owned(),
            None,
            settings(Some(ChatAccess::Supervised), None),
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(below.chat.access, ChatAccess::Supervised);
    let typed = client
        .chat_send(
            Some(child.chat.id),
            "and the release notes".to_owned(),
            None,
            settings(Some(ChatAccess::FullAccess), None),
            None,
        )
        .await;
    assert!(is_code(&typed, codes::INVALID), "{typed:?}");

    // Targets are the delegation's `target`, and a machine is not available yet.
    let targets = client
        .chat_delegate(
            parent.chat.id,
            "x".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
            None,
            None,
        )
        .await;
    assert!(is_code(&targets, codes::INVALID));
    let machine = client
        .chat_delegate(
            parent.chat.id,
            "x".to_owned(),
            None,
            None,
            Some(DelegateTarget::Machine {
                machine: "studio".to_owned(),
            }),
            None,
            None,
        )
        .await;
    assert!(is_code(&machine, codes::INVALID));
    let unknown = client
        .chat_delegate(
            ChatId::new_v7(),
            "x".to_owned(),
            None,
            None,
            None,
            None,
            None,
        )
        .await;
    assert!(is_code(&unknown, codes::NOT_FOUND));
    Ok(())
}

/// A child's OpenThrottle toolsets (plan 01a28f12): the core only unless `toolsets` adds sets,
/// and never a set its parent does not have. A thread has every set, so it can give any.
#[tokio::test]
async fn a_delegated_childs_toolsets_never_exceed_its_parents() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (_, target) = checkout(&client, dir.path()).await?;
    let parent = client
        .chat_send(
            None,
            "Coordinate the release".to_owned(),
            None,
            settings(Some(ChatAccess::AutoAcceptEdits), Some(vec![target])),
            None,
        )
        .await?;
    let delegate = |parent: ChatId, toolsets: Option<&str>| {
        let client = &client;
        let toolsets = toolsets.map(str::to_owned);
        async move {
            client
                .chat_delegate(
                    parent,
                    "Triage the issues".to_owned(),
                    None,
                    None,
                    None,
                    None,
                    toolsets,
                )
                .await
        }
    };

    let unknown = delegate(parent.chat.id, Some("blog")).await;
    assert!(is_code(&unknown, codes::INVALID), "{unknown:?}");
    let given = delegate(parent.chat.id, Some("issues")).await?;
    let core = delegate(parent.chat.id, None).await?;
    // A grandchild gets only what its parent was given.
    assert!(delegate(given.chat.id, Some("issues")).await.is_ok());
    let notes = delegate(given.chat.id, Some("issues,notes")).await;
    assert!(is_code(&notes, codes::INVALID), "{notes:?}");
    let beyond = delegate(core.chat.id, Some("issues")).await;
    assert!(is_code(&beyond, codes::INVALID), "{beyond:?}");
    assert!(delegate(core.chat.id, Some("none")).await.is_ok());
    let message = format!("{beyond:?}");
    assert!(
        message.contains("the parent chat does not have issues itself"),
        "{message}"
    );
    Ok(())
}

#[tokio::test]
async fn a_new_chat_or_a_child_can_start_in_a_new_worktree() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (repository, target) = checkout(&client, dir.path()).await?;

    let worktree = |branch: Option<&str>| {
        Some(TurnSettings {
            worktree: Some(NewWorktree {
                repository_id: repository,
                base: None,
                branch: branch.map(str::to_owned),
                additional_repositories: Vec::new(),
                prepared: None,
            }),
            ..TurnSettings::default()
        })
    };
    // A new chat: it has no target until its first turn makes the worktree.
    let sent = client
        .chat_send(
            None,
            "Try the refactor".to_owned(),
            None,
            worktree(None),
            None,
        )
        .await?;
    assert!(sent.chat.targets.is_empty());

    // Never on an existing chat, never with targets, never for an unknown repository.
    let again = client
        .chat_send(
            Some(sent.chat.id),
            "more".to_owned(),
            None,
            worktree(None),
            None,
        )
        .await;
    assert!(is_code(&again, codes::INVALID));
    let mut both = worktree(None);
    if let Some(s) = both.as_mut() {
        s.targets = Some(vec![target]);
    }
    let both = client
        .chat_send(None, "x".to_owned(), None, both, None)
        .await;
    assert!(is_code(&both, codes::INVALID));
    let blank = client
        .chat_send(None, "x".to_owned(), None, worktree(Some("  ")), None)
        .await;
    assert!(is_code(&blank, codes::INVALID));

    // A child in a worktree of the parent's repository.
    let parent = client
        .chat_send(
            None,
            "Coordinate".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
        )
        .await?;
    let child = client
        .chat_delegate(
            parent.chat.id,
            "Try it on a branch".to_owned(),
            None,
            None,
            Some(DelegateTarget::NewWorktree {
                base: None,
                branch: Some("try/it".to_owned()),
            }),
            None,
            None,
        )
        .await?;
    assert!(child.chat.targets.is_empty());
    assert_eq!(child.chat.parent_chat_id, Some(parent.chat.id));
    Ok(())
}

async fn wait_status(client: &Client, chat: ChatId, want: TurnStatus) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        if turns.last().is_some_and(|t| t.turn.status == want) {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the latest turn never became {want}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn stopping_a_parent_stops_its_children_and_a_busy_parent_is_not_archived()
-> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (_, target) = checkout(&client, dir.path()).await?;
    let parent = client
        .chat_send(
            None,
            "Coordinate".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
        )
        .await?;
    let child = client
        .chat_delegate(
            parent.chat.id,
            "Work".to_owned(),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    let grandchild = client
        .chat_delegate(
            child.chat.id,
            "Help".to_owned(),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    wait_status(&client, grandchild.chat.id, TurnStatus::Running).await?;

    // The guard: neither archive nor delete while anything below runs.
    let archive = client.chat_archive(parent.chat.id, None).await;
    assert!(is_code(&archive, codes::CHILDREN_RUNNING), "{archive:?}");
    if let Err(ot_client::ClientError::Call(err)) = &archive {
        assert_eq!(
            ot_client::Conflict::from_error(err),
            Some(ot_client::Conflict::ChildrenRunning {
                chat_id: parent.chat.id,
                running: 2
            })
        );
    }

    // The cascade: stopping the parent stops both below it.
    client.chat_cancel(parent.chat.id).await?;
    wait_status(&client, parent.chat.id, TurnStatus::Cancelled).await?;
    wait_status(&client, child.chat.id, TurnStatus::Cancelled).await?;
    wait_status(&client, grandchild.chat.id, TurnStatus::Cancelled).await?;
    let children = client.chat_children(parent.chat.id).await?;
    assert_eq!(children[0].state, ChildState::Cancelled);

    // Archiving with cancelChildren stops a running child first.
    client
        .chat_send(Some(child.chat.id), "again".to_owned(), None, None, None)
        .await?;
    wait_status(&client, child.chat.id, TurnStatus::Running).await?;
    let archived = client.chat_archive(parent.chat.id, Some(true)).await?;
    assert!(archived.archived_at.is_some());
    wait_status(&client, child.chat.id, TurnStatus::Cancelled).await?;
    Ok(())
}

/// The stdout of the recorded `simple-turn` session, as the CLI would print it.
fn simple_turn_stdout() -> anyhow::Result<String> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude/simple-turn.ndjson");
    let mut out = String::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let frame: serde_json::Value = serde_json::from_str(line)?;
        if frame["channel"] == "stdout"
            && let Some(data) = frame["data"].as_str()
        {
            out.push_str(data.trim_end());
            out.push('\n');
        }
    }
    Ok(out)
}

async fn wait_task(
    client: &Client,
    task: ot_client::domain::TaskId,
    status: WorkStatus,
) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let found = client.task_get(task).await?.map(|t| t.status);
        if found == Some(status) {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the task stayed {found:?}, not {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn a_child_bound_to_a_task_starts_it_and_its_subject_is_the_task() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (_, target) = checkout(&client, dir.path()).await?;
    let (plan, tasks) = common::plan_with_tasks(&client, 2).await?;
    let parent = client
        .chat_send(
            None,
            "Coordinate".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
        )
        .await?;

    let child = client
        .chat_delegate(
            parent.chat.id,
            "Do task 0".to_owned(),
            None,
            None,
            None,
            Some(tasks[0].id),
            None,
        )
        .await?;
    assert_eq!(
        child.turn.subject,
        Some(ChatSubject {
            plan_id: plan.id,
            task_id: Some(tasks[0].id)
        })
    );
    assert_eq!(child.chat.title, "task 0");
    // The stand-in never finishes, so the task stays started.
    wait_task(&client, tasks[0].id, WorkStatus::InProgress).await?;

    // A subject naming another task, or a task that does not exist, is refused.
    let other = client
        .chat_delegate(
            parent.chat.id,
            "Do task 0".to_owned(),
            None,
            Some(TurnSettings {
                subject: Some(ChatSubject {
                    plan_id: plan.id,
                    task_id: Some(tasks[1].id),
                }),
                ..TurnSettings::default()
            }),
            None,
            Some(tasks[0].id),
            None,
        )
        .await;
    assert!(is_code(&other, codes::INVALID), "{other:?}");
    let missing = client
        .chat_delegate(
            parent.chat.id,
            "Do it".to_owned(),
            None,
            None,
            None,
            Some(ot_client::domain::TaskId::new_v7()),
            None,
        )
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");
    let untouched = client.task_get(tasks[1].id).await?.map(|t| t.status);
    assert_ne!(untouched, Some(WorkStatus::InProgress));
    Ok(())
}

#[tokio::test]
async fn a_child_bound_to_a_task_completes_it_on_a_clean_finish() -> anyhow::Result<()> {
    let (task, summary) = delegate_with_reply("pong", WorkStatus::Completed).await?;
    assert_eq!(task.summary.as_deref(), Some(summary.as_str()));
    assert!(summary.contains("pong"), "{summary}");
    Ok(())
}

#[tokio::test]
async fn a_child_that_replies_blocked_leaves_its_task_blocked() -> anyhow::Result<()> {
    let (_, summary) = delegate_with_reply(
        "BLOCKED: no access to the staging database",
        WorkStatus::Blocked,
    )
    .await?;
    assert!(
        summary.starts_with("BLOCKED: no access to the staging database"),
        "{summary}"
    );
    Ok(())
}

/// Delegate a task to a child whose recorded reply says `reply`; the task's end state and summary.
async fn delegate_with_reply(
    reply: &str,
    want: WorkStatus,
) -> anyhow::Result<(ot_client::domain::Task, String)> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("plain.out"),
        simple_turn_stdout()?.replace("pong", reply),
    )?;
    let fake = dir.path().join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{}cat '{}'\n",
            common::FAKE_CLI_PROBE,
            dir.path().join("plain.out").display()
        ),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    let otd =
        Daemon::start_with_env(dir.path(), FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await?;
    let client = otd.unix().await?;
    let (_, target) = checkout(&client, dir.path()).await?;
    let (_, tasks) = common::plan_with_tasks(&client, 1).await?;
    let parent = client
        .chat_send(
            None,
            "Coordinate".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
        )
        .await?;
    let child = client
        .chat_delegate(
            parent.chat.id,
            "Do the task".to_owned(),
            None,
            None,
            None,
            Some(tasks[0].id),
            None,
        )
        .await?;
    wait_status(&client, child.chat.id, TurnStatus::Completed).await?;
    wait_task(&client, tasks[0].id, want).await?;
    let task = client
        .task_get(tasks[0].id)
        .await?
        .expect("the task exists");
    let summary = task.summary.clone().unwrap_or_default();
    Ok((task, summary))
}

#[tokio::test]
async fn an_agent_that_is_off_is_refused_where_the_turn_is_asked_for() -> anyhow::Result<()> {
    use ot_client::domain::{SettingKey, SettingsScope};

    let dir = tempfile::tempdir()?;
    let otd = start(dir.path()).await?;
    let client = otd.unix().await?;
    let (repository, target) = checkout(&client, dir.path()).await?;
    let parent = client
        .chat_send(
            None,
            "Coordinate".to_owned(),
            None,
            settings(None, Some(vec![target])),
            None,
        )
        .await?;
    wait_agent_started(dir.path()).await?;
    let scope = SettingsScope::Repository(repository);
    let off = serde_json::json!({ "claude": false });
    client
        .settings_set(scope, SettingKey::AgentsEnabled, off)
        .await?;

    let delegate = || {
        client.chat_delegate(
            parent.chat.id,
            "Write the changelog".to_owned(),
            None,
            None,
            None,
            None,
            None,
        )
    };
    let refused = delegate().await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    let said = format!("{refused:?}");
    assert!(
        said.contains("is turned off for the repository app"),
        "{said}"
    );
    let refused = client
        .chat_send(Some(parent.chat.id), "more".to_owned(), None, None, None)
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert!(client.chat_children(parent.chat.id).await?.is_empty());
    // The turn that was running goes on.
    let turns = client.chat_turns(parent.chat.id, None, None).await?.turns;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].turn.status, TurnStatus::Running);

    // In another repository it still starts.
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere)?;
    let (_, other) = checkout(&client, &elsewhere).await?;
    client
        .chat_send(
            None,
            "Elsewhere".to_owned(),
            None,
            settings(None, Some(vec![other])),
            None,
        )
        .await?;
    let known = client.chat_agents_off().await?;
    assert!(known.global.is_empty());
    assert_eq!(known.repositories[0].off[0].driver, "claude");

    client
        .settings_clear(scope, SettingKey::AgentsEnabled)
        .await?;
    delegate().await?;
    Ok(())
}
