//! Command automations, and what a command run saves: steps, questions and the chats it started
//! (plan 735b50a9).

use ot_store::domain::{
    AnsweredBy, ApprovalState, AutomationAction, AutomationDraft, AutomationId, AutomationRunId,
    AutomationRunStatus, AutomationRunTrigger, AutomationSpec, ChatAccess, ChatListView,
    CheckoutId, CheckoutKind, CommandAnswer, CommandStepFailure, IfInterrupted,
    MAX_STEP_OUTPUT_BYTES, NewAutomation, NewChat, NewChatTurn, NewCheckout, NewCommandQuestion,
    NewRepository, Overlap, PermissionAnswer, PermissionResolvedBy, RepositoryId, UnixMillis,
    Workspace,
};
use ot_store::{CommandEnd, Store, StoreError, WaitingFire};
use sqlx::SqlitePool;

const NOW: UnixMillis = UnixMillis(1_796_126_400_000);

struct World {
    _dir: tempfile::TempDir,
    store: Store,
    pool: SqlitePool,
    repository: RepositoryId,
    checkout: CheckoutId,
}

async fn world() -> anyhow::Result<World> {
    let dir = tempfile::tempdir()?;
    let pool = ot_store::open_pool(&dir.path().join("otd.db")).await?;
    let store = Store::from_pool(pool.clone());
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
        })
        .await?
        .id;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository,
            kind: CheckoutKind::Primary,
            path: "/work/apex".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;
    Ok(World {
        _dir: dir,
        store,
        pool,
        repository,
        checkout,
    })
}

impl World {
    fn worktree(&self) -> Workspace {
        Workspace::NewWorktree {
            repository_id: self.repository,
            base_branch: None,
            additional_repositories: Vec::new(),
        }
    }

    /// A command as a client sends it, with none of a prompt's fields.
    fn draft(&self) -> anyhow::Result<AutomationDraft> {
        Ok(serde_json::from_value(serde_json::json!({
            "name": "Build",
            "action": { "kind": "command", "command": "make" },
            "workspace": {
                "kind": "checkout",
                "repositoryId": self.repository,
                "checkoutId": self.checkout,
            },
            "spec": { "kind": "interval", "every": 30, "unit": "minutes" },
            "timezone": "UTC",
        }))?)
    }

    fn new_automation(&self) -> anyhow::Result<NewAutomation> {
        Ok(NewAutomation {
            id: None,
            draft: self.draft()?,
            enabled: true,
            imported_cron: None,
            idempotency_key: Some("key".to_owned()),
        })
    }

    /// A run row of `automation`; a prompt's when `command` is none.
    async fn run(
        &self,
        automation: AutomationId,
        command: Option<&str>,
    ) -> anyhow::Result<AutomationRunId> {
        let id = AutomationRunId::new_v7();
        sqlx::query(
            "INSERT INTO automation_runs (id, automation_id, trigger, status, scheduled_for,
                                        created_at, started_at, command)
             VALUES (?1, ?2, 'schedule', 'RUNNING', 1, 1, 1, ?3)",
        )
        .bind(id.to_string())
        .bind(automation.to_string())
        .bind(command)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

fn invalid<T: std::fmt::Debug>(result: Result<T, StoreError>) -> String {
    match result {
        Err(StoreError::Invalid(reason)) => reason,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

#[tokio::test]
async fn a_command_automation_is_stored_whole_and_does_not_run_as_a_prompt() -> anyhow::Result<()> {
    let w = world().await?;
    let mut new = w.new_automation()?;
    new.draft.workspace = w.worktree();
    new.draft.overlap = Overlap::Parallel { limit: 3 };
    new.draft.if_interrupted = IfInterrupted::Resume;
    new.draft.agent_access = ChatAccess::AutoAcceptEdits;
    new.draft.timeout_minutes = 1440;
    let made = w.store.create_automation(new.clone(), NOW).await?;
    assert_eq!(made.draft, new.draft);
    let copy = w.store.duplicate_automation(made.id, NOW).await?;
    let renamed = AutomationDraft {
        name: copy.draft.name.clone(),
        ..new.draft.clone()
    };
    assert_eq!(copy.draft, renamed);
    let queued = AutomationDraft {
        overlap: Overlap::Queue,
        ..new.draft
    };
    let updated = w
        .store
        .update_automation(made.id, queued.clone(), NOW)
        .await?;
    assert_eq!(updated.draft, queued);
    assert!(updated.enabled, "the user's own needs no approval");

    // The prompt's fire refuses it rather than send an agent an empty prompt.
    let fired = w
        .store
        .fire_automation(made.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await;
    assert!(invalid(fired).contains("command"));
    assert_eq!(w.store.open_automation_runs().await?, []);
    Ok(())
}

#[tokio::test]
async fn a_fired_command_goes_from_queued_to_settled_once_with_no_chat() -> anyhow::Result<()> {
    let w = world().await?;
    let made = w.store.create_automation(w.new_automation()?, NOW).await?;
    let fire = async || {
        w.store
            .fire_command(
                made.id,
                AutomationRunId::new_v7(),
                AutomationRunTrigger::RunNow,
                NOW,
                NOW,
            )
            .await
    };
    let at = |seconds: i64| UnixMillis(NOW.0 + seconds * 1000);
    let end = |status, exit_code, outcome: Option<&str>| CommandEnd {
        status,
        exit_code,
        outcome: outcome.map(str::to_owned),
    };

    let fired = fire().await?;
    assert_eq!(fired.worktree, None);
    let run = fired.run;
    assert_eq!(run.status, AutomationRunStatus::Queued);
    assert_eq!((run.chat_id, run.turn_id), (None, None));
    assert_eq!(run.checkout_path.as_deref(), Some("/work/apex"));
    assert_eq!(
        run.command.as_ref().map(|c| c.command.as_str()),
        Some("make")
    );
    assert!(w.store.start_command_run(run.id, "/logs/a", at(1)).await?);
    assert!(!w.store.start_command_run(run.id, "/logs/b", at(2)).await?);
    w.store.set_command_process(run.id, 42, at(1)).await?;
    let failed = end(
        AutomationRunStatus::Failed,
        Some(2),
        Some("exited with code 2"),
    );
    assert!(w.store.settle_command_run(run.id, &failed, at(3)).await?);
    let late = end(AutomationRunStatus::Completed, Some(0), None);
    assert!(!w.store.settle_command_run(run.id, &late, at(4)).await?);
    let run = w.store.get_automation_run(run.id).await?.expect("the run");
    assert_eq!(run.status, AutomationRunStatus::Failed);
    assert_eq!(run.outcome.as_deref(), Some("exited with code 2"));
    assert_eq!(
        (run.started_at, run.finished_at),
        (Some(at(1)), Some(at(3)))
    );
    let command = run.command.expect("a command");
    assert_eq!((command.pid, command.exit_code), (Some(42), Some(2)));
    assert_eq!(command.log_path.as_deref(), Some("/logs/a"));

    // A timeout is written first; the failure that follows keeps it.
    let slow = fire().await?.run;
    assert!(w.store.start_command_run(slow.id, "/logs/c", at(5)).await?);
    w.store.time_out_automation_run(slow.id, 60).await?;
    let stopped = end(AutomationRunStatus::Failed, None, None);
    assert!(w.store.settle_command_run(slow.id, &stopped, at(6)).await?);
    let slow = w.store.get_automation_run(slow.id).await?.expect("the run");
    assert_eq!(slow.outcome.as_deref(), Some("timed out after 60 minutes"));

    // One cancelled before it started never starts.
    let queued = fire().await?.run;
    let cancelled = end(AutomationRunStatus::Cancelled, None, None);
    assert!(
        w.store
            .settle_command_run(queued.id, &cancelled, at(7))
            .await?
    );
    assert!(
        !w.store
            .start_command_run(queued.id, "/logs/d", at(8))
            .await?
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_fires_only_an_approved_command_of_its_own() -> anyhow::Result<()> {
    let w = world().await?;
    let as_agent = async |id| {
        w.store
            .fire_command_as_agent(
                id,
                AutomationRunId::new_v7(),
                AutomationRunTrigger::RunNow,
                NOW,
                NOW,
            )
            .await
    };
    let users = w.store.create_automation(w.new_automation()?, NOW).await?;
    assert!(as_agent(users.id).await.is_err(), "the user's own");
    let mut new = w.new_automation()?;
    new.idempotency_key = Some("agent".to_owned());
    let pending = w.store.create_automation_as_agent(new, NOW).await?;
    assert!(as_agent(pending.id).await.is_err(), "not approved");
    let fired = w
        .store
        .fire_command(
            pending.id,
            AutomationRunId::new_v7(),
            AutomationRunTrigger::RunNow,
            NOW,
            NOW,
        )
        .await;
    assert!(fired.is_err(), "nor by the user before they approve it");
    assert_eq!(w.store.open_automation_runs().await?, []);
    Ok(())
}

#[tokio::test]
async fn changing_what_was_approved_of_an_agents_command_asks_again() -> anyhow::Result<()> {
    let w = world().await?;
    let made = w
        .store
        .create_automation_as_agent(w.new_automation()?, NOW)
        .await?;
    assert_eq!(made.approval_state, ApprovalState::Pending);
    assert!(!made.enabled);
    let base = made.draft.clone();

    let change = |edit: fn(&mut AutomationDraft, &World)| {
        let mut draft = base.clone();
        edit(&mut draft, &w);
        draft
    };
    let edits = [
        change(|draft, _| {
            draft.action = AutomationAction::Command {
                command: "make install".to_owned(),
            };
        }),
        change(|draft, _| {
            draft.spec = AutomationSpec::Cron {
                expression: "0 9 * * *".to_owned(),
            };
        }),
        change(|draft, _| draft.timezone = "Europe/London".to_owned()),
        change(|draft, w| draft.workspace = w.worktree()),
        change(|draft, _| {
            draft.action = AutomationAction::Prompt;
            draft.prompt = "Look".to_owned();
            draft.driver = "claude".to_owned();
            draft.timeout_minutes = 15;
        }),
    ];
    for edit in edits {
        // Back to the draft that was approved, then the edit, by a person.
        w.store
            .update_automation(made.id, base.clone(), NOW)
            .await?;
        assert!(w.store.approve_automation(made.id, NOW).await?.enabled);
        let edited = w
            .store
            .update_automation(made.id, edit.clone(), NOW)
            .await?;
        assert_eq!(edited.approval_state, ApprovalState::Pending, "{edit:?}");
        assert!(!edited.enabled && edited.next_fire_at.is_none());
    }

    w.store
        .update_automation(made.id, base.clone(), NOW)
        .await?;
    w.store.approve_automation(made.id, NOW).await?;
    let renamed = change(|draft, _| draft.name = "Nightly build".to_owned());
    let edited = w
        .store
        .update_automation(made.id, renamed.clone(), NOW)
        .await?;
    assert_eq!(edited.approval_state, ApprovalState::Approved);
    assert!(edited.enabled, "a new name runs the same thing");
    // Any edit by an agent asks again.
    let edited = w
        .store
        .update_automation_as_agent(made.id, renamed, NOW)
        .await?;
    assert_eq!(edited.approval_state, ApprovalState::Pending);

    // Nor may an agent hand its script's agents full access.
    let mut full = w.new_automation()?;
    full.draft.agent_access = ChatAccess::FullAccess;
    assert!(w.store.create_automation_as_agent(full, NOW).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_waiting_command_run_is_open_and_reads_back() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let id = w.run(automation, Some("make")).await?;
    sqlx::query(
        "UPDATE automation_runs SET status = 'WAITING', waiting_since = 50, paused_ms = 5, pid = 42,
                process_started_at = 2, exit_code = -1, resume_count = 2, log_path = '/l'",
    )
    .execute(&w.pool)
    .await?;
    let run = w
        .store
        .open_automation_run(automation)
        .await?
        .expect("open");
    assert_eq!((run.id, run.status), (id, AutomationRunStatus::Waiting));
    let command = run.command.as_ref().expect("a command run");
    assert_eq!(command.command, "make");
    assert_eq!(command.pid, Some(42));
    assert_eq!(command.process_started_at, Some(UnixMillis(2)));
    assert_eq!(command.exit_code, Some(-1));
    assert_eq!(command.resume_count, 2);
    assert_eq!(command.log_path.as_deref(), Some("/l"));
    assert_eq!(run.running_ms(UnixMillis(1_000)), Some(44));

    // A prompt's run cannot wait.
    let prompt = w.run(automation, None).await?;
    let waits = sqlx::query(
        "UPDATE automation_runs SET status = 'WAITING', waiting_since = 1 WHERE id = ?1",
    )
    .bind(prompt.to_string())
    .execute(&w.pool)
    .await;
    assert!(waits.is_err());
    Ok(())
}

#[tokio::test]
async fn a_step_is_saved_once_per_run() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let run = w.run(automation, Some("make")).await?;
    let store = &w.store;
    let saved = store
        .save_command_step(run, "build", "make build", b"ok\xff", false, NOW)
        .await?;
    assert_eq!(
        store.get_command_step(run, "build").await?,
        Some(saved.clone())
    );
    assert_eq!(saved.output, b"ok\xff");
    let again = store
        .save_command_step(run, "build", "make other", b"", false, NOW)
        .await;
    assert!(invalid(again).contains("build"));
    // The database refuses it by itself.
    let raw = sqlx::query(
        "INSERT INTO automation_run_steps (run_id, name, command, output, finished_at)
         VALUES (?1, 'build', 'x', x'', 1)",
    )
    .bind(run.to_string())
    .execute(&w.pool)
    .await
    .expect_err("a second step of the name");
    assert!(
        raw.as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
    );
    assert_eq!(store.get_command_step(run, "build").await?, Some(saved));

    // The same name in another run is another step, and a long output is cut.
    let other = w.run(automation, Some("make")).await?;
    let long = vec![b'x'; MAX_STEP_OUTPUT_BYTES + 1];
    let cut = store
        .save_command_step(other, "build", "make", &long, false, NOW)
        .await?;
    assert!(cut.output_truncated && cut.output.len() == MAX_STEP_OUTPUT_BYTES);

    let prompt = w.run(automation, None).await?;
    let refused = store
        .save_command_step(prompt, "a", "b", b"", false, NOW)
        .await;
    assert!(matches!(refused, Err(StoreError::NotFound(_))));
    Ok(())
}

#[tokio::test]
async fn a_steps_failure_is_kept_until_it_finishes_and_a_changed_one_marks_the_run()
-> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let run = w.run(automation, Some("make")).await?;
    let store = &w.store;
    let mut failure = CommandStepFailure {
        run_id: run,
        name: "build".to_owned(),
        command: "make".to_owned(),
        exit_code: 7,
        failed_at: NOW,
    };
    store.record_step_failure(&failure).await?;
    failure.exit_code = 137;
    store.record_step_failure(&failure).await?;
    assert_eq!(store.command_step_failures(run).await?, vec![failure]);
    assert_eq!(store.get_command_step(run, "build").await?, None);
    // Cut before it came here.
    let saved = store
        .save_command_step(run, "build", "make", b"ok", true, NOW)
        .await?;
    assert!(saved.output_truncated);
    assert_eq!(store.command_step_failures(run).await?, vec![]);

    store.mark_step_changed(run, "build").await?;
    let end = CommandEnd {
        status: AutomationRunStatus::Failed,
        exit_code: None,
        outcome: None,
    };
    assert!(store.settle_command_run(run, &end, NOW).await?);
    let settled = store.get_automation_run(run).await?.expect("the run");
    assert!(settled.outcome.is_some_and(|o| o.contains("\"build\"")));
    let command = settled.command.expect("a command run");
    assert_eq!(command.changed_step.as_deref(), Some("build"));
    Ok(())
}

#[tokio::test]
async fn a_question_is_answered_once_with_one_of_its_choices() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let run = w.run(automation, Some("make")).await?;
    let store = &w.store;
    let ask = |name: &str, deadline| NewCommandQuestion {
        run_id: run,
        name: name.to_owned(),
        title: "Ship it?".to_owned(),
        choices: vec!["yes".to_owned(), "no".to_owned()],
        deadline,
    };
    let answer = |choice: &str| CommandAnswer {
        choice: choice.to_owned(),
        note: Some("after lunch".to_owned()),
        answered_at: UnixMillis(NOW.0 + 10),
        answered_by: AnsweredBy::Phone,
    };
    store.ask_command_question(ask("ship", None), NOW).await?;
    let twice = store.ask_command_question(ask("ship", None), NOW).await;
    assert!(invalid(twice).contains("ship"));
    let mut empty = ask("empty", None);
    empty.choices.clear();
    invalid(store.ask_command_question(empty, NOW).await);

    let wrong = store.answer_command_question(run, "ship", answer("maybe"));
    assert!(invalid(wrong.await).contains("maybe"));
    let done = store
        .answer_command_question(run, "ship", answer("yes"))
        .await?;
    assert_eq!(done.answer, Some(answer("yes")));
    let late = store.answer_command_question(run, "ship", answer("no"));
    assert!(invalid(late.await).contains("already"));
    assert_eq!(store.command_questions(run).await?, [done]);

    let soon = Some(UnixMillis(NOW.0 + 10));
    store.ask_command_question(ask("timed", soon), NOW).await?;
    let timed = store.answer_command_question(run, "timed", answer("yes"));
    assert!(invalid(timed.await).contains("timed out"));

    // Only what can still be answered is listed.
    store.ask_command_question(ask("later", None), NOW).await?;
    let names = async |at: i64| -> anyhow::Result<Vec<String>> {
        let open = store.open_command_questions(None, UnixMillis(at)).await?;
        Ok(open.into_iter().map(|q| q.question.question.name).collect())
    };
    assert_eq!(names(NOW.0 + 9).await?, ["later", "timed"]);
    assert_eq!(names(NOW.0 + 10).await?, ["later"]);
    let end = CommandEnd {
        status: AutomationRunStatus::Cancelled,
        exit_code: None,
        outcome: None,
    };
    store.settle_command_run(run, &end, NOW).await?;
    assert!(names(NOW.0).await?.is_empty());
    let ended = store.answer_command_question(run, "later", answer("yes"));
    assert!(invalid(ended.await).contains("has ended"));
    Ok(())
}

#[tokio::test]
async fn time_spent_waiting_is_added_up() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let run = w.run(automation, Some("make")).await?;
    let at = |ms| UnixMillis(NOW.0 + ms);
    assert!(!w.store.set_command_waiting(run, false, at(0)).await?);
    for (from, to) in [(10, 30), (50, 55)] {
        assert!(w.store.set_command_waiting(run, true, at(from)).await?);
        assert!(!w.store.set_command_waiting(run, true, at(from + 1)).await?);
        assert!(w.store.set_command_waiting(run, false, at(to)).await?);
    }
    let run = w.store.get_automation_run(run).await?.expect("the run");
    assert_eq!(run.status, AutomationRunStatus::Running);
    let command = run.command.expect("a command run");
    assert_eq!((command.paused_ms, command.waiting_since), (25, None));
    Ok(())
}

fn thread(title: &str, access: ChatAccess) -> NewChat {
    NewChat {
        id: None,
        title: title.to_owned(),
        title_set_by_user: true,
        driver: "claude".to_owned(),
        model: None,
        effort: None,
        access,
        targets: Vec::new(),
    }
}

#[tokio::test]
async fn a_scripts_chat_is_on_its_run_and_listed_only_while_it_needs_the_user() -> anyhow::Result<()>
{
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let run = w.run(automation, Some("make")).await?;
    let own = w
        .store
        .create_chat(thread("Mine", ChatAccess::Supervised))
        .await?;
    let made = w
        .store
        .create_command_run_chat(thread("Fix", ChatAccess::Supervised), run)
        .await?;
    // What its agent delegates is the run's too.
    let child = w
        .store
        .create_child_chat(thread("Part", ChatAccess::Supervised), made.id)
        .await?;
    assert_eq!(
        w.store.command_run_chats(run).await?,
        [made.id, child.id],
        "and not the user's own"
    );

    let listed = async || -> anyhow::Result<_> {
        let page = w.store.page_chats(None, 10, ChatListView::Active).await?;
        let states = w.store.count_chat_states(None, None, None).await?;
        let ids: Vec<_> = page.items.iter().map(|chat| chat.id).collect();
        assert_eq!(states.active as usize, ids.len());
        assert_eq!(w.store.count_chats().await? as usize, ids.len());
        Ok((ids, states.needs_you))
    };
    assert_eq!(listed().await?, (vec![own.id], 0));

    let turn = w
        .store
        .append_turn(NewChatTurn {
            chat_id: made.id,
            prompt: "go".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    w.store.start_chat_turn(turn.id).await?;
    assert_eq!(listed().await?.0, [own.id], "working is not needing");
    let input = serde_json::json!({"command": "ls"});
    w.store
        .record_permission_request(turn.id, "r1", "Bash", &input, None, None)
        .await?;
    let (ids, needs_you) = listed().await?;
    assert!(ids.contains(&made.id) && ids.len() == 2 && needs_you == 1);
    let deny = PermissionAnswer::Deny { message: None };
    w.store
        .answer_permission_request(turn.id, "r1", deny, PermissionResolvedBy::User)
        .await?;
    assert_eq!(listed().await?, (vec![own.id], 0));
    Ok(())
}

#[tokio::test]
async fn a_scripts_chat_has_the_automations_ceiling_and_a_webhooks_run_a_lower_one()
-> anyhow::Result<()> {
    let w = world().await?;
    let mut new = w.new_automation()?;
    new.draft.agent_access = ChatAccess::Auto;
    let automation = w.store.create_automation(new, NOW).await?;
    let run = w.run(automation.id, Some("make")).await?;
    let made = w
        .store
        .create_command_run_chat(thread("Fix", ChatAccess::Supervised), run)
        .await?;
    let ceiling = w.store.access_ceiling(made.id).await?.expect("a ceiling");
    assert_eq!(ceiling.access, ChatAccess::Auto);
    assert_eq!(ceiling.automation, Some(automation.draft.name));

    // Its input is untrusted, and it works in an existing checkout.
    sqlx::query("UPDATE automation_runs SET trigger = 'webhook' WHERE id = ?1")
        .bind(run.to_string())
        .execute(&w.pool)
        .await?;
    let ceiling = w.store.access_ceiling(made.id).await?.expect("a ceiling");
    assert_eq!(ceiling.access, ChatAccess::AutoAcceptEdits);
    // The parent allows less than the automation, so it is the parent's that counts.
    let child = w
        .store
        .create_child_chat(thread("Part", ChatAccess::Supervised), made.id)
        .await?;
    let ceiling = w.store.access_ceiling(child.id).await?.expect("a ceiling");
    assert_eq!(
        (ceiling.access, ceiling.automation),
        (ChatAccess::Supervised, None)
    );
    Ok(())
}

#[tokio::test]
async fn a_waiting_run_starts_with_the_automation_as_it_is_and_goes_when_it_needs_approval_again()
-> anyhow::Result<()> {
    let w = world().await?;
    let wait = async |id, as_agent| {
        let fire = WaitingFire {
            run_id: AutomationRunId::new_v7(),
            trigger: AutomationRunTrigger::RunNow,
            scheduled_for: NOW,
            prompt: None,
            delivery: None,
            item: None,
            reason: "waiting",
            as_agent,
        };
        w.store.queue_automation_run(id, fire, NOW).await
    };
    let users = w.store.create_automation(w.new_automation()?, NOW).await?;
    assert!(
        wait(users.id, true).await.is_err(),
        "not an agent's to fire"
    );
    let first = wait(users.id, false).await?;
    assert_eq!(first.checkout_id, None, "it works nowhere yet");
    let load = w.store.automation_load(users.id).await?;
    assert_eq!((load.going, load.waiting), (0, 1));
    // Not by its number alone: only once its turn has come.
    assert!(!w.store.start_command_run(first.id, "/log", NOW).await?);

    let mut draft = users.draft.clone();
    draft.action = AutomationAction::Command {
        command: "make all".to_owned(),
    };
    w.store
        .update_automation(users.id, draft.clone(), NOW)
        .await?;
    let clock = w
        .store
        .get_automation(users.id)
        .await?
        .map(|s| s.next_fire_at);
    let started = w.store.start_waiting_command(first.id, NOW).await?;
    let started = started.expect("it waited").run;
    assert_eq!(
        started.command.map(|c| c.command).as_deref(),
        Some("make all")
    );
    assert_eq!(started.checkout_id, Some(w.checkout));
    let after = w
        .store
        .get_automation(users.id)
        .await?
        .map(|s| s.next_fire_at);
    assert_eq!(after, clock, "the clock moved when it was queued");
    assert_eq!(w.store.start_waiting_command(first.id, NOW).await?, None);

    // One fired by the clock has no delivery for a webhook's template.
    let second = wait(users.id, false).await?;
    draft.spec = AutomationSpec::Webhook;
    w.store.update_automation(users.id, draft, NOW).await?;
    let refused = w.store.start_waiting_command(second.id, NOW).await;
    assert!(invalid(refused).contains("trigger changed"));

    let mut new = w.new_automation()?;
    new.idempotency_key = Some("another".to_owned());
    let agents = w.store.create_automation_as_agent(new, NOW).await?;
    let agents = w.store.approve_automation(agents.id, NOW).await?;
    let third = wait(agents.id, true).await?;
    let mut draft = agents.draft.clone();
    draft.action = AutomationAction::Command {
        command: "make other".to_owned(),
    };
    let edited = w.store.update_automation(agents.id, draft, NOW).await?;
    assert_eq!(edited.approval_state, ApprovalState::Pending);
    let third = w
        .store
        .get_automation_run(third.id)
        .await?
        .expect("the run");
    assert_eq!(third.status, AutomationRunStatus::Cancelled);
    let why = "the automation changed and needs approval again";
    assert_eq!(third.outcome.as_deref(), Some(why));
    Ok(())
}

#[tokio::test]
async fn a_runs_steps_are_listed_with_what_became_of_each() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let id = w.run(automation, Some("make")).await?;
    let at = |ms| UnixMillis(NOW.0 + ms);
    w.store
        .save_command_step(id, "built", "make", b"made", false, at(1))
        .await?;
    let failure = CommandStepFailure {
        run_id: id,
        name: "test".to_owned(),
        command: "make test".to_owned(),
        exit_code: 2,
        failed_at: at(2),
    };
    w.store.record_step_failure(&failure).await?;
    let run = w.store.get_automation_run(id).await?.expect("the run");
    let steps = w.store.command_step_items(&run).await?;
    let listed: Vec<_> = steps.iter().map(|s| (&*s.name, s.state.clone())).collect();
    assert_eq!(
        listed,
        [
            (
                "built",
                ot_api::CommandStepState::Finished {
                    output_bytes: 4,
                    truncated: false
                }
            ),
            ("test", ot_api::CommandStepState::Failed { exit_code: 2 }),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_run_that_ends_after_a_newer_one_was_made_is_overtaken() -> anyhow::Result<()> {
    let w = world().await?;
    let automation = w
        .store
        .create_automation(w.new_automation()?, NOW)
        .await?
        .id;
    let [early, late, cancelled, last] = [
        w.run(automation, Some("make")).await?,
        w.run(automation, Some("make")).await?,
        w.run(automation, Some("make")).await?,
        w.run(automation, Some("make")).await?,
    ];
    let hour = 60 * 60 * 1000;
    sqlx::query("UPDATE automation_runs SET created_at = ?2 WHERE id = ?1")
        .bind(last.to_string())
        .bind(NOW.0)
        .execute(&w.pool)
        .await?;
    for (run, status, at) in [
        (early, AutomationRunStatus::Failed, NOW.0 - hour),
        (late, AutomationRunStatus::Failed, NOW.0 + hour),
        (cancelled, AutomationRunStatus::Cancelled, NOW.0 + hour),
    ] {
        let end = CommandEnd {
            status,
            exit_code: None,
            outcome: None,
        };
        w.store
            .settle_command_run(run, &end, UnixMillis(at))
            .await?;
    }
    let last = w.store.get_automation_run(last).await?.expect("the run");
    let overtaken = w.store.overtaken_automation_runs(&last, 10).await?;
    let ids: Vec<_> = overtaken.iter().map(|run| run.id).collect();
    assert_eq!(ids, [late]);
    Ok(())
}

/// One run's worktrees of several repositories share a branch, so a run in one counts for all of
/// them: on an `automation/` branch, and on a `schedule/` one from before plan 73054dd5.
#[tokio::test]
async fn a_run_counts_for_every_worktree_on_its_branch_under_either_prefix() -> anyhow::Result<()> {
    let w = world().await?;
    let made = w.store.create_automation(w.new_automation()?, NOW).await?;
    for (branch, counted) in [
        ("automation/build/20261201-1200", 1),
        ("schedule/build/20261201-1200", 1),
        ("feature/build", 0),
    ] {
        let mut worktrees = Vec::new();
        for n in 1..=2 {
            let new = NewCheckout {
                repository_id: w.repository,
                kind: CheckoutKind::Worktree,
                path: format!("/work/{branch}/{n}"),
                branch: Some(branch.to_owned()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: true,
            };
            worktrees.push(w.store.register_checkout(new).await?.id);
        }
        let run = w.run(made.id, Some("make")).await?;
        w.store
            .set_automation_run_checkout(run, worktrees[0], "/work")
            .await?;
        let usage = w.store.checkout_usage(worktrees[1], NOW).await?;
        assert_eq!(
            (usage.command_runs, usage.open_command_runs),
            (counted, counted),
            "{branch}"
        );
    }
    Ok(())
}
