//! Migration 0174 renames the schedule tables to automation ones (plan 73054dd5): every row of a
//! database from before it is still there, value for value, and the store reads it.

use std::path::Path;
use std::str::FromStr;

use ot_api::Change;
use ot_store::Store;
use ot_store::domain::{
    AutomationAction, AutomationRunStatus, AutomationRunTrigger, AutomationSpec, DeliveryOutcome,
    PermissionResolvedBy, UnixMillis,
};

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const AUTOMATION: &str = "01a2785b-0000-7000-8000-0000000000b1";
const ASKING: &str = "01a2785b-0000-7000-8000-0000000000c1";
const RESUMED: &str = "01a2785b-0000-7000-8000-0000000000c2";
const CHAT: &str = "01a2785b-0000-7000-8000-0000000000d1";

/// Each table's name before and after.
const TABLES: [(&str, &str); 11] = [
    ("schedules", "automations"),
    ("schedule_runs", "automation_runs"),
    ("schedule_run_steps", "automation_run_steps"),
    ("schedule_run_step_failures", "automation_run_step_failures"),
    ("schedule_run_open_steps", "automation_run_open_steps"),
    ("schedule_run_questions", "automation_run_questions"),
    ("schedule_webhooks", "automation_webhooks"),
    ("schedule_webhook_imports", "automation_webhook_imports"),
    ("webhook_deliveries", "webhook_deliveries"),
    ("chats", "chats"),
    ("chat_permission_requests", "chat_permission_requests"),
];

const ROWS: [&str; 14] = [
    "INSERT INTO repositories (id, name, created_at, updated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000a1', 'apex', 1, 1)",
    "INSERT INTO schedules (id, name, action, command, prompt, driver, destination, repository_id,
                            checkout_id, spec, timezone, anchor_at, overlap, timeout_minutes,
                            enabled, next_fire_at, created_at, updated_at, allowed_commands)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'Triage', 'command', './triage.sh', '', '',
             'newChat', '01a2785b-0000-7000-8000-0000000000a1',
             '01a2785b-0000-7000-8000-0000000000a2', '{\"kind\":\"webhook\"}', 'Europe/London', 7,
             'queue', 1440, 1, NULL, 8, 9, '[]')",
    "INSERT INTO schedule_runs (id, schedule_id, trigger, status, scheduled_for, created_at,
                                started_at, command, waiting_since, log_path)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', '01a2785b-0000-7000-8000-0000000000b1',
             'webhook', 'WAITING', 10, 11, 12, './triage.sh', 13, '/logs/c1')",
    "INSERT INTO schedule_runs (id, schedule_id, trigger, status, scheduled_for, created_at,
                                finished_at, resume_of_run_id, command)
     VALUES ('01a2785b-0000-7000-8000-0000000000c2', '01a2785b-0000-7000-8000-0000000000b1',
             'schedule', 'FAILED', 20, 21, 22, '01a2785b-0000-7000-8000-0000000000c1',
             './triage.sh')",
    "INSERT INTO schedule_run_steps (run_id, name, command, output, finished_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'build', 'make', x'6f6b', 14)",
    "INSERT INTO schedule_run_step_failures (run_id, name, command, exit_code, failed_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c2', 'deploy', './deploy.sh', 2, 15)",
    "INSERT INTO schedule_run_open_steps (run_id, name, started_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'test', 16)",
    "INSERT INTO schedule_run_questions (run_id, name, title, choices, asked_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'ship', 'Ship it?', '[\"yes\",\"no\"]', 13)",
    "INSERT INTO schedule_webhooks (schedule_id, relay_endpoint_id, token_hash, secret_ref, config,
                                    rotated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'endpoint',
             '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 'secret', '{}', 1)",
    "INSERT INTO schedule_webhook_imports (schedule_id, config)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', '{}')",
    "INSERT INTO webhook_deliveries (id, schedule_id, relay_delivery_id, received_at, outcome,
                                     dedupe_key, run_id, created_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000e1', '01a2785b-0000-7000-8000-0000000000b1', 'r', 1,
             'accepted', 'key', '01a2785b-0000-7000-8000-0000000000c1', 1)",
    "INSERT INTO chats (id, title, driver, targets, schedule_id, command_run_id, created_at,
                        updated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000d1', 'Triage', 'claude', '[]',
             '01a2785b-0000-7000-8000-0000000000b1', '01a2785b-0000-7000-8000-0000000000c1', 1, 1)",
    "INSERT INTO events (kind, entity_id, payload, at)
     VALUES ('schedule.changed', '01a2785b-0000-7000-8000-0000000000b1', '{}', 1),
            ('schedule.runChanged', '01a2785b-0000-7000-8000-0000000000b1', '{}', 2),
            ('schedule.deleted', '01a2785b-0000-7000-8000-0000000000b1', '{}', 3)",
    "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, status, created_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000f1', '01a2785b-0000-7000-8000-0000000000d1', 1,
             'Look', 'supervised', 'COMPLETED', 1)",
];

/// Every row of `table`, each as its columns' values in SQL form.
async fn rows(pool: &SqlitePool, table: &str) -> anyhow::Result<Vec<String>> {
    let columns: String = sqlx::query_scalar(
        "SELECT group_concat('quote(\"' || name || '\")', ' || '','' || ') FROM pragma_table_info(?1)",
    )
    .bind(table)
    .fetch_one(pool)
    .await?;
    let sql = format!("SELECT {columns} FROM \"{table}\" ORDER BY 1");
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await?)
}

#[tokio::test]
async fn a_database_from_before_the_rename_keeps_every_row() -> anyhow::Result<()> {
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
    migrator.run_to(173, &pool).await?;
    for sql in ROWS {
        sqlx::query(sql).execute(&pool).await?;
    }
    sqlx::query(
        "INSERT INTO chat_permission_requests (turn_id, request_id, tool, input_json, requested_at,
                                               decision, decided_by, decided_at)
         VALUES ('01a2785b-0000-7000-8000-0000000000f1', 'q', 'Bash', '{}', 1, 'allow', 'schedule',
                 2)",
    )
    .execute(&pool)
    .await?;
    let mut before = Vec::new();
    for (old, _) in TABLES {
        let rows = rows(&pool, old).await?;
        assert!(!rows.is_empty(), "{old} has a row to lose");
        before.push(rows);
    }

    migrator.run_to(174, &pool).await?;
    for ((_, new), before) in TABLES.into_iter().zip(before) {
        assert_eq!(rows(&pool, new).await?, before, "{new}");
    }
    let broken = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await?;
    assert!(broken.is_empty());
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE name LIKE '%schedule%'
         UNION ALL
         SELECT m.name || '.' || c.name FROM sqlite_master m, pragma_table_info(m.name) c
         WHERE m.type = 'table' AND c.name LIKE '%schedule\\_%' ESCAPE '\\'",
    )
    .fetch_all(&pool)
    .await?;
    assert!(left.is_empty(), "still named schedule: {left:?}");

    // Later migrations may add to these tables; the store reads the newest schema.
    migrator.run(&pool).await?;
    let store = Store::from_pool(pool);
    let id = AUTOMATION.parse()?;
    let automation = store.get_automation(id).await?.expect("the automation");
    assert_eq!(automation.draft.spec, AutomationSpec::Webhook);
    assert_eq!(
        automation.draft.action,
        AutomationAction::Command {
            command: "./triage.sh".to_owned()
        }
    );
    let asking = ASKING.parse()?;
    let run = store.get_automation_run(asking).await?.expect("the run");
    assert_eq!(run.automation_id, id);
    assert_eq!(run.status, AutomationRunStatus::Waiting);
    let resumed = store
        .get_automation_run(RESUMED.parse()?)
        .await?
        .expect("the resumed run");
    assert_eq!(resumed.trigger, AutomationRunTrigger::Schedule);
    assert_eq!(resumed.resume_of, Some(asking));

    let steps = store.command_step_items(&run).await?;
    assert_eq!(
        steps.len(),
        2,
        "the finished step and the open one: {steps:?}"
    );
    assert_eq!(
        store.command_step_failures(resumed.id).await?[0].name,
        "deploy"
    );
    assert_eq!(
        store.command_questions(asking).await?[0].question.title,
        "Ship it?"
    );
    let endpoint = store.get_automation_webhook(id).await?.expect("endpoint");
    assert_eq!(endpoint.secret_ref, "secret");
    let deliveries = store.list_webhook_deliveries(id, UnixMillis(1)).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::Accepted);
    assert_eq!(deliveries[0].run_id, Some(asking));
    let chat = store.get_chat(CHAT.parse()?).await?.expect("the chat");
    assert_eq!(
        (chat.automation_id, chat.command_run_id),
        (Some(id), Some(asking))
    );
    let by: PermissionResolvedBy = "schedule".parse()?;
    assert_eq!(by, PermissionResolvedBy::Automation);

    let changes: Vec<Change> = store
        .changes_after(0, 10)
        .await?
        .into_iter()
        .map(|c| c.change)
        .collect();
    assert_eq!(
        changes,
        [
            Change::AutomationChanged(id),
            Change::AutomationRunChanged(id),
            Change::AutomationDeleted(id)
        ]
    );
    Ok(())
}
