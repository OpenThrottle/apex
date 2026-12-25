//! The v1 side: connection settings and a read-only snapshot of the rows the importer carries over.
//!
//! Every statement here is a `SELECT`, and every connection is opened with
//! `default_transaction_read_only=on`, so Postgres itself refuses a write. Ids are read as text and
//! timestamps as Unix milliseconds (`extract(epoch …)`), so no uuid or date crate is needed.

use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, bail};
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::{Row, query_scalar};

/// What v1 calls its host from inside Docker; from this machine it is `localhost`.
const DOCKER_HOST: &str = "host.docker.internal";
/// The port v1's Postgres is published on locally.
const LOCAL_PORT: u16 = 6010;

/// Milliseconds since the epoch of a `timestamptz` column.
macro_rules! ms {
    ($col:literal) => {
        concat!("(extract(epoch from ", $col, ") * 1000)::bigint")
    };
}

/// The value of `key` in a dotenv-style file: the quoted part if quoted, else what precedes an
/// inline ` #` comment. The last assignment wins, as in a shell that sources the file.
#[must_use]
pub fn env_value(env: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in env.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix(key).and_then(|r| r.strip_prefix('=')) else {
            continue;
        };
        let rest = rest.trim();
        let value = match rest.chars().next() {
            Some(quote @ ('"' | '\'')) => rest[1..]
                .split_once(quote)
                .map_or(&rest[1..], |(inner, _)| inner),
            _ => rest
                .split_once(" #")
                .map_or(rest, |(value, _)| value)
                .trim(),
        };
        found = Some(value.to_owned());
    }
    found
}

/// Connection options from the text of v1's `.env` (`POSTGRES_HOST`, `_PORT`, `_USER`,
/// `_PASSWORD`, `_DB`). The Docker-internal host becomes `localhost:6010`, where v1's Postgres is
/// published.
pub fn options_from_env(env: &str) -> anyhow::Result<PgConnectOptions> {
    let get = |key: &str| env_value(env, key).filter(|value| !value.is_empty());
    let need = |key: &str| get(key).with_context(|| format!("{key} is not set in v1's .env"));
    let mut host = need("POSTGRES_HOST")?;
    let mut port: u16 = need("POSTGRES_PORT")?
        .parse()
        .context("POSTGRES_PORT is not a port")?;
    if host == DOCKER_HOST {
        host = "localhost".to_owned();
        port = LOCAL_PORT;
    }
    Ok(PgConnectOptions::new()
        .host(&host)
        .port(port)
        .username(&need("POSTGRES_USER")?)
        .password(&need("POSTGRES_PASSWORD")?)
        .database(&need("POSTGRES_DB")?))
}

/// Connection options from the `.env` in a v1 checkout.
pub fn options_from_repo(v1_repo: &Path) -> anyhow::Result<PgConnectOptions> {
    let path = v1_repo.join(".env");
    let env = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read v1's {}", path.display()))?;
    options_from_env(&env)
}

/// Connection options from an explicit `postgres://` URL.
pub fn options_from_url(url: &str) -> anyhow::Result<PgConnectOptions> {
    PgConnectOptions::from_str(url).context("--database-url is not a valid postgres URL")
}

/// Open a pool whose every session is read-only, and prove it: a pool that would let a write
/// through is refused before anything is read.
pub async fn connect_read_only(options: PgConnectOptions) -> anyhow::Result<PgPool> {
    let options = options
        .options([("default_transaction_read_only", "on")])
        .application_name("ot-import-v1");
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await
        .context("cannot connect to v1's Postgres")?;
    let setting: String = query_scalar("SHOW transaction_read_only")
        .fetch_one(&pool)
        .await?;
    if setting != "on" {
        bail!(
            "v1's Postgres session is not read-only (transaction_read_only = {setting}); refusing"
        );
    }
    Ok(pool)
}

#[derive(Clone, Debug)]
pub struct Repository {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

/// A project. v1 has no colour or abbreviation, and its `nx_project_name` is deprecated there.
#[derive(Clone, Debug)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

/// One `project_repositories` link (v1 keeps a surrogate id too; v2 has no use for it).
#[derive(Clone, Debug)]
pub struct ProjectRepository {
    pub project_id: String,
    pub repository_id: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct Checkout {
    pub id: String,
    pub repository_id: String,
    pub kind: String,
    pub path: String,
    pub display_name: String,
    pub foreign_skill_injection: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub author: String,
    pub category: String,
    pub summary: Option<String>,
    pub assignee: Option<String>,
    pub repository_id: Option<String>,
    pub project_id: Option<String>,
    pub run_config: Option<String>,
    pub job_run_hooks: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub deleted: bool,
}

/// A plan's tag. v1 keeps `confidence` and an id too; v2 has no use for either.
#[derive(Clone, Debug)]
pub struct PlanTag {
    pub plan_id: String,
    pub tag: String,
    pub dimension: String,
    pub source: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct Task {
    pub id: String,
    pub plan_id: String,
    pub title: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub status: String,
    pub summary: Option<String>,
    pub assignee: Option<String>,
    pub requirements: String,
    pub wave: Option<i64>,
    pub parent_task_id: Option<String>,
    pub skill_slug: Option<String>,
    pub sort_order: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub completed_at: Option<i64>,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub id: String,
    pub plan_id: String,
    pub driver: String,
    pub status: String,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub checkout_id: Option<String>,
    pub cancel_requested_at: Option<i64>,
    pub last_heartbeat_at: Option<i64>,
    pub settled_reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub plan_run_id: Option<String>,
    pub model: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
}

/// A session's subject: the plan (and task) it worked on.
#[derive(Clone, Debug)]
pub struct Subject {
    pub id: String,
    pub session_id: String,
    pub plan_id: String,
    pub task_id: Option<String>,
    pub attached_at: i64,
}

#[derive(Clone, Debug)]
pub struct Artifact {
    pub id: String,
    pub session_id: String,
    /// `git_commit`, `pull_request`, `plan_promotion` or `status_change`.
    pub kind: String,
    pub lifecycle: Option<String>,
    /// The artifact's payload, as JSON text.
    pub payload: String,
    pub produced_at: i64,
}

#[derive(Clone, Debug)]
pub struct Output {
    pub id: String,
    pub plan_id: String,
    pub task_id: Option<String>,
    pub iteration: Option<i64>,
    pub content: String,
    pub created_at: i64,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub id: String,
    pub content: String,
    pub author: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: String,
    pub plan_id: String,
    pub kind: String,
    pub body: String,
    pub status: String,
    pub plan_run_id: Option<String>,
    pub delivered_to_task_id: Option<String>,
    pub delivered_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A v1 chat group (`agent_conversation_groups`). v1 scopes groups to a user; apex is single user,
/// so `user_id` is not read.
#[derive(Clone, Debug)]
pub struct ConversationGroup {
    pub id: String,
    pub name: String,
    pub sort_order: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

/// A v1 chat conversation (`agent_conversations`). `plan_id` and `project_id` are not read: v1's
/// links do not map onto v2 checkouts.
#[derive(Clone, Debug)]
pub struct Conversation {
    pub id: String,
    pub title: Option<String>,
    /// `active`, `archived` or `deleted`.
    pub status: String,
    pub pinned: bool,
    /// The group the conversation sits in (`agent_conversation_groups`), if any.
    pub group_id: Option<String>,
    /// The router LLM's provider snapshot (not necessarily the chat backend).
    pub model_provider: Option<String>,
    pub model_name: Option<String>,
    /// The conversation's metadata envelope as JSON text (`claudeSessionId` and the like).
    pub metadata: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

/// One message of a conversation (`agent_conversation_messages`). Attachments are not read.
#[derive(Clone, Debug)]
pub struct ConversationMessage {
    pub id: String,
    pub conversation_id: String,
    /// `user`, `assistant`, `system` or `tool`; v1 writes the first two.
    pub role: String,
    pub content: String,
    pub sort_order: i64,
    /// An assistant row's `{ "events": [...] }` audit of non-text chunks, as JSON text.
    pub tool_metadata: Option<String>,
    pub created_at: i64,
}

/// A v1 agent account (`agent_accounts`): a login a chat turn was billed to. v1 keeps one row per
/// (user, provider, login); `user_id` is not read, apex being single-user.
#[derive(Clone, Debug)]
pub struct AgentAccount {
    pub id: String,
    pub provider: String,
    pub external_account_id: String,
    /// `subscription`, `api_key` or `unknown`.
    pub credential_kind: String,
    pub email: Option<String>,
    pub org_id: Option<String>,
    pub org_name: Option<String>,
    pub plan: Option<String>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

/// Which account a v1 assistant message was billed to: a usage row (`agent_token_usage`) that names
/// both. v1 has no such link for work sessions (its `session_id` is the agent's own string), so
/// only chat turns carry an account across.
#[derive(Clone, Debug)]
pub struct AccountLink {
    pub message_id: String,
    pub agent_account_id: String,
}

/// A v1 scheduled agent job (`scheduled_agent_jobs`). `settings` (endpoint, worktree), the owner,
/// the approval state and `allowed_commands` are not read: apex has no use for them.
#[derive(Clone, Debug)]
pub struct ScheduledJob {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub driver_id: String,
    pub model: Option<String>,
    /// `cron`, `interval` or `once`.
    pub schedule_kind: String,
    pub cron_pattern: Option<String>,
    pub interval_ms: Option<i64>,
    /// A `once` job's fire time, Unix milliseconds.
    pub run_at: Option<i64>,
    pub timezone: Option<String>,
    pub timeout_ms: Option<i64>,
    pub enabled: bool,
    /// `skip` or `catch_up_once`.
    pub misfire_policy: String,
    pub repository_checkout_id: Option<String>,
    /// The deprecated free-text working directory.
    pub cwd: Option<String>,
    /// The job's webhook trigger settings. Its token and secret are never read.
    pub webhook: Option<WebhookTrigger>,
    pub last_run_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

/// A job's webhook trigger (`scheduled_agent_job_webhook_triggers`), without its token hash,
/// token prefix or secret: those are never imported.
#[derive(Clone, Debug, Default)]
pub struct WebhookTrigger {
    /// `generic`, `github` or `custom`.
    pub signature_preset: String,
    pub timestamp_tolerance_seconds: i64,
    /// The `filters` JSON: `[{"op", "path", "value"}]`.
    pub filters: String,
    /// The header carrying the sender's delivery id (the dedupe key), if any.
    pub delivery_id_header: Option<String>,
    pub coalesce_window_ms: i64,
    pub rate_limit_per_minute: i64,
}

/// One run of a scheduled job (`scheduled_agent_job_runs`).
#[derive(Clone, Debug)]
pub struct ScheduledJobRun {
    pub id: String,
    pub job_id: String,
    /// `queued`, `running`, `succeeded`, `failed`, `cancelled`, `no_op`, `usage_limited` or `missed`.
    pub status: String,
    /// `schedule`, `manual`, `resume` or `webhook`.
    pub trigger: String,
    pub exit_code: Option<i64>,
    pub error_message: Option<String>,
    pub repository_checkout_id: Option<String>,
    pub resolved_cwd: Option<String>,
    pub usage_limit_type: Option<String>,
    /// Unix milliseconds.
    pub usage_limit_resets_at: Option<i64>,
    pub scheduled_for: Option<i64>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub created_at: i64,
}

/// One stored embedding: the chunk text and its vector, of a plan or a task.
#[derive(Clone, Debug)]
pub struct Embedding {
    /// The plan or task id.
    pub entity_id: String,
    pub content: String,
    pub model: Option<String>,
    /// None when v1 stored no vector.
    pub vector: Option<Vec<f32>>,
}

/// Everything the importer reads from v1, in memory (a few tens of MB for v1's corpus).
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub repositories: Vec<Repository>,
    pub projects: Vec<Project>,
    pub project_repositories: Vec<ProjectRepository>,
    pub checkouts: Vec<Checkout>,
    pub plans: Vec<Plan>,
    pub plan_tags: Vec<PlanTag>,
    pub tasks: Vec<Task>,
    pub runs: Vec<Run>,
    pub sessions: Vec<Session>,
    pub subjects: Vec<Subject>,
    pub artifacts: Vec<Artifact>,
    pub output: Vec<Output>,
    pub notes: Vec<Note>,
    pub messages: Vec<Message>,
    pub conversation_groups: Vec<ConversationGroup>,
    pub conversations: Vec<Conversation>,
    pub conversation_messages: Vec<ConversationMessage>,
    pub agent_accounts: Vec<AgentAccount>,
    /// Oldest first, so the newest link for a message is the last.
    pub account_links: Vec<AccountLink>,
    pub scheduled_jobs: Vec<ScheduledJob>,
    pub scheduled_job_runs: Vec<ScheduledJobRun>,
    pub plan_embeddings: Vec<Embedding>,
    pub task_embeddings: Vec<Embedding>,
}

/// Read the snapshot. Rows come in a stable order (creation, then id) so a re-run appends plan
/// output in the same order.
pub async fn read(pool: &PgPool) -> anyhow::Result<Snapshot> {
    let mut snapshot = Snapshot::default();

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, name, normalized_remote_url, default_branch, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        "deleted_at IS NOT NULL AS deleted FROM repositories ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading repositories")?
    {
        snapshot.repositories.push(Repository {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            remote_url: row.try_get("normalized_remote_url")?,
            default_branch: row.try_get("default_branch")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, name, description, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        "deleted_at IS NOT NULL AS deleted FROM projects ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading projects")?
    {
        snapshot.projects.push(Project {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT project_id::text AS project_id, repository_id::text AS repository_id, ",
        ms!("created_at"),
        " AS created_at FROM project_repositories ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading project_repositories")?
    {
        snapshot.project_repositories.push(ProjectRepository {
            project_id: row.try_get("project_id")?,
            repository_id: row.try_get("repository_id")?,
            created_at: row.try_get("created_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, repository_id::text AS repository_id, kind, filesystem_path, ",
        "display_name, foreign_skill_injection_enabled, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        "deleted_at IS NOT NULL AS deleted FROM repository_checkouts ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading repository_checkouts")?
    {
        snapshot.checkouts.push(Checkout {
            id: row.try_get("id")?,
            repository_id: row.try_get("repository_id")?,
            kind: row.try_get("kind")?,
            path: row.try_get("filesystem_path")?,
            display_name: row.try_get("display_name")?,
            foreign_skill_injection: row.try_get("foreign_skill_injection_enabled")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, title, description, status::text AS status, author, category, ",
        "summary, assignee, repository_id::text AS repository_id, project_id::text AS project_id, ",
        "run_config::text AS run_config, ",
        "job_run_hooks::text AS job_run_hooks, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        ms!("completed_at"),
        " AS completed_at, deleted_at IS NOT NULL AS deleted ",
        "FROM plans ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading plans")?
    {
        snapshot.plans.push(Plan {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            status: row.try_get("status")?,
            author: row.try_get("author")?,
            category: row.try_get("category")?,
            summary: row.try_get("summary")?,
            assignee: row.try_get("assignee")?,
            repository_id: row.try_get("repository_id")?,
            project_id: row.try_get("project_id")?,
            run_config: row.try_get("run_config")?,
            job_run_hooks: row.try_get("job_run_hooks")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            completed_at: row.try_get("completed_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT plan_id::text AS plan_id, tag, dimension, source, ",
        ms!("created_at"),
        " AS created_at FROM plan_tags ORDER BY created_at, plan_id, tag"
    ))
    .fetch_all(pool)
    .await
    .context("reading plan_tags")?
    {
        snapshot.plan_tags.push(PlanTag {
            plan_id: row.try_get("plan_id")?,
            tag: row.try_get("tag")?,
            dimension: row.try_get("dimension")?,
            source: row.try_get("source")?,
            created_at: row.try_get("created_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, plan_id::text AS plan_id, title, description, category, ",
        "status::text AS status, summary, assignee, requirements::text AS requirements, wave, ",
        "parent_task_id::text AS parent_task_id, skill_slug, sort_order, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        ms!("completed_at"),
        " AS completed_at, deleted_at IS NOT NULL AS deleted ",
        "FROM tasks ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading tasks")?
    {
        snapshot.tasks.push(Task {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            category: row.try_get("category")?,
            status: row.try_get("status")?,
            summary: row.try_get("summary")?,
            assignee: row.try_get("assignee")?,
            requirements: row.try_get("requirements")?,
            wave: row.try_get::<Option<i32>, _>("wave")?.map(i64::from),
            parent_task_id: row.try_get("parent_task_id")?,
            skill_slug: row.try_get("skill_slug")?,
            sort_order: i64::from(row.try_get::<i32, _>("sort_order")?),
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            completed_at: row.try_get("completed_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, plan_id::text AS plan_id, driver, status, model, branch, ",
        "checkout_id::text AS checkout_id, settled_reason, ",
        ms!("cancel_requested_at"),
        " AS cancel_requested_at, ",
        ms!("last_heartbeat_at"),
        " AS last_heartbeat_at, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at ",
        "FROM plan_runs ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading plan_runs")?
    {
        snapshot.runs.push(Run {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            driver: row.try_get("driver")?,
            status: row.try_get("status")?,
            model: row.try_get("model")?,
            branch: row.try_get("branch")?,
            checkout_id: row.try_get("checkout_id")?,
            cancel_requested_at: row.try_get("cancel_requested_at")?,
            last_heartbeat_at: row.try_get("last_heartbeat_at")?,
            settled_reason: row.try_get("settled_reason")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, plan_run_id::text AS plan_run_id, model, ",
        ms!("started_at"),
        " AS started_at, ",
        ms!("ended_at"),
        " AS ended_at ",
        "FROM work_sessions ORDER BY started_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading work_sessions")?
    {
        snapshot.sessions.push(Session {
            id: row.try_get("id")?,
            plan_run_id: row.try_get("plan_run_id")?,
            model: row.try_get("model")?,
            started_at: row.try_get("started_at")?,
            ended_at: row.try_get("ended_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, session_id::text AS session_id, plan_id::text AS plan_id, ",
        "task_id::text AS task_id, ",
        ms!("attached_at"),
        " AS attached_at ",
        "FROM work_session_subjects ORDER BY attached_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading work_session_subjects")?
    {
        snapshot.subjects.push(Subject {
            id: row.try_get("id")?,
            session_id: row.try_get("session_id")?,
            plan_id: row.try_get("plan_id")?,
            task_id: row.try_get("task_id")?,
            attached_at: row.try_get("attached_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, session_id::text AS session_id, type, lifecycle, ",
        "payload::text AS payload, ",
        ms!("produced_at"),
        " AS produced_at ",
        "FROM work_artifacts ORDER BY produced_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading work_artifacts")?
    {
        snapshot.artifacts.push(Artifact {
            id: row.try_get("id")?,
            session_id: row.try_get("session_id")?,
            kind: row.try_get("type")?,
            lifecycle: row.try_get("lifecycle")?,
            payload: row.try_get("payload")?,
            produced_at: row.try_get("produced_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, plan_id::text AS plan_id, task_id::text AS task_id, iteration, ",
        "content, ",
        ms!("created_at"),
        " AS created_at ",
        "FROM plan_output_stream ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading plan_output_stream")?
    {
        snapshot.output.push(Output {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            task_id: row.try_get("task_id")?,
            iteration: row.try_get::<Option<i32>, _>("iteration")?.map(i64::from),
            content: row.try_get("content")?,
            created_at: row.try_get("created_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, content, author, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        "deleted_at IS NOT NULL AS deleted FROM notes ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading notes")?
    {
        snapshot.notes.push(Note {
            id: row.try_get("id")?,
            content: row.try_get("content")?,
            author: row.try_get("author")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, plan_id::text AS plan_id, kind, body, status, ",
        "plan_run_id::text AS plan_run_id, delivered_to_task_id::text AS delivered_to_task_id, ",
        ms!("delivered_at"),
        " AS delivered_at, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at ",
        "FROM plan_messages ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading plan_messages")?
    {
        snapshot.messages.push(Message {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            kind: row.try_get("kind")?,
            body: row.try_get("body")?,
            status: row.try_get("status")?,
            plan_run_id: row.try_get("plan_run_id")?,
            delivered_to_task_id: row.try_get("delivered_to_task_id")?,
            delivered_at: row.try_get("delivered_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, name, sort_order, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at FROM agent_conversation_groups ORDER BY sort_order, created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading agent_conversation_groups")?
    {
        snapshot.conversation_groups.push(ConversationGroup {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            sort_order: i64::from(row.try_get::<i32, _>("sort_order")?),
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, title, status, pinned, group_id::text AS group_id, model_provider, model_name, ",
        "metadata::text AS metadata, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, ",
        ms!("deleted_at"),
        " AS deleted_at FROM agent_conversations ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading agent_conversations")?
    {
        snapshot.conversations.push(Conversation {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            pinned: row.try_get("pinned")?,
            group_id: row.try_get("group_id")?,
            model_provider: row.try_get("model_provider")?,
            model_name: row.try_get("model_name")?,
            metadata: row.try_get("metadata")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted_at: row.try_get("deleted_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, conversation_id::text AS conversation_id, role, content, ",
        "sort_order, tool_metadata::text AS tool_metadata, ",
        ms!("created_at"),
        " AS created_at ",
        "FROM agent_conversation_messages ORDER BY conversation_id, sort_order"
    ))
    .fetch_all(pool)
    .await
    .context("reading agent_conversation_messages")?
    {
        snapshot.conversation_messages.push(ConversationMessage {
            id: row.try_get("id")?,
            conversation_id: row.try_get("conversation_id")?,
            role: row.try_get("role")?,
            content: row.try_get("content")?,
            sort_order: i64::from(row.try_get::<i32, _>("sort_order")?),
            tool_metadata: row.try_get("tool_metadata")?,
            created_at: row.try_get("created_at")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, provider, external_account_id, credential_kind, email, org_id, ",
        "org_name, plan, ",
        ms!("first_seen_at"),
        " AS first_seen_at, ",
        ms!("last_seen_at"),
        " AS last_seen_at FROM agent_accounts ORDER BY first_seen_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading agent_accounts")?
    {
        snapshot.agent_accounts.push(AgentAccount {
            id: row.try_get("id")?,
            provider: row.try_get("provider")?,
            external_account_id: row.try_get("external_account_id")?,
            credential_kind: row.try_get("credential_kind")?,
            email: row.try_get("email")?,
            org_id: row.try_get("org_id")?,
            org_name: row.try_get("org_name")?,
            plan: row.try_get("plan")?,
            first_seen_at: row.try_get("first_seen_at")?,
            last_seen_at: row.try_get("last_seen_at")?,
        });
    }

    for row in sqlx::query(
        "SELECT message_id::text AS message_id, agent_account_id::text AS agent_account_id \
         FROM agent_token_usage \
         WHERE message_id IS NOT NULL AND agent_account_id IS NOT NULL \
         ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await
    .context("reading agent_token_usage")?
    {
        snapshot.account_links.push(AccountLink {
            message_id: row.try_get("message_id")?,
            agent_account_id: row.try_get("agent_account_id")?,
        });
    }

    let mut webhook_triggers: std::collections::HashMap<String, WebhookTrigger> =
        std::collections::HashMap::new();
    for row in sqlx::query(
        "SELECT scheduled_agent_job_id::text AS job_id, signature_preset, \
         timestamp_tolerance_seconds, filters::text AS filters, delivery_id_header, \
         coalesce_window_ms, rate_limit_per_minute \
         FROM scheduled_agent_job_webhook_triggers",
    )
    .fetch_all(pool)
    .await
    .context("reading scheduled_agent_job_webhook_triggers")?
    {
        webhook_triggers.insert(
            row.try_get("job_id")?,
            WebhookTrigger {
                signature_preset: row.try_get("signature_preset")?,
                timestamp_tolerance_seconds: i64::from(
                    row.try_get::<i32, _>("timestamp_tolerance_seconds")?,
                ),
                filters: row.try_get("filters")?,
                delivery_id_header: row.try_get("delivery_id_header")?,
                coalesce_window_ms: i64::from(row.try_get::<i32, _>("coalesce_window_ms")?),
                rate_limit_per_minute: i64::from(row.try_get::<i32, _>("rate_limit_per_minute")?),
            },
        );
    }
    for row in sqlx::query(concat!(
        "SELECT id::text AS id, name, prompt, driver_id, model, schedule_kind, cron_pattern, ",
        "interval_ms, timezone, timeout_ms, enabled, misfire_policy, ",
        "repository_checkout_id::text AS repository_checkout_id, cwd, ",
        ms!("run_at"),
        " AS run_at, ",
        ms!("last_run_at"),
        " AS last_run_at, ",
        ms!("created_at"),
        " AS created_at, ",
        ms!("updated_at"),
        " AS updated_at, deleted_at IS NOT NULL AS deleted ",
        "FROM scheduled_agent_jobs ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading scheduled_agent_jobs")?
    {
        let id: String = row.try_get("id")?;
        snapshot.scheduled_jobs.push(ScheduledJob {
            webhook: webhook_triggers.remove(&id),
            id,
            name: row.try_get("name")?,
            prompt: row.try_get("prompt")?,
            driver_id: row.try_get("driver_id")?,
            model: row.try_get("model")?,
            schedule_kind: row.try_get("schedule_kind")?,
            cron_pattern: row.try_get("cron_pattern")?,
            interval_ms: row.try_get::<Option<i32>, _>("interval_ms")?.map(i64::from),
            run_at: row.try_get("run_at")?,
            timezone: row.try_get("timezone")?,
            timeout_ms: row.try_get::<Option<i32>, _>("timeout_ms")?.map(i64::from),
            enabled: row.try_get("enabled")?,
            misfire_policy: row.try_get("misfire_policy")?,
            repository_checkout_id: row.try_get("repository_checkout_id")?,
            cwd: row.try_get("cwd")?,
            last_run_at: row.try_get("last_run_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
            deleted: row.try_get("deleted")?,
        });
    }

    for row in sqlx::query(concat!(
        "SELECT id::text AS id, scheduled_agent_job_id::text AS job_id, status, trigger, ",
        "exit_code, error_message, repository_checkout_id::text AS repository_checkout_id, ",
        "resolved_cwd, usage_limit_type, ",
        ms!("usage_limit_resets_at"),
        " AS usage_limit_resets_at, ",
        ms!("scheduled_for"),
        " AS scheduled_for, ",
        ms!("started_at"),
        " AS started_at, ",
        ms!("finished_at"),
        " AS finished_at, ",
        ms!("created_at"),
        " AS created_at FROM scheduled_agent_job_runs ORDER BY created_at, id"
    ))
    .fetch_all(pool)
    .await
    .context("reading scheduled_agent_job_runs")?
    {
        snapshot.scheduled_job_runs.push(ScheduledJobRun {
            id: row.try_get("id")?,
            job_id: row.try_get("job_id")?,
            status: row.try_get("status")?,
            trigger: row.try_get("trigger")?,
            exit_code: row.try_get::<Option<i32>, _>("exit_code")?.map(i64::from),
            error_message: row.try_get("error_message")?,
            repository_checkout_id: row.try_get("repository_checkout_id")?,
            resolved_cwd: row.try_get("resolved_cwd")?,
            usage_limit_type: row.try_get("usage_limit_type")?,
            usage_limit_resets_at: row.try_get("usage_limit_resets_at")?,
            scheduled_for: row.try_get("scheduled_for")?,
            started_at: row.try_get("started_at")?,
            finished_at: row.try_get("finished_at")?,
            created_at: row.try_get("created_at")?,
        });
    }

    snapshot.plan_embeddings = read_embeddings(pool, false).await?;
    snapshot.task_embeddings = read_embeddings(pool, true).await?;
    Ok(snapshot)
}

/// The plan or task embeddings. `embedding::real[]` is pgvector's cast to a plain float array.
async fn read_embeddings(pool: &PgPool, tasks: bool) -> anyhow::Result<Vec<Embedding>> {
    let sql = if tasks {
        "SELECT task_id::text AS entity_id, content, embedding_model, embedding::real[] AS vector \
         FROM task_embeddings ORDER BY created_at, id"
    } else {
        "SELECT plan_id::text AS entity_id, content, embedding_model, embedding::real[] AS vector \
         FROM plan_embeddings ORDER BY created_at, id"
    };
    sqlx::query(sql)
        .fetch_all(pool)
        .await
        .context("reading embeddings")?
        .iter()
        .map(|row| {
            Ok(Embedding {
                entity_id: row.try_get("entity_id")?,
                content: row.try_get("content")?,
                model: row.try_get("embedding_model")?,
                vector: row.try_get("vector")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENV: &str = r#"
# comment
POSTGRES_HOST="host.docker.internal"
POSTGRES_DB="openthrottle" # ✏️ CHANGE THIS ✏️
POSTGRES_PASSWORD='p#ss word'
POSTGRES_PORT="6010"
POSTGRES_USER=bob # trailing
POSTGRES_VERSION="18"
"#;

    #[test]
    fn env_values_unquote_and_drop_inline_comments() {
        assert_eq!(
            env_value(ENV, "POSTGRES_DB").as_deref(),
            Some("openthrottle")
        );
        assert_eq!(
            env_value(ENV, "POSTGRES_PASSWORD").as_deref(),
            Some("p#ss word")
        );
        assert_eq!(env_value(ENV, "POSTGRES_USER").as_deref(), Some("bob"));
        assert_eq!(env_value(ENV, "POSTGRES"), None, "a key is matched whole");
        assert_eq!(env_value(ENV, "NOPE"), None);
    }

    #[test]
    fn the_last_assignment_wins() {
        assert_eq!(env_value("A=1\nA=2\n", "A").as_deref(), Some("2"));
    }

    #[test]
    fn the_docker_host_becomes_localhost() -> anyhow::Result<()> {
        let options = options_from_env(ENV)?;
        assert_eq!(options.get_host(), "localhost");
        assert_eq!(options.get_port(), 6010);
        assert_eq!(options.get_database(), Some("openthrottle"));
        let other = ENV
            .replace("host.docker.internal", "db.internal")
            .replace("6010", "5432");
        let options = options_from_env(&other)?;
        assert_eq!(
            (options.get_host(), options.get_port()),
            ("db.internal", 5432)
        );
        Ok(())
    }

    #[test]
    fn a_missing_value_is_named() {
        let err = options_from_env("POSTGRES_HOST=x\n").unwrap_err();
        assert!(err.to_string().contains("POSTGRES_PORT"), "{err}");
    }
}
