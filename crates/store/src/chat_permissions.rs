//! Tool-permission requests of a chat turn (plan decisions 4 and 6): recorded when the agent asks,
//! answered once, and read back while pending.
//!
//! Every change also appends the matching chat event (`permissionRequested` /
//! `permissionResolved`) in the same transaction, so the request and its answer are replayed to
//! subscribers and by `chat.turns` like any other event, and the table is only what makes an
//! answer once-only and checkable.
//!
//! # Questions
//!
//! A clarifying question (`AskUserQuestion`) is a request of the same lifecycle, recorded by
//! [`Store::record_question`] and answered by [`Store::answer_question`]. Its events are
//! `questionAsked` / `questionAnswered`; a cancel or an interruption resolves it like a tool prompt
//! ([`Store::answer_permission_request`] with a deny), and appends `questionAnswered` with no
//! answers.
//!
//! # Secrets
//!
//! A secret the agent asks for with `request_secret` (plan 01a2c5bb) is a request too, recorded by
//! [`Store::record_secret_request`] and answered by [`Store::answer_secret_request`]. Its events are
//! `secretRequested` / `secretResolved`. No rule ever answers one, and the value never comes here:
//! the caller saves it first and says which file it went to.
//!
//! # Settled turns
//!
//! A user can answer only while the turn is `RUNNING` ([`Refusal::PermissionTurnSettled`]
//! otherwise). The runner's own resolutions (`Cancel`, `Interrupted`) are allowed whatever the
//! turn's status, so it can resolve the pending request before or after it settles the turn; both
//! still fail with [`Refusal::PermissionAlreadyAnswered`] when the request is already answered.

use ot_api::domain::{
    CHILD_REQUEST_EVENT, ChatAgentEvent, ChatEvent, ChatId, ChatSecretId, ChatTurnId, CheckoutId,
    ChildRequest, MAX_TURN_ATTACHMENTS, PermissionAnswer, PermissionRequest, PermissionResolvedBy,
    QUESTION_TOOL, Question, QuestionAnswers, QuestionAttachments, QuestionFiles, SECRET_TOOL,
    SecretAsk, SecretOutcome, TurnStatus, UnixMillis,
};

use crate::automation_runs::turn_allowed_commands_in;
use crate::chat_rules::rules_in;
use crate::chats::{get_chat_in, get_turn_in, insert_chat_event_in};
use crate::repository_rules::{repository_rules_in, thread_checkouts_in};
use crate::{Refusal, Store, StoreError};

struct RequestRow {
    turn_id: String,
    request_id: String,
    tool: String,
    input_json: String,
    description: Option<String>,
    blocked_path: Option<String>,
    requested_at: i64,
    decision: Option<String>,
    deny_message: Option<String>,
    decided_by: Option<String>,
    decided_at: Option<i64>,
    questions_json: Option<String>,
    answers_json: Option<String>,
    answer_files_json: Option<String>,
    secret_json: Option<String>,
    secret_file_id: Option<String>,
}

impl TryFrom<RequestRow> for PermissionRequest {
    type Error = StoreError;

    fn try_from(row: RequestRow) -> Result<Self, StoreError> {
        let answer = match row.decision.as_deref() {
            None => None,
            Some("allow") => Some(PermissionAnswer::Allow),
            Some("deny") => Some(PermissionAnswer::Deny {
                message: row.deny_message,
            }),
            Some(other) => return Err(StoreError::corrupt(format!("permission decision {other}"))),
        };
        Ok(Self {
            turn_id: row.turn_id.parse().map_err(StoreError::corrupt)?,
            request_id: row.request_id,
            tool: row.tool,
            input: serde_json::from_str(&row.input_json).map_err(StoreError::corrupt)?,
            description: row.description,
            blocked_path: row.blocked_path,
            requested_at: UnixMillis(row.requested_at),
            answer,
            decided_by: row
                .decided_by
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(StoreError::corrupt)?,
            decided_at: row.decided_at.map(UnixMillis),
            questions: row
                .questions_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(StoreError::corrupt)?,
            answers: row
                .answers_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(StoreError::corrupt)?,
            files: row
                .answer_files_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(StoreError::corrupt)?,
            secret: row
                .secret_json
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(StoreError::corrupt)?,
            secret_file_id: row
                .secret_file_id
                .as_deref()
                .map(str::parse)
                .transpose()
                .map_err(StoreError::corrupt)?,
        })
    }
}

/// What the agent is told when the user declines a question.
pub const DECLINED: &str =
    "The user declined to answer. Continue without the answer, or ask in your reply.";

/// The tool a shell command is asked for with.
const SHELL_TOOL: &str = "Bash";

/// Whether an automation turn's `allowed` commands cover a request of `tool` with `input`: a shell
/// command, inside the thread's folders and the sandbox, every part of which some entry matches
/// (`ot_automation::command_matches`). Never for a turn with no allowed commands.
fn automation_allows(
    allowed: &[String],
    tool: &str,
    input: &serde_json::Value,
    blocked_path: Option<&str>,
) -> bool {
    if allowed.is_empty() || tool != SHELL_TOOL || blocked_path.is_some() {
        return false;
    }
    let unsandboxed = input
        .get("dangerouslyDisableSandbox")
        .is_some_and(|v| v.as_bool().unwrap_or(true));
    !unsandboxed
        && input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|command| ot_automation::command_matches(allowed, command))
}

/// Whether a rule of a repository the turn works in covers a request.
async fn repository_allows(
    conn: &mut sqlx::SqliteConnection,
    targets: &[CheckoutId],
    tool: &str,
    input: &serde_json::Value,
    blocked_path: Option<&str>,
) -> Result<bool, StoreError> {
    let checkouts = thread_checkouts_in(conn, targets).await?;
    let mut repositories: Vec<_> = checkouts.iter().map(|c| c.repository_id).collect();
    repositories.sort_unstable();
    repositories.dedup();
    for repository in repositories {
        if repository_rules_in(conn, repository)
            .await?
            .iter()
            .any(|rule| rule.matches(tool, input, blocked_path, &checkouts))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A request to record.
struct NewRequest<'a> {
    request_id: &'a str,
    tool: &'a str,
    input: &'a serde_json::Value,
    description: Option<&'a str>,
    blocked_path: Option<&'a str>,
    questions: Option<&'a [Question]>,
    secret: Option<&'a SecretAsk>,
}

/// Which kind of request an answer is for.
#[derive(Clone, Copy)]
enum Expect {
    ToolPrompt,
    Question,
    Secret,
    Any,
}

async fn get_request_in(
    conn: &mut sqlx::SqliteConnection,
    turn_id: &str,
    request_id: &str,
) -> Result<Option<PermissionRequest>, StoreError> {
    sqlx::query_as!(
        RequestRow,
        r#"SELECT turn_id AS "turn_id!", request_id AS "request_id!", tool AS "tool!",
                  input_json AS "input_json!", description, blocked_path,
                  requested_at AS "requested_at!", decision, deny_message, decided_by, decided_at,
                  questions_json, answers_json, answer_files_json, secret_json,
                  secret_file_id
           FROM chat_permission_requests WHERE turn_id = ?1 AND request_id = ?2"#,
        turn_id,
        request_id,
    )
    .fetch_optional(conn)
    .await?
    .map(PermissionRequest::try_from)
    .transpose()
}

/// The first requests of a turn that were refused because nobody answered, oldest first.
pub(crate) async fn unanswered_requests_in(
    conn: &mut sqlx::SqliteConnection,
    turn_id: &str,
    limit: u32,
) -> Result<Vec<PermissionRequest>, StoreError> {
    sqlx::query_as!(
        RequestRow,
        r#"SELECT turn_id AS "turn_id!", request_id AS "request_id!", tool AS "tool!",
                  input_json AS "input_json!", description, blocked_path,
                  requested_at AS "requested_at!", decision, deny_message, decided_by, decided_at,
                  questions_json, answers_json, answer_files_json, secret_json,
                  secret_file_id
           FROM chat_permission_requests
           WHERE turn_id = ?1 AND decided_by = 'unanswered'
           ORDER BY requested_at, rowid
           LIMIT ?2"#,
        turn_id,
        limit,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(PermissionRequest::try_from)
    .collect()
}

/// The request `turn_id` is stuck on: its own oldest open one, else the oldest that a thread below
/// its chat opened since `since` (the turn waits for the agents it delegated to).
pub(crate) async fn blocking_request_in(
    conn: &mut sqlx::SqliteConnection,
    chat_id: &str,
    turn_id: &str,
    since: i64,
) -> Result<Option<PermissionRequest>, StoreError> {
    sqlx::query_as!(
        RequestRow,
        r#"WITH RECURSIVE below (id, depth) AS (
               SELECT id, 1 FROM chats WHERE parent_chat_id = ?1
               UNION
               SELECT c.id, below.depth + 1 FROM chats c JOIN below ON c.parent_chat_id = below.id
               WHERE below.depth < 32
           )
           SELECT r.turn_id AS "turn_id!", r.request_id AS "request_id!", r.tool AS "tool!",
                  r.input_json AS "input_json!", r.description, r.blocked_path,
                  r.requested_at AS "requested_at!", r.decision, r.deny_message, r.decided_by,
                  r.decided_at, r.questions_json, r.answers_json, r.answer_files_json, r.secret_json,
                  r.secret_file_id
           FROM chat_permission_requests r JOIN chat_turns t ON t.id = r.turn_id
           WHERE r.decision IS NULL
             AND (r.turn_id = ?2
                  OR (t.status = 'RUNNING' AND r.requested_at >= ?3
                      AND t.chat_id IN (SELECT id FROM below)))
           ORDER BY r.turn_id = ?2 DESC, r.requested_at, r.rowid
           LIMIT 1"#,
        chat_id,
        turn_id,
        since,
    )
    .fetch_optional(conn)
    .await?
    .map(PermissionRequest::try_from)
    .transpose()
}

/// How far up a child's request is mirrored, and how far `chat.cancel` and the archive guard look
/// down: deeper chains are cut, never looped.
const MAX_DEPTH: usize = 32;

/// `event` without the values `scrubber` knows.
fn clean_event(
    scrubber: Option<&crate::Scrubber>,
    event: &ChatAgentEvent,
) -> Result<ChatAgentEvent, StoreError> {
    let Some(scrubber) = scrubber else {
        return Ok(event.clone());
    };
    let mut payload = serde_json::to_value(event).map_err(StoreError::corrupt)?;
    scrubber.payload(&mut payload);
    serde_json::from_value(payload).map_err(StoreError::corrupt)
}

/// Mirror a child's request or answer onto every chat above it as a `childRequest` event, under
/// each one's running turn when it has one (plan 01a2344c). Returns the events to publish and the
/// chats whose attention moved.
async fn mirror_to_ancestors_in(
    secrets: &crate::LiveSecrets,
    conn: &mut sqlx::SqliteConnection,
    chat_id: ChatId,
    turn_id: ChatTurnId,
    event: &ChatAgentEvent,
) -> Result<(Vec<ChatEvent>, Vec<ChatId>), StoreError> {
    let Some(child) = get_chat_in(conn, &chat_id.to_string()).await? else {
        return Ok((Vec::new(), Vec::new()));
    };
    let payload = serde_json::to_value(ChildRequest {
        child_chat_id: child.id,
        child_title: child.title.clone(),
        child_turn_id: turn_id,
        event: event.clone(),
    })
    .map_err(StoreError::corrupt)?;
    let mut events = Vec::new();
    let mut ancestors = Vec::new();
    let mut next = child.parent_chat_id;
    while let Some(id) = next {
        if id == chat_id || ancestors.contains(&id) || ancestors.len() >= MAX_DEPTH {
            break;
        }
        let key = id.to_string();
        let Some(ancestor) = get_chat_in(conn, &key).await? else {
            break;
        };
        let running = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM chat_turns
               WHERE chat_id = ?1 AND status = 'RUNNING' ORDER BY seq DESC LIMIT 1"#,
            key,
        )
        .fetch_optional(&mut *conn)
        .await?;
        events.push(
            insert_chat_event_in(
                secrets,
                conn,
                &key,
                running.as_deref(),
                CHILD_REQUEST_EVENT,
                &payload,
            )
            .await?,
        );
        ancestors.push(id);
        next = ancestor.parent_chat_id;
    }
    Ok((events, ancestors))
}

impl Store {
    /// Record that the agent of the running turn `turn_id` asks before using `tool`, and append a
    /// `permissionRequested` event. The turn must be `RUNNING`, and `request_id` new to it.
    pub async fn record_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        tool: &str,
        input: &serde_json::Value,
        description: Option<&str>,
        blocked_path: Option<&str>,
    ) -> Result<PermissionRequest, StoreError> {
        let event = ChatAgentEvent::PermissionRequested {
            request_id: request_id.to_owned(),
            tool: tool.to_owned(),
            input: input.clone(),
            description: description.map(str::to_owned),
            blocked_path: blocked_path.map(str::to_owned),
        };
        self.insert_request(
            turn_id,
            NewRequest {
                request_id,
                tool,
                input,
                description,
                blocked_path,
                questions: None,
                secret: None,
            },
            &event,
        )
        .await
    }

    /// Record that the agent of the running turn `turn_id` asks the user `questions` (the
    /// question tool's `input` is kept to answer it with), and append a `questionAsked` event.
    /// The turn must be `RUNNING`, and `request_id` new to it.
    pub async fn record_question(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        questions: &[Question],
        input: &serde_json::Value,
    ) -> Result<PermissionRequest, StoreError> {
        if questions.is_empty() {
            return Err(StoreError::Invalid(
                "a question needs a question".to_owned(),
            ));
        }
        let event = ChatAgentEvent::QuestionAsked {
            request_id: request_id.to_owned(),
            questions: questions.to_vec(),
        };
        self.insert_request(
            turn_id,
            NewRequest {
                request_id,
                tool: QUESTION_TOOL,
                input,
                description: None,
                blocked_path: None,
                questions: Some(questions),
                secret: None,
            },
            &event,
        )
        .await
    }

    /// Record that the agent of the running turn `turn_id` asks the user for a secret, and append a
    /// `secretRequested` event. The turn must be `RUNNING`, and `request_id` new to it. `Invalid`
    /// when the name itself has a live secret's value in it.
    pub async fn record_secret_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        ask: &SecretAsk,
    ) -> Result<PermissionRequest, StoreError> {
        let event = ChatAgentEvent::SecretRequested {
            request_id: request_id.to_owned(),
            ask: ask.clone(),
        };
        self.insert_request(
            turn_id,
            NewRequest {
                request_id,
                tool: SECRET_TOOL,
                input: &serde_json::json!({}),
                description: None,
                blocked_path: None,
                questions: None,
                secret: Some(ask),
            },
            &event,
        )
        .await
    }

    /// The open request of a turn for the same secret at the same place, if the agent asked already.
    pub async fn open_secret_request(
        &self,
        turn_id: ChatTurnId,
        ask: &SecretAsk,
    ) -> Result<Option<PermissionRequest>, StoreError> {
        let turn_key = turn_id.to_string();
        let ids = sqlx::query_scalar!(
            r#"SELECT request_id AS "request_id!" FROM chat_permission_requests
               WHERE turn_id = ?1 AND decision IS NULL AND secret_json IS NOT NULL
               ORDER BY requested_at, rowid"#,
            turn_key,
        )
        .fetch_all(&self.pool)
        .await?;
        for id in ids {
            let request = self.get_permission_request(turn_id, &id).await?;
            if let Some(request) = request
                && let Some(open) = &request.secret
                && (&open.name, &open.destination) == (&ask.name, &ask.destination)
            {
                return Ok(Some(request));
            }
        }
        Ok(None)
    }

    /// Record the user's answer to a secret request of a running turn, once, and append a
    /// `secretResolved` event. The caller has saved the value already. Refused as
    /// [`Store::answer_permission_request`] refuses, and `Invalid` when the request is not for a
    /// secret. [`SecretOutcome::Canceled`] is the runner's to give, not the user's.
    pub async fn answer_secret_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        outcome: SecretOutcome,
    ) -> Result<PermissionRequest, StoreError> {
        let (answer, file) = match outcome {
            SecretOutcome::Saved { file_id } => (PermissionAnswer::Allow, file_id),
            SecretOutcome::Declined { note } => (PermissionAnswer::Deny { message: note }, None),
            SecretOutcome::Canceled => {
                return Err(StoreError::Invalid(
                    "a user saves or declines a secret request".to_owned(),
                ));
            }
        };
        self.resolve(
            turn_id,
            request_id,
            answer,
            None,
            file,
            PermissionResolvedBy::User,
            Expect::Secret,
        )
        .await
    }

    async fn insert_request(
        &self,
        turn_id: ChatTurnId,
        new: NewRequest<'_>,
        event: &ChatAgentEvent,
    ) -> Result<PermissionRequest, StoreError> {
        let NewRequest {
            request_id,
            tool,
            input,
            description,
            blocked_path,
            questions,
            secret,
        } = new;
        let turn_key = turn_id.to_string();
        let input_kind = if secret.is_some() {
            ot_api::InputKind::Secret
        } else if questions.is_some() {
            ot_api::InputKind::Question
        } else {
            ot_api::InputKind::Approval
        };
        let input_json = input.to_string();
        let questions_json = questions
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &turn_key)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        if turn.status != TurnStatus::Running {
            return Err(StoreError::Invalid(format!(
                "the turn is {}, so it cannot ask for permission",
                turn.status
            )));
        }
        if get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .is_some()
        {
            return Err(StoreError::Invalid(format!(
                "permission request {request_id} is already recorded"
            )));
        }
        // A tool prompt a rule of the chat covers is answered here, in the same transaction that
        // records it: nobody is asked, the feed never sees a request, and a rule revoked a moment
        // ago is already gone from the table this reads.
        let is_tool_prompt = questions.is_none() && secret.is_none();
        let by_rule = is_tool_prompt
            && rules_in(&mut tx, &turn.chat_id.to_string())
                .await?
                .iter()
                .any(|rule| rule.spec.matches(tool, input, blocked_path));
        // So is one a rule of the request's repository covers (plan 01a29438): the checkouts the
        // turn works in say which repository that is, and where a file rule's path starts.
        let by_repository_rule = !by_rule
            && is_tool_prompt
            && repository_allows(&mut tx, &turn.targets, tool, input, blocked_path).await?;
        // A shell command the automation that started the turn allows is answered the same way
        // (plan 01a2804e, Q9). Only an automation turn carries the automation's commands, so a
        // follow-up the user sends in the thread is never answered from them (Q7).
        let by = if by_rule {
            Some(PermissionResolvedBy::Rule)
        } else if by_repository_rule {
            Some(PermissionResolvedBy::RepositoryRule)
        } else if is_tool_prompt
            && automation_allows(
                &turn_allowed_commands_in(&mut tx, &turn_key).await?,
                tool,
                input,
                blocked_path,
            )
        {
            Some(PermissionResolvedBy::Automation)
        } else {
            None
        };
        // The rules above read the request as the agent made it. What is stored and shown has no live
        // secret in it; the runner keeps the input to answer the agent with.
        let scrubber = self.secrets.scrubber(turn.chat_id);
        let clean = |text: &str| match &scrubber {
            Some(scrubber) => scrubber.text(text).into_owned(),
            None => text.to_owned(),
        };
        let input_json = match &scrubber {
            Some(scrubber) => {
                let mut input = input.clone();
                scrubber.json(&mut input);
                input.to_string()
            }
            None => input_json,
        };
        let questions_json = questions_json.map(|json| clean(&json));
        let secret_json = match secret {
            Some(ask) => {
                // The name becomes a file's name, so it cannot be masked like the reason.
                if clean(&ask.name) != ask.name {
                    return Err(StoreError::Invalid(
                        "a secret's name cannot be the value of a secret".to_owned(),
                    ));
                }
                let ask = SecretAsk {
                    reason: clean(&ask.reason),
                    ..ask.clone()
                };
                Some(serde_json::to_string(&ask).map_err(StoreError::corrupt)?)
            }
            None => None,
        };
        let description = description.map(clean);
        let blocked_path = blocked_path.map(clean);
        let event = &clean_event(scrubber.as_deref(), event)?;
        sqlx::query!(
            "INSERT INTO chat_permission_requests
                 (turn_id, request_id, tool, input_json, description, blocked_path, requested_at,
                  questions_json, secret_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            turn_key,
            request_id,
            tool,
            input_json,
            description,
            blocked_path,
            now,
            questions_json,
            secret_json,
        )
        .execute(&mut *tx)
        .await?;
        let chat_key = turn.chat_id.to_string();
        if let Some(by) = by {
            let (decision, decided_by) = (PermissionAnswer::Allow.as_str(), by.as_str());
            sqlx::query!(
                "UPDATE chat_permission_requests
                 SET decision = ?3, decided_by = ?4, decided_at = ?5
                 WHERE turn_id = ?1 AND request_id = ?2",
                turn_key,
                request_id,
                decision,
                decided_by,
                now,
            )
            .execute(&mut *tx)
            .await?;
            let asked = insert_chat_event_in(
                &self.secrets,
                &mut tx,
                &chat_key,
                Some(&turn_key),
                event.kind(),
                &serde_json::to_value(event).map_err(StoreError::corrupt)?,
            )
            .await?;
            let resolved = ChatAgentEvent::PermissionResolved {
                request_id: request_id.to_owned(),
                decision: PermissionAnswer::Allow,
                by,
            };
            let allowed = insert_chat_event_in(
                &self.secrets,
                &mut tx,
                &chat_key,
                Some(&turn_key),
                resolved.kind(),
                &serde_json::to_value(&resolved).map_err(StoreError::corrupt)?,
            )
            .await?;
            let request = get_request_in(&mut tx, &turn_key, request_id)
                .await?
                .ok_or(StoreError::NotFound("permission request"))?;
            tx.commit().await?;
            self.chat_hub.publish_event(asked);
            self.chat_hub.publish_event(allowed);
            return Ok(request);
        }
        crate::events::record_feed(
            &mut tx,
            &ot_api::FeedItem::InputRequested {
                chat_id: turn.chat_id,
                turn_id,
                request_id: request_id.to_owned(),
                input: input_kind,
            },
            UnixMillis(now),
        )
        .await?;
        let stored = insert_chat_event_in(
            &self.secrets,
            &mut tx,
            &chat_key,
            Some(&turn_key),
            event.kind(),
            &serde_json::to_value(event).map_err(StoreError::corrupt)?,
        )
        .await?;
        let (mirrored, ancestors) =
            mirror_to_ancestors_in(&self.secrets, &mut tx, turn.chat_id, turn_id, event).await?;
        let request = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        // A chat that needs the user is no longer settled or snoozed, nor is any chat above it.
        crate::chats::reactivate_in(&mut tx, turn.chat_id).await?;
        for ancestor in &ancestors {
            crate::chats::reactivate_in(&mut tx, *ancestor).await?;
        }
        tx.commit().await?;
        self.chat_hub.publish_event(stored);
        for event in mirrored {
            self.chat_hub.publish_event(event);
        }
        // The chat's attention moves (needs approval or input, or back to working), and so does
        // every chat above it.
        self.publish_chat_changed(turn.chat_id).await;
        for ancestor in ancestors {
            self.publish_chat_changed(ancestor).await;
        }
        Ok(request)
    }

    /// Answer a pending question of a running turn, once: `Some(answers)` from the user, `None`
    /// when they decline it. Appends a `questionAnswered` event. Refused as
    /// [`Store::answer_permission_request`] refuses, and `Invalid` when the request is a tool
    /// prompt, or an answer leaves a question out.
    pub async fn answer_question(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        answers: Option<QuestionAnswers>,
    ) -> Result<PermissionRequest, StoreError> {
        self.answer_question_with_files(turn_id, request_id, answers, QuestionAttachments::new())
            .await
    }

    /// [`Store::answer_question`] with uploaded files attached to the answers. A question with a
    /// file needs no words. `Invalid` also when a file is for no question of the request, was
    /// already sent, there are more than [`MAX_TURN_ATTACHMENTS`], or the question is declined.
    pub async fn answer_question_with_files(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        mut answers: Option<QuestionAnswers>,
        mut attachments: QuestionAttachments,
    ) -> Result<PermissionRequest, StoreError> {
        attachments.retain(|_, ids| !ids.is_empty());
        if let Some(answers) = &mut answers {
            for question in attachments.keys() {
                answers.entry(question.clone()).or_default();
            }
        } else if !attachments.is_empty() {
            return Err(StoreError::Invalid(
                "a declined question takes no files".to_owned(),
            ));
        }
        if attachments.values().map(Vec::len).sum::<usize>() > MAX_TURN_ATTACHMENTS {
            return Err(StoreError::Invalid(format!(
                "an answer can carry at most {MAX_TURN_ATTACHMENTS} attachments"
            )));
        }
        let answer = match &answers {
            Some(_) => PermissionAnswer::Allow,
            None => PermissionAnswer::Deny {
                message: Some(DECLINED.to_owned()),
            },
        };
        self.resolve(
            turn_id,
            request_id,
            answer,
            answers.map(|answers| (answers, attachments)),
            None,
            PermissionResolvedBy::User,
            Expect::Question,
        )
        .await
    }

    /// Answer a pending permission request, once, and append a `permissionResolved` event.
    ///
    /// Errors: `NotFound("permission request")` when the turn has no such request;
    /// [`Refusal::PermissionAlreadyAnswered`] when it already has its answer;
    /// [`Refusal::PermissionTurnSettled`] when `by` is [`PermissionResolvedBy::User`] and the turn
    /// is not `RUNNING`. The runner's own `Cancel` and `Interrupted` resolutions are allowed on a
    /// turn in any status (see the module docs).
    pub async fn answer_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        answer: PermissionAnswer,
        by: PermissionResolvedBy,
    ) -> Result<PermissionRequest, StoreError> {
        // A user answers a question with its answers and a secret request with the secret; the
        // runner's resolutions take any kind.
        let expect = if by == PermissionResolvedBy::User {
            Expect::ToolPrompt
        } else {
            Expect::Any
        };
        self.resolve(turn_id, request_id, answer, None, None, by, expect)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn resolve(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        answer: PermissionAnswer,
        // A question's answers, with the files to attach to them.
        answered: Option<(QuestionAnswers, QuestionAttachments)>,
        // The file a given secret went to.
        secret_file: Option<ChatSecretId>,
        by: PermissionResolvedBy,
        expect: Expect,
    ) -> Result<PermissionRequest, StoreError> {
        let (answers, attachments) = match answered {
            Some((answers, attachments)) => (Some(answers), attachments),
            None => (None, QuestionAttachments::new()),
        };
        let turn_key = turn_id.to_string();
        let now = UnixMillis::now().0;
        let mut tx = self.begin().await?;
        let turn = get_turn_in(&mut tx, &turn_key)
            .await?
            .ok_or(StoreError::NotFound("turn"))?;
        let existing = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        match expect {
            Expect::ToolPrompt | Expect::Question if existing.is_secret() => {
                return Err(StoreError::Invalid(format!(
                    "request {request_id} is for a secret: answer it with chat.secrets.answer"
                )));
            }
            Expect::Secret if !existing.is_secret() => {
                return Err(StoreError::Invalid(format!(
                    "request {request_id} is not for a secret"
                )));
            }
            Expect::ToolPrompt if existing.is_question() => {
                return Err(StoreError::Invalid(format!(
                    "request {request_id} is a question: answer it with chat.question.answer"
                )));
            }
            Expect::Question if !existing.is_question() => {
                return Err(StoreError::Invalid(format!(
                    "request {request_id} is not a question"
                )));
            }
            _ => {}
        }
        if existing.answer.is_some() {
            return Err(Refusal::PermissionAlreadyAnswered {
                turn_id,
                request_id: request_id.to_owned(),
            }
            .into());
        }
        if by == PermissionResolvedBy::User && turn.status != TurnStatus::Running {
            return Err(Refusal::PermissionTurnSettled { turn_id }.into());
        }
        if let (Some(questions), Some(answers)) = (&existing.questions, &answers)
            && let Some(missing) = questions.iter().find(|q| {
                !attachments.contains_key(&q.question)
                    && answers.get(&q.question).is_none_or(|a| a.trim().is_empty())
            })
        {
            return Err(StoreError::Invalid(format!(
                "no answer to the question {:?}",
                missing.question
            )));
        }
        let mut files = QuestionFiles::new();
        for (question, ids) in &attachments {
            if !existing
                .questions
                .iter()
                .flatten()
                .any(|q| q.question == *question)
            {
                return Err(StoreError::Invalid(format!(
                    "request {request_id} has no question {question:?}"
                )));
            }
            let sent = crate::attachments::attach_to_answer_in(&mut tx, ids, &turn_key, request_id)
                .await?;
            files.insert(question.clone(), sent);
        }
        let files = (!files.is_empty()).then_some(files);
        let scrubber = self.secrets.scrubber(turn.chat_id);
        let clean = |text: String| match &scrubber {
            Some(scrubber) => scrubber.text(&text).into_owned(),
            None => text,
        };
        // The questions are stored clean, so the answers to them are kept by that text.
        let answers = answers.map(|answers| {
            answers
                .into_iter()
                .map(|(question, answer)| (clean(question), clean(answer)))
                .collect::<QuestionAnswers>()
        });
        let answer = match answer {
            PermissionAnswer::Deny { message } => PermissionAnswer::Deny {
                message: message.map(clean),
            },
            PermissionAnswer::Allow => PermissionAnswer::Allow,
        };
        let files_json = files
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let decision = answer.as_str();
        let deny_message = match &answer {
            PermissionAnswer::Deny { message } => message.as_deref(),
            PermissionAnswer::Allow => None,
        };
        let decided_by = by.as_str();
        let secret_file_id = secret_file.map(|id| id.to_string());
        let answers_json = answers
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(StoreError::corrupt)?;
        let updated = sqlx::query!(
            "UPDATE chat_permission_requests
             SET decision = ?3, deny_message = ?4, decided_by = ?5, decided_at = ?6,
                 answers_json = ?7, answer_files_json = ?8, secret_file_id = ?9
             WHERE turn_id = ?1 AND request_id = ?2 AND decision IS NULL",
            turn_key,
            request_id,
            decision,
            deny_message,
            decided_by,
            now,
            answers_json,
            files_json,
            secret_file_id,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if updated == 0 {
            return Err(Refusal::PermissionAlreadyAnswered {
                turn_id,
                request_id: request_id.to_owned(),
            }
            .into());
        }
        let event = if existing.is_secret() {
            ChatAgentEvent::SecretResolved {
                request_id: request_id.to_owned(),
                outcome: SecretOutcome::of(&answer, by, secret_file),
                by,
            }
        } else if existing.is_question() {
            ChatAgentEvent::QuestionAnswered {
                request_id: request_id.to_owned(),
                answers,
                files,
                by,
            }
        } else {
            ChatAgentEvent::PermissionResolved {
                request_id: request_id.to_owned(),
                decision: answer,
                by,
            }
        };
        let stored = insert_chat_event_in(
            &self.secrets,
            &mut tx,
            &turn.chat_id.to_string(),
            Some(&turn_key),
            event.kind(),
            &serde_json::to_value(&event).map_err(StoreError::corrupt)?,
        )
        .await?;
        let (mirrored, ancestors) =
            mirror_to_ancestors_in(&self.secrets, &mut tx, turn.chat_id, turn_id, &event).await?;
        let request = get_request_in(&mut tx, &turn_key, request_id)
            .await?
            .ok_or(StoreError::NotFound("permission request"))?;
        // A chat that needs the user is no longer settled or snoozed, nor is any chat above it.
        crate::chats::reactivate_in(&mut tx, turn.chat_id).await?;
        for ancestor in &ancestors {
            crate::chats::reactivate_in(&mut tx, *ancestor).await?;
        }
        tx.commit().await?;
        self.chat_hub.publish_event(stored);
        for event in mirrored {
            self.chat_hub.publish_event(event);
        }
        // The chat's attention moves (needs approval or input, or back to working), and so does
        // every chat above it.
        self.publish_chat_changed(turn.chat_id).await;
        for ancestor in ancestors {
            self.publish_chat_changed(ancestor).await;
        }
        Ok(request)
    }

    /// The oldest unanswered permission request of a turn, if any.
    pub async fn pending_permission_request(
        &self,
        turn_id: ChatTurnId,
    ) -> Result<Option<PermissionRequest>, StoreError> {
        let turn_key = turn_id.to_string();
        sqlx::query_as!(
            RequestRow,
            r#"SELECT turn_id AS "turn_id!", request_id AS "request_id!", tool AS "tool!",
                      input_json AS "input_json!", description, blocked_path,
                      requested_at AS "requested_at!", decision, deny_message, decided_by,
                      decided_at, questions_json, answers_json, answer_files_json, secret_json,
                  secret_file_id
               FROM chat_permission_requests
               WHERE turn_id = ?1 AND decision IS NULL
               ORDER BY requested_at, request_id
               LIMIT 1"#,
            turn_key,
        )
        .fetch_optional(&self.pool)
        .await?
        .map(PermissionRequest::try_from)
        .transpose()
    }

    /// One permission request of a turn, answered or not.
    pub async fn get_permission_request(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Result<Option<PermissionRequest>, StoreError> {
        let turn_key = turn_id.to_string();
        let mut conn = self.pool.acquire().await?;
        get_request_in(&mut conn, &turn_key, request_id).await
    }
}
