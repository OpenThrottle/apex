//! Migration 0175 rebuilds `automation_runs` for the issue and pull request triggers (plan a499dbeb):
//! every row, and everything that points at one, is as it was, and so are the indexes.

use std::path::Path;
use std::str::FromStr;

use ot_store::Store;

use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

const AUTOMATION: &str = "01a2785b-0000-7000-8000-0000000000b1";
const ASKING: &str = "01a2785b-0000-7000-8000-0000000000c1";

/// What the migration touches or what points at it.
const TABLES: [&str; 11] = [
    "automations",
    "automation_runs",
    "automation_run_steps",
    "automation_run_step_failures",
    "automation_run_open_steps",
    "automation_run_questions",
    "automation_webhooks",
    "automation_webhook_imports",
    "webhook_deliveries",
    "chats",
    "chat_turns",
];

const ROWS: [&str; 15] = [
    "INSERT INTO repositories (id, name, created_at, updated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000a1', 'apex', 1, 1)",
    "INSERT INTO automations (id, name, action, command, prompt, driver, destination, repository_id,
                            checkout_id, spec, timezone, anchor_at, overlap, timeout_minutes,
                            enabled, next_fire_at, created_at, updated_at, allowed_commands)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'Triage', 'command', './triage.sh', '', '',
             'newChat', '01a2785b-0000-7000-8000-0000000000a1',
             '01a2785b-0000-7000-8000-0000000000a2', '{\"kind\":\"webhook\"}', 'Europe/London', 7,
             'queue', 1440, 1, NULL, 8, 9, '[]')",
    "INSERT INTO automation_runs (id, automation_id, trigger, status, scheduled_for, created_at,
                                started_at, command, waiting_since, log_path)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', '01a2785b-0000-7000-8000-0000000000b1',
             'webhook', 'WAITING', 10, 11, 12, './triage.sh', 13, '/logs/c1')",
    "INSERT INTO automation_runs (id, automation_id, trigger, status, scheduled_for, created_at,
                                finished_at, resume_of_run_id, command)
     VALUES ('01a2785b-0000-7000-8000-0000000000c2', '01a2785b-0000-7000-8000-0000000000b1',
             'schedule', 'FAILED', 20, 21, 22, '01a2785b-0000-7000-8000-0000000000c1',
             './triage.sh')",
    "INSERT INTO automation_run_steps (run_id, name, command, output, finished_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'build', 'make', x'6f6b', 14)",
    "INSERT INTO automation_run_step_failures (run_id, name, command, exit_code, failed_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c2', 'deploy', './deploy.sh', 2, 15)",
    "INSERT INTO automation_run_open_steps (run_id, name, started_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'test', 16)",
    "INSERT INTO automation_run_questions (run_id, name, title, choices, asked_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c1', 'ship', 'Ship it?', '[\"yes\",\"no\"]', 13)",
    "INSERT INTO automation_webhooks (automation_id, relay_endpoint_id, token_hash, secret_ref, config,
                                    rotated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', 'endpoint',
             '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef', 'secret', '{}', 1)",
    "INSERT INTO automation_webhook_imports (automation_id, config)
     VALUES ('01a2785b-0000-7000-8000-0000000000b1', '{}')",
    "INSERT INTO webhook_deliveries (id, automation_id, relay_delivery_id, received_at, outcome,
                                     dedupe_key, run_id, created_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000e1', '01a2785b-0000-7000-8000-0000000000b1', 'r', 1,
             'accepted', 'key', '01a2785b-0000-7000-8000-0000000000c1', 1)",
    "INSERT INTO chats (id, title, driver, targets, automation_id, command_run_id, created_at,
                        updated_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000d1', 'Triage', 'claude', '[]',
             '01a2785b-0000-7000-8000-0000000000b1', '01a2785b-0000-7000-8000-0000000000c1', 1, 1)",
    "INSERT INTO chat_turns (id, chat_id, seq, prompt, access, status, created_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000f1', '01a2785b-0000-7000-8000-0000000000d1', 1,
             'Look', 'supervised', 'COMPLETED', 1)",
    // A prompt run with its chat and turn, which runs on a limited one and waits its turn with a
    // rendered prompt: the columns later migrations added.
    "INSERT INTO automation_runs (id, automation_id, trigger, status, chat_id, turn_id, checkout_id,
                                checkout_path, scheduled_for, outcome, usage_limit_window,
                                usage_limit_resets_at, created_at, held_reason, permission_denials,
                                quiet, queued_reason, compact_checked, waits_turn, waiting_prompt)
     VALUES ('01a2785b-0000-7000-8000-0000000000c3', '01a2785b-0000-7000-8000-0000000000b1',
             'webhook', 'QUEUED', '01a2785b-0000-7000-8000-0000000000d1',
             '01a2785b-0000-7000-8000-0000000000f1', '01a2785b-0000-7000-8000-0000000000a2', '/work',
             30, 'line', '5h', 99, 31, 'held', 2, 1, 'busy', 1, 1, 'Look at this')",
    "INSERT INTO automation_runs (id, automation_id, trigger, status, scheduled_for, created_at,
                                started_at, finished_at, command, pid, process_started_at,
                                exit_code, resume_count, paused_ms, log_path, changed_step, cleaned_at)
     VALUES ('01a2785b-0000-7000-8000-0000000000c4', '01a2785b-0000-7000-8000-0000000000b1',
             'runNow', 'FAILED', 40, 41, 42, 43, 'make', 7, 44, 2, 3, 5, '/logs/c4', 'build', 45)",
];

/// The columns of `table`.
async fn columns(pool: &SqlitePool, table: &str) -> anyhow::Result<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT name FROM pragma_table_info(?1) ORDER BY cid")
            .bind(table)
            .fetch_all(pool)
            .await?,
    )
}

/// Every row of `table`, each as the values of `columns` in SQL form.
async fn rows(pool: &SqlitePool, table: &str, columns: &[String]) -> anyhow::Result<Vec<String>> {
    let quoted: Vec<String> = columns.iter().map(|c| format!("quote(\"{c}\")")).collect();
    let sql = format!(
        "SELECT {} FROM \"{table}\" ORDER BY 1",
        quoted.join(" || ',' || ")
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_all(pool)
        .await?)
}

/// The indexes of `automation_runs`, as they were written.
async fn indexes(pool: &SqlitePool) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT sql FROM sqlite_master
         WHERE type = 'index' AND tbl_name = 'automation_runs' AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn a_database_from_before_the_rebuild_keeps_every_row_and_link() -> anyhow::Result<()> {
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
    migrator.run_to(174, &pool).await?;
    for sql in ROWS {
        sqlx::query(sql).execute(&pool).await?;
    }
    let mut before = Vec::new();
    for table in TABLES {
        let columns = columns(&pool, table).await?;
        let rows = rows(&pool, table, &columns).await?;
        assert!(!rows.is_empty(), "{table} has a row to lose");
        before.push((table, columns, rows));
    }
    let indexes_before = indexes(&pool).await?;
    assert_eq!(indexes_before.len(), 7);

    migrator.run_to(175, &pool).await?;
    for (table, columns, before) in before {
        assert_eq!(rows(&pool, table, &columns).await?, before, "{table}");
    }
    let indexes_after = indexes(&pool).await?;
    for index in indexes_before {
        assert!(indexes_after.contains(&index), "lost {index}");
    }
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
    let store = Store::from_pool(pool.clone());
    let automation = store
        .get_automation(AUTOMATION.parse()?)
        .await?
        .expect("the automation");
    assert!(automation.draft.tags.is_empty());
    let run = store
        .get_automation_run(ASKING.parse()?)
        .await?
        .expect("the run");
    assert!(run.subject.is_none() && run.tags.is_empty());

    // The links still work: what hangs on a run goes with it, or lets go of it.
    sqlx::query("DELETE FROM automation_runs WHERE id = ?1")
        .bind(ASKING)
        .execute(&pool)
        .await?;
    let left: (i64, i64, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM automation_run_steps),
                (SELECT count(*) FROM automation_run_questions),
                (SELECT run_id FROM webhook_deliveries), (SELECT command_run_id FROM chats)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, (0, 0, None, None));
    Ok(())
}
