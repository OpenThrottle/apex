//! Work-session and work-ledger tools: begin_task_session, attach_session_subject, end_session,
//! get_work_sessions, record_artifact.
//!
//! v1 kept the open session in the MCP process, so none of these take a session id: the session
//! the agent began is the one `end_session` ends and `record_artifact` attributes to.

use std::sync::Arc;

use ot_client::domain::{
    ArtifactKind, PlanId, Repository, RepositoryId, SessionId, TaskId, WorkSession,
};
use ot_client::{Client, OtApiClient};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::state::{CurrentSession, Shared, Subject};
use crate::support::{
    Outcome, ToolDef, ToolError, ToolResult, id, non_blank, opt_id, pretty, to_json, tool,
};

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<BeginTask, _, _>(
            "begin_task_session",
            "Start a work session for ONE task, declaring the model that does its work, and \
             attach it to (planId, taskId). Closes the previous session first so each task gets \
             its own - a session's model is fixed when it opens and cannot be changed later, so \
             this is the only way different tasks in one run can record different models. Call it \
             as you start each task. `model` is whatever actually did the work (the subagent's \
             model when you delegated, your own otherwise); it is a declaration you own, never a \
             guess - omit it and the session honestly records no model. summary is accepted for \
             v1 compatibility and not stored. Read it back with get_work_sessions.",
            begin_task_session,
        ),
        tool::<AttachSubject, _, _>(
            "attach_session_subject",
            "Attach the current work session to a plan (and optionally a task), so the artifacts \
             you record are tied to that work. With a taskId, a session for that task is opened \
             if the current one is not already for it.",
            attach_session_subject,
        ),
        tool::<EndSession, _, _>(
            "end_session",
            "Close the current work session, optionally with a summary of what was done (kept as \
             a plan output line). No-op if no session is active.",
            end_session,
        ),
        tool::<WorkSessions, _, _>(
            "get_work_sessions",
            "List the work sessions attached to a plan, newest first: which task, which model \
             (when the launcher reported one), and when the session started and ended. Use it to \
             attribute an executed plan to the agent that ran it. Bounded; pass limit to widen or \
             narrow (default 25, max 100).",
            get_work_sessions,
        ),
        tool::<RecordArtifact, _, _>(
            "record_artifact",
            "Record an output you produced for the plan (and task) the session is attached to \
             (attach_session_subject first): a git_commit, pull_request or screenshot. \
             payloadJson is the JSON payload for the type, e.g. git_commit \
             {\"repo\":\"owner/repo\",\"sha\":\"<full sha>\"}, pull_request \
             {\"repo\":\"owner/repo\",\"number\":123}, screenshot {\"path\":\"<image file>\"}. \
             A screenshot is a PNG, JPEG, GIF or WebP of the running app (at most 10 MiB) taken \
             for the session's task (in a loop run, the task being worked), during a run of its \
             plan; a relative path is read from your \
             working directory, and OpenThrottle keeps a copy, since the worktree is deleted. repo \
             is matched against your registered repositories' remotes (repositoryId may be given \
             instead); without either, the plan's repository is used. document and deployment \
             artifacts are not recorded in apex. Self-report artifacts as you create them.",
            record_artifact,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BeginTask {
    plan_id: String,
    task_id: String,
    /// Whatever model did the work; anything that is not a string records no model.
    #[serde(default)]
    model: Value,
    #[serde(default)]
    summary: Option<String>,
}

fn subject_json(plan_id: PlanId, task_id: Option<TaskId>, session_id: Option<SessionId>) -> Value {
    json!({
        "sessionId": session_id.map(|id| id.to_string()),
        "planId": plan_id.to_string(),
        "taskId": task_id.map(|id| id.to_string()),
    })
}

/// Open a session for the task and make it the agent's current one.
async fn open_task_session(
    shared: &Shared,
    client: &Client,
    plan_id: PlanId,
    task_id: TaskId,
    model: Option<&str>,
) -> Result<WorkSession, ToolError> {
    let session = client
        .session_begin_task(plan_id, task_id, model.map(str::to_owned))
        .await?;
    shared.update_session(|state| {
        state.current = Some(CurrentSession {
            id: session.id,
            plan_id,
            task_id,
        });
        state.subject = Some(Subject {
            plan_id,
            task_id: Some(task_id),
        });
    });
    Ok(session)
}

async fn begin_task_session(shared: Arc<Shared>, args: BeginTask) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: TaskId = id("taskId", &args.task_id)?;
    // Attribution must never fail a call: a malformed model degrades to "not observable".
    let model = args
        .model
        .as_str()
        .and_then(|model| non_blank(Some(model.to_owned())));
    let _ = args.summary;
    let client = shared.client().await?;
    let session = open_task_session(&shared, &client, plan_id, task_id, model.as_deref()).await?;
    let attribution = model.as_deref().map_or_else(
        || "no model (not observable)".to_owned(),
        |m| format!("model {m}"),
    );
    Ok(Outcome::new(
        format!(
            "Opened work session {} for task {task_id} on plan {plan_id}, {attribution}.",
            session.id
        ),
        json!({
            "model": model,
            "sessionId": session.id.to_string(),
            "subject": subject_json(plan_id, Some(task_id), Some(session.id)),
        }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachSubject {
    plan_id: String,
    #[serde(default)]
    task_id: Option<String>,
}

async fn attach_session_subject(shared: Arc<Shared>, args: AttachSubject) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let task_id: Option<TaskId> = opt_id("taskId", args.task_id.as_deref())?;
    let client = shared.client().await?;
    if client.plan_get(plan_id).await?.is_none() {
        return Err(ToolError::new(format!("plan not found: {plan_id}")));
    }
    let current = shared.session().current;
    let session_id = match (task_id, current) {
        (Some(task), Some(cur)) if cur.plan_id == plan_id && cur.task_id == task => Some(cur.id),
        (Some(task), _) => Some(
            open_task_session(&shared, &client, plan_id, task, None)
                .await?
                .id,
        ),
        (None, Some(cur)) if cur.plan_id == plan_id => Some(cur.id),
        (None, _) => None,
    };
    shared.update_session(|state| state.subject = Some(Subject { plan_id, task_id }));
    let on_task = task_id.map_or_else(String::new, |task| format!(" / task {task}"));
    let text = match session_id {
        Some(session) => format!("Attached session {session} to plan {plan_id}{on_task}."),
        None => format!("Attached plan {plan_id} as the subject of recorded artifacts."),
    };
    Ok(Outcome::new(
        text,
        json!({ "subject": subject_json(plan_id, task_id, session_id) }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EndSession {
    #[serde(default)]
    summary: Option<String>,
}

async fn end_session(shared: Arc<Shared>, args: EndSession) -> ToolResult {
    let state = shared.session();
    let client = shared.client().await?;
    // The session this process began; failing that, the open one of the plan it is attached to.
    let open = match (state.current, state.subject) {
        (Some(cur), _) => Some((cur.id, cur.plan_id, cur.task_id)),
        (None, Some(subject)) => client
            .session_list(subject.plan_id)
            .await?
            .into_iter()
            .rev()
            .find(|session| session.ended_at.is_none())
            .map(|session| (session.id, session.plan_id, session.task_id)),
        (None, None) => None,
    };
    let Some((session_id, plan_id, task_id)) = open else {
        return Ok(Outcome::new(
            "No active work session.",
            json!({ "session": null }),
        ));
    };
    let session = client.session_end(session_id).await?;
    if let Some(summary) = non_blank(args.summary) {
        client
            .output_append(
                plan_id,
                format!("Session summary: {summary}"),
                Some(task_id),
                None,
            )
            .await?;
    }
    shared.update_session(|state| state.current = None);
    Ok(Outcome::new(
        format!("Closed work session {session_id}."),
        json!({ "session": to_json(&session)? }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkSessions {
    plan_id: String,
    #[serde(default)]
    limit: Option<i64>,
}

const SESSIONS_DEFAULT: usize = 25;
const SESSIONS_MAX: usize = 100;

async fn get_work_sessions(shared: Arc<Shared>, args: WorkSessions) -> ToolResult {
    let plan_id: PlanId = id("planId", &args.plan_id)?;
    let mut sessions = shared.client().await?.session_list(plan_id).await?;
    sessions.reverse();
    let total = sessions.len();
    let limit = args
        .limit
        .filter(|limit| *limit > 0)
        .map_or(SESSIONS_DEFAULT, |n| {
            usize::try_from(n).unwrap_or(SESSIONS_MAX)
        })
        .min(SESSIONS_MAX);
    sessions.truncate(limit);
    let shown = if sessions.len() < total {
        format!(" (showing {} most recent)", sessions.len())
    } else {
        String::new()
    };
    Ok(Outcome::new(
        format!(
            "{total} work session(s) on plan {plan_id}{shown}.\n{}",
            pretty(&sessions)
        ),
        json!({ "sessions": to_json(&sessions)?, "totalCount": total }),
    ))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordArtifact {
    #[serde(rename = "type")]
    kind: String,
    payload_json: String,
    /// Accepted for v1 compatibility; not stored.
    #[serde(default)]
    message: Option<String>,
}

/// `owner/repo` from a registered remote such as `https://github.com/owner/repo`.
fn remote_slug(repository: &Repository) -> Option<String> {
    let url = repository.remote_url.as_deref()?.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let mut parts = url.rsplit('/');
    let repo = parts.next()?;
    let owner = parts.next()?;
    Some(format!("{owner}/{repo}").to_ascii_lowercase())
}

async fn resolve_repository(
    client: &Client,
    payload: &Value,
    plan_id: PlanId,
) -> Result<RepositoryId, ToolError> {
    if let Some(explicit) = payload.get("repositoryId").and_then(Value::as_str) {
        return id("repositoryId", explicit);
    }
    let repositories = client.repository_list(None).await?;
    if let Some(repo) = payload.get("repo").and_then(Value::as_str) {
        let wanted = repo.trim().to_ascii_lowercase();
        return repositories
            .iter()
            .find(|repository| remote_slug(repository).as_deref() == Some(wanted.as_str()))
            .map(|repository| repository.id)
            .ok_or_else(|| {
                ToolError::new(format!(
                    "no registered repository has the remote {repo}; register it first"
                ))
            });
    }
    let plan = client
        .plan_get(plan_id)
        .await?
        .ok_or_else(|| ToolError::new(format!("plan not found: {plan_id}")))?;
    if let Some(repository) = plan.repository_id {
        return id("repositoryId", &repository);
    }
    match repositories.as_slice() {
        [only] => Ok(only.id),
        _ => Err(ToolError::new(
            "name the repository: payloadJson needs repo (owner/repo) or repositoryId",
        )),
    }
}

/// `path` as an absolute path: a relative one is read from this process's working directory,
/// which is the agent's.
fn absolute(path: &str, cwd: Option<&std::path::Path>) -> Result<String, ToolError> {
    let path = std::path::Path::new(path);
    if path.is_absolute() {
        return Ok(path.display().to_string());
    }
    let cwd = cwd.ok_or_else(|| {
        ToolError::new(format!(
            "no working directory to read {} from: give an absolute path",
            path.display()
        ))
    })?;
    Ok(cwd.join(path).display().to_string())
}

/// The plan and task a loop run's agent works on, from the `OT_PLAN_ID` and `OT_TASK_ID` the
/// runner gives its processes: what `record_artifact` attributes to before any session call.
fn loop_subject() -> Option<Subject> {
    let read = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let plan_id = read("OT_PLAN_ID")?.trim().parse().ok()?;
    let task_id = read("OT_TASK_ID").and_then(|id| id.trim().parse().ok());
    Some(Subject { plan_id, task_id })
}

async fn record_artifact(shared: Arc<Shared>, args: RecordArtifact) -> ToolResult {
    let _ = args.message;
    let kind: ArtifactKind = match args.kind.trim() {
        "git_commit" => ArtifactKind::GitCommit,
        "pull_request" => ArtifactKind::PullRequest,
        "screenshot" => ArtifactKind::Screenshot,
        other => {
            return Err(ToolError::new(format!(
                "artifact type {other:?} is not recorded by apex; use git_commit, pull_request \
                 or screenshot"
            )));
        }
    };
    let payload: Value = serde_json::from_str(&args.payload_json)
        .map_err(|err| ToolError::new(format!("payloadJson is not valid JSON: {err}")))?;
    let Some(subject) = shared.session().subject.or_else(loop_subject) else {
        return Err(ToolError::new(
            "no plan to attribute the artifact to: call attach_session_subject (or \
             begin_task_session) first",
        ));
    };
    let (sha, pr_number, path) = match kind {
        ArtifactKind::GitCommit => {
            let sha = payload
                .get("sha")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("a git_commit payload needs sha"))?;
            (Some(sha.to_owned()), None, None)
        }
        ArtifactKind::PullRequest => {
            let number = ["number", "prNumber", "pr_number"]
                .into_iter()
                .find_map(|key| payload.get(key).and_then(Value::as_i64))
                .ok_or_else(|| ToolError::new("a pull_request payload needs number"))?;
            (None, Some(number), None)
        }
        ArtifactKind::Screenshot => {
            if subject.task_id.is_none() {
                return Err(ToolError::new(
                    "a screenshot belongs to a task: call begin_task_session (or \
                     attach_session_subject with a taskId) first",
                ));
            }
            let path = payload
                .get("path")
                .and_then(Value::as_str)
                .and_then(|path| non_blank(Some(path.to_owned())))
                .ok_or_else(|| ToolError::new("a screenshot payload needs path"))?;
            (None, None, Some(absolute(&path, shared.cwd())?))
        }
    };
    let client = shared.client().await?;
    let repository = resolve_repository(&client, &payload, subject.plan_id).await?;
    let artifact = client
        .ledger_record_artifact(
            subject.plan_id,
            subject.task_id,
            kind,
            repository,
            sha,
            pr_number,
            path,
        )
        .await?;
    Ok(Outcome::new(
        format!(
            "Recorded {kind} artifact for plan {}.\n{}",
            subject.plan_id,
            pretty(&artifact)
        ),
        json!({ "artifact": to_json(&artifact)? }),
    ))
}
