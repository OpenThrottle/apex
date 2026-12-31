//! Migration 0156 rebuilds `schedules` and `schedule_runs` for command schedules: what was there
//! reads back unchanged, as a prompt that skips on overlap, and nothing that points at either table
//! is deleted or unlinked.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;
use ot_store::domain::{
    AutomationAction, AutomationRunStatus, AutomationSpec, ChatAccess, IfInterrupted, Overlap,
    UnixMillis,
};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const SCHEDULE: &str = "01a2785b-0000-7000-8000-0000000000b1";
const LIMITED: &str = "01a2785b-0000-7000-8000-0000000000c1";
const RESUMED: &str = "01a2785b-0000-7000-8000-0000000000c2";

#[tokio::test]
async fn stored_schedules_and_runs_read_back_as_prompts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let options = SqliteConnectOptions::from_str("sqlite:")?
        .filename(dir.path().join("t.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let migrator = Migrator::new(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../databases/openthrottle/migrations"
    )))
    .await?;
    migrator.run_to(155, &pool).await?;
    for sql in [
        "INSERT INTO repositories (id, name, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000a1', 'apex', 1, 1)",
        "INSERT INTO schedules (id, name, prompt, driver, model, access, destination,
                                repository_id, checkout_id, spec, timezone, anchor_at, misfire,
                                timeout_minutes, enabled, created_at, updated_at, created_via,
                                approval_state, idempotency_key, notify_on_success,
                                allowed_commands, keep_worktrees, keep_days, when_busy,
                                compact_between_runs)
         VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'Triage', 'Look', 'claude', 'opus', 'auto',
                 'chat', '01a2785b-0000-7000-8000-0000000000a1',
                 '01a2785b-0000-7000-8000-0000000000a2', '{\"kind\":\"webhook\"}', 'Europe/London',
                 7, 'skip', 240, 1, 8, 9, 'mcp', 'approved', 'key', 1, '[\"git log *\"]', 3, 30,
                 'steer', 0)",
        "INSERT INTO chats (id, title, driver, access, targets, schedule_id, created_at, updated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000d1', 'Triage', 'claude', 'auto', '[]',
                 '01a2785b-0000-7000-8000-0000000000b1', 1, 1)",
        "UPDATE schedules SET chat_id = '01a2785b-0000-7000-8000-0000000000d1'",
        "INSERT INTO schedule_runs (id, schedule_id, trigger, status, chat_id, checkout_path,
                                    scheduled_for, outcome, usage_limit_window,
                                    usage_limit_resets_at, created_at, started_at, finished_at,
                                    held_reason, permission_denials, compact_checked)
         VALUES ('01a2785b-0000-7000-8000-0000000000c1', '01a2785b-0000-7000-8000-0000000000b1',
                 'webhook', 'USAGE_LIMITED', '01a2785b-0000-7000-8000-0000000000d1', '/work', 10,
                 'limit', '5h', 99, 11, 12, 13, 'held', 2, 1)",
        "INSERT INTO schedule_runs (id, schedule_id, trigger, status, scheduled_for, created_at,
                                    finished_at, resume_of_run_id, quiet, queued_reason)
         VALUES ('01a2785b-0000-7000-8000-0000000000c2', '01a2785b-0000-7000-8000-0000000000b1',
                 'resume', 'COMPLETED', 20, 21, 22, '01a2785b-0000-7000-8000-0000000000c1', 1,
                 'busy')",
        "INSERT INTO schedule_webhooks (schedule_id, relay_endpoint_id, token_hash, secret_ref,
                                        config, rotated_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'e',
                 '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 's', '{}', 1)",
        "INSERT INTO webhook_deliveries (id, schedule_id, relay_delivery_id, received_at, outcome,
                                         run_id, created_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000e1', '01a2785b-0000-7000-8000-0000000000b1',
                 'r', 1, 'accepted', '01a2785b-0000-7000-8000-0000000000c1', 1)",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    migrator.run_to(156, &pool).await?;

    let links: (i64, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM schedule_webhooks),
                (SELECT run_id FROM webhook_deliveries),
                (SELECT schedule_id FROM chats)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        links,
        (1, Some(LIMITED.to_owned()), Some(SCHEDULE.to_owned()))
    );
    let broken = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await?;
    assert!(broken.is_empty());
    let on: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
        .fetch_one(&pool)
        .await?;
    assert_eq!(on, 1, "foreign keys are back on");

    // Later migrations may add to these tables; the store reads the newest schema.
    migrator.run(&pool).await?;
    let store = Store::from_pool(pool);
    let schedule = store
        .get_automation(SCHEDULE.parse()?)
        .await?
        .expect("the schedule is there");
    let draft = &schedule.draft;
    assert_eq!(draft.action, AutomationAction::Prompt);
    assert_eq!(draft.overlap, Overlap::Skip, "a webhook one too");
    assert_eq!(draft.if_interrupted, IfInterrupted::Fail);
    assert_eq!(draft.agent_access, ChatAccess::Supervised);
    assert_eq!(
        (draft.prompt.as_str(), draft.driver.as_str()),
        ("Look", "claude")
    );
    assert_eq!(draft.model.as_deref(), Some("opus"));
    assert_eq!(draft.access, ChatAccess::Auto);
    assert_eq!(draft.spec, AutomationSpec::Webhook);
    assert_eq!(draft.timezone, "Europe/London");
    assert_eq!(draft.timeout_minutes, 240);
    assert_eq!(draft.misfire.as_str(), "skip");
    assert_eq!(draft.when_busy.as_str(), "steer");
    assert_eq!(draft.destination.as_str(), "chat");
    assert_eq!(draft.allowed_commands, ["git log *"]);
    assert_eq!((draft.keep_worktrees, draft.keep_days), (3, Some(30)));
    assert!(draft.notify_on_success && !draft.compact_between_runs && schedule.enabled);
    assert_eq!(schedule.created_via.as_str(), "mcp");
    assert!(schedule.chat_id.is_some());
    assert_eq!(schedule.anchor_at, UnixMillis(7));
    assert_eq!(
        (schedule.created_at, schedule.updated_at),
        (UnixMillis(8), UnixMillis(9))
    );

    let limited = store
        .get_automation_run(LIMITED.parse()?)
        .await?
        .expect("the limited run is there");
    assert_eq!(limited.command, None);
    assert_eq!(limited.status, AutomationRunStatus::UsageLimited);
    assert_eq!(limited.trigger.as_str(), "webhook");
    assert_eq!(limited.checkout_path.as_deref(), Some("/work"));
    assert_eq!(limited.outcome.as_deref(), Some("limit"));
    assert_eq!(limited.usage_limit_window.as_deref(), Some("5h"));
    assert_eq!(limited.usage_limit_resets_at, Some(99));
    assert_eq!(limited.held_reason.as_deref(), Some("held"));
    assert_eq!(limited.permission_denials, 2);
    assert_eq!(limited.scheduled_for, UnixMillis(10));
    assert_eq!(limited.created_at, UnixMillis(11));
    assert_eq!(limited.started_at, Some(UnixMillis(12)));
    assert_eq!(limited.finished_at, Some(UnixMillis(13)));
    assert!(limited.chat_id.is_some());
    let resumed = store
        .get_automation_run(RESUMED.parse()?)
        .await?
        .expect("the resumed run is there");
    assert_eq!(resumed.resume_of, Some(limited.id));
    assert!(resumed.quiet);
    assert_eq!(resumed.queued_reason.as_deref(), Some("busy"));
    Ok(())
}
