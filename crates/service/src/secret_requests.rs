//! `chat.secrets.request` and `chat.secrets.answer` (plan 01a2c5bb, decisions 8 to 12): an agent
//! asks its user for a secret with `request_secret`, and the user gives it to otd, never to the
//! chat.
//!
//! **Who may ask.** The agent of an attended chat turn. Its `ot-mcp` shows the turn's grant
//! ([`ot_agents::turn_grant`]), which names the chat and turn, so one thread cannot ask in another.
//! A loop run has no grant, and a turn an automation is behind has nobody to answer: both are
//! refused at once, with the secret's name.
//!
//! **Waiting.** Agents limit how long a tool call may take, so a call waits [`Config::secret_hold`]
//! at most and then answers `pending`. The request stays open for the rest of the turn, and is asked
//! about again by its id.
//!
//! **The value** goes from the answer to its place, a private file or an MCP server's field, and
//! nowhere else: not into the request's row, its events, an error or a log.
//!
//! [`Config::secret_hold`]: crate::Config::secret_hold

use std::collections::HashSet;
use std::time::Duration;

use jsonrpsee::types::ErrorObjectOwned;
use ot_agents::SecretValue;
use ot_agents::turn_grant::TurnGrantView;
use ot_api::domain::secret_reference::is_reference;
use ot_api::domain::{
    ChatId, ChatTurnId, MAX_SECRET_BYTES, MAX_SECRET_NOTE, MAX_SECRET_REASON, McpField,
    PermissionRequest, PermissionResolvedBy, SecretAsk, SecretDestination, SecretOutcome,
    TurnStatus, is_secret_name,
};
use ot_api::{ApiError, RpcResult, SecretAnswer, SecretRequest, SecretRequestState, SecretTarget};
use ot_store::{McpLookup, Refusal, StoreError};
use tokio::time::Instant;

use crate::mcp::{invalid, secret_fields};
use crate::rpc::store_error;
use crate::secret_files::file_error;
use crate::{Caller, Service};

/// How often to look for the answer.
const LOOK_AGAIN: Duration = Duration::from_millis(250);

fn forbidden(why: impl Into<String>) -> ErrorObjectOwned {
    ApiError::Forbidden(why.into()).into()
}

/// Nobody can give `name`, because of `why`.
fn nobody_to_ask(name: &str, why: &str) -> ErrorObjectOwned {
    forbidden(format!(
        "nobody can be asked for the secret {name}: {why}. Do not wait or ask again: stop the work \
         that needs it, and say in your report that the secret {name} is missing"
    ))
}

fn clipped(text: &str, max: usize) -> String {
    text.trim().chars().take(max).collect()
}

/// Whether two names of a field are the same one: a header's name has no case.
fn same_field(a: &McpField, b: &McpField) -> bool {
    match (a, b) {
        (McpField::Env(a), McpField::Env(b)) => a == b,
        (McpField::Header(a), McpField::Header(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

impl Service {
    /// `chat.secrets.request`.
    pub(crate) async fn request_secret(
        &self,
        request: SecretRequest,
    ) -> RpcResult<SecretRequestState> {
        if matches!(self.caller, Caller::Device(_) | Caller::Anonymous) {
            return Err(forbidden("only a thread's agent asks for a secret"));
        }
        if !is_secret_name(&request.name) {
            return Err(invalid(
                "a secret's name is 1 to 64 letters, digits and underscores, such as STRIPE_KEY",
            ));
        }
        let asker = self.secret_asker(&request).await?;
        let id = match &request.request_id {
            Some(id) => {
                let known = self.secret_request(asker.turn, id).await?;
                let asked = known.and_then(|known| known.secret);
                let asked = asked.ok_or_else(|| {
                    invalid(format!(
                        "this turn has no secret request {id}: call request_secret again without \
                         requestId to ask"
                    ))
                })?;
                if asked.name != request.name {
                    return Err(invalid(format!(
                        "request {id} is for the secret {}, not {}",
                        asked.name, request.name
                    )));
                }
                id.clone()
            }
            None => self.ask_for_secret(asker, &request).await?,
        };
        let until = Instant::now() + self.config.secret_hold;
        loop {
            let state = self.secret_state(asker.turn, &id).await?;
            let left = until.saturating_duration_since(Instant::now());
            if !matches!(state, SecretRequestState::Pending { .. }) || left.is_zero() {
                return Ok(state);
            }
            tokio::time::sleep(left.min(LOOK_AGAIN)).await;
        }
    }

    /// Whose agent asks: the turn its grant names, when somebody is there to answer it.
    async fn secret_asker(&self, request: &SecretRequest) -> RpcResult<TurnGrantView> {
        let name = &request.name;
        let Some(grant) = &request.grant else {
            return Err(nobody_to_ask(
                name,
                "this agent is not in an OpenThrottle thread the user can answer in (a plan's run \
                 never is)",
            ));
        };
        let Some(asker) = self.mcp.turn_grants.lookup(grant) else {
            return Err(nobody_to_ask(name, "the turn this agent ran in is over"));
        };
        if request.chat_id.is_some_and(|chat| chat != asker.chat)
            || request.turn_id.is_some_and(|turn| turn != asker.turn)
        {
            return Err(forbidden(
                "an agent asks for a secret only in its own thread and turn",
            ));
        }
        if self.nobody_watches(asker.chat, asker.turn).await {
            return Err(nobody_to_ask(
                name,
                "an automation started this run, so it is unattended",
            ));
        }
        Ok(asker)
    }

    /// Whether an automation is behind the turn: it started it, or the turn of a chat above it that
    /// delegated the work. What cannot be read counts as unattended, so no agent waits for nobody.
    async fn nobody_watches(&self, chat: ChatId, turn: ChatTurnId) -> bool {
        match self.automation_behind(chat, turn).await {
            Ok(unattended) => unattended,
            Err(err) => {
                tracing::warn!(%err, %turn, "could not tell whether an automation started the turn");
                true
            }
        }
    }

    async fn automation_behind(&self, chat: ChatId, turn: ChatTurnId) -> Result<bool, StoreError> {
        let (mut chat, mut turn) = (chat, Some(turn));
        let mut seen = HashSet::new();
        while seen.insert(chat) {
            if let Some(turn) = turn
                && self.store.automation_run_for_turn(turn).await?.is_some()
            {
                return Ok(true);
            }
            let Some(this) = self.store.get_chat(chat).await? else {
                return Ok(false);
            };
            // A command automation's script started it.
            if this.command_run_id.is_some() {
                return Ok(true);
            }
            let Some(parent) = this.parent_chat_id else {
                return Ok(false);
            };
            let turns = self.store.list_chat_turns(parent).await?;
            let started = turns.iter().rev().find(|turn| turn.started_at.is_some());
            (chat, turn) = (parent, started.map(|turn| turn.id));
        }
        Ok(false)
    }

    /// Put the request to the user and return its id: an open one for the same secret and place is
    /// that request.
    async fn ask_for_secret(
        &self,
        asker: TurnGrantView,
        request: &SecretRequest,
    ) -> RpcResult<String> {
        let reason = request.reason.trim();
        if reason.is_empty() || reason.chars().count() > MAX_SECRET_REASON {
            return Err(invalid(format!(
                "say why you need the secret, in 1 to {MAX_SECRET_REASON} characters"
            )));
        }
        let ask = SecretAsk {
            name: request.name.clone(),
            reason: reason.to_owned(),
            destination: self.secret_destination(&request.target).await?,
        };
        let _changing = self.secret_requests.lock().await;
        let open = self.store.open_secret_request(asker.turn, &ask).await;
        if let Some(open) = open.map_err(store_error)? {
            return Ok(open.request_id);
        }
        let id = format!("secret-{}", ot_api::domain::ChatSecretId::new_v7());
        self.store
            .record_secret_request(asker.turn, &id, &ask)
            .await
            .map_err(store_error)?;
        Ok(id)
    }

    /// The place `target` names, which has to exist.
    async fn secret_destination(&self, target: &SecretTarget) -> RpcResult<SecretDestination> {
        let SecretTarget::McpServer { server, field } = target else {
            return Ok(SecretDestination::File);
        };
        let servers = self.store.list_mcp_instances().await.map_err(store_error)?;
        let mut servers = servers.into_iter().map(|(instance, _)| instance);
        let found = servers
            .find(|found| found.name.as_str() == server)
            .ok_or_else(|| invalid(format!("no MCP server is called {server:?}")))?;
        let fields = secret_fields(&found.transport);
        let Some(known) = fields.iter().find(|known| same_field(known, field)) else {
            let has = if fields.is_empty() {
                "it has none".to_owned()
            } else {
                let names: Vec<String> = fields.iter().map(ToString::to_string).collect();
                format!("it has {}", names.join(", "))
            };
            return Err(invalid(format!(
                "{field} is not a secret field of the MCP server {server}: {has}"
            )));
        };
        Ok(SecretDestination::McpServer {
            server_id: found.id,
            server: found.name.to_string(),
            field: known.clone(),
        })
    }

    /// The turn's request `id`, when it is for a secret.
    async fn secret_request(
        &self,
        turn: ChatTurnId,
        id: &str,
    ) -> RpcResult<Option<PermissionRequest>> {
        let request = self.store.get_permission_request(turn, id).await;
        Ok(request
            .map_err(store_error)?
            .filter(PermissionRequest::is_secret))
    }

    async fn secret_state(&self, turn: ChatTurnId, id: &str) -> RpcResult<SecretRequestState> {
        let request = self.secret_request(turn, id).await?;
        let request = request.ok_or_else(|| ApiError::NotFound("secret request".to_owned()))?;
        let Some(answer) = &request.answer else {
            let turn = self.store.get_chat_turn(turn).await.map_err(store_error)?;
            let runs = turn.is_some_and(|turn| turn.status == TurnStatus::Running);
            return Ok(if runs {
                SecretRequestState::Pending {
                    request_id: id.to_owned(),
                }
            } else {
                SecretRequestState::Canceled
            });
        };
        let by = request.decided_by.unwrap_or(PermissionResolvedBy::Cancel);
        let file_id = match SecretOutcome::of(answer, by, request.secret_file_id) {
            SecretOutcome::Declined { note } => return Ok(SecretRequestState::Declined { note }),
            SecretOutcome::Canceled => return Ok(SecretRequestState::Canceled),
            SecretOutcome::Saved { file_id } => file_id,
        };
        if let Some(SecretDestination::McpServer { server, field, .. }) =
            request.secret.map(|ask| ask.destination)
        {
            return Ok(SecretRequestState::Saved { server, field });
        }
        let file = match file_id {
            Some(id) => self.store.chat_secret_file(id).await.map_err(store_error)?,
            None => None,
        };
        let now = self.now();
        Ok(file
            .filter(|file| file.removed_at.is_none() && file.expires_at > now)
            .map_or(SecretRequestState::Gone, |file| SecretRequestState::File {
                path: file.path,
                expires_at: file.expires_at,
            }))
    }

    /// `chat.secrets.answer`.
    pub(crate) async fn answer_secret(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        request_id: &str,
        answer: SecretAnswer,
    ) -> RpcResult<()> {
        // Listed as denied to agents too: this holds even if a list let one through.
        if matches!(self.caller, Caller::Agent { .. } | Caller::Anonymous) {
            return Err(forbidden("only the user answers a secret request"));
        }
        let found = self.store.get_chat_turn(turn).await.map_err(store_error)?;
        if found.is_none_or(|found| found.chat_id != chat) {
            return Err(ApiError::NotFound("turn".to_owned()).into());
        }
        let ask = self.open_secret_ask(turn, request_id).await?;
        let value = match answer {
            SecretAnswer::Save { value } => value,
            SecretAnswer::Decline { note } => {
                let note = note.map(|note| clipped(&note, MAX_SECRET_NOTE));
                let note = note.filter(|note| !note.is_empty());
                let outcome = SecretOutcome::Declined { note };
                return self.record_secret_answer(turn, request_id, outcome).await;
            }
        };
        if value.trim().is_empty() || value.len() > MAX_SECRET_BYTES {
            return Err(invalid(format!(
                "a secret needs a value, of at most {} KiB",
                MAX_SECRET_BYTES / 1024
            )));
        }
        match &ask.destination {
            SecretDestination::File => {
                // Before the lock: 1Password may wait for the user.
                let value = if is_reference(&value) {
                    self.one_password.read(value).await?
                } else {
                    SecretValue::new(value)
                };
                let _changing = self.secret_requests.lock().await;
                // Answered elsewhere, or over, in the meantime: no file is made.
                self.open_secret_ask(turn, request_id).await?;
                let now = self.now();
                let file = self
                    .secret_files
                    .create(chat, &ask.name, value.expose(), now)
                    .await
                    .map_err(file_error)?;
                let outcome = SecretOutcome::Saved {
                    file_id: Some(file.id),
                };
                let recorded = self.record_secret_answer(turn, request_id, outcome).await;
                if recorded.is_err()
                    && let Err(err) = self.secret_files.remove(file.id, self.now()).await
                {
                    tracing::warn!(%err, secret = %file.id, "could not delete the file of a secret nobody waits for");
                }
                recorded
            }
            SecretDestination::McpServer {
                server_id, field, ..
            } => {
                let _changing = self.secret_requests.lock().await;
                self.open_secret_ask(turn, request_id).await?;
                self.save_mcp_secret(McpLookup::Id(*server_id), field.clone(), &value)
                    .await?;
                let outcome = SecretOutcome::Saved { file_id: None };
                self.record_secret_answer(turn, request_id, outcome).await
            }
        }
    }

    async fn record_secret_answer(
        &self,
        turn: ChatTurnId,
        request_id: &str,
        outcome: SecretOutcome,
    ) -> RpcResult<()> {
        self.store
            .answer_secret_request(turn, request_id, outcome)
            .await
            .map(drop)
            .map_err(store_error)
    }

    /// What the request asks for, when it can still be answered.
    async fn open_secret_ask(&self, turn: ChatTurnId, request_id: &str) -> RpcResult<SecretAsk> {
        let request = self.secret_request(turn, request_id).await?;
        let request = request.ok_or_else(|| ApiError::NotFound("secret request".to_owned()))?;
        if request.answer.is_some() {
            return Err(store_error(
                Refusal::PermissionAlreadyAnswered {
                    turn_id: turn,
                    request_id: request_id.to_owned(),
                }
                .into(),
            ));
        }
        let status = self.store.get_chat_turn(turn).await.map_err(store_error)?;
        if status.is_none_or(|turn| turn.status != TurnStatus::Running) {
            return Err(store_error(
                Refusal::PermissionTurnSettled { turn_id: turn }.into(),
            ));
        }
        request
            .secret
            .ok_or_else(|| ApiError::NotFound("secret request".to_owned()).into())
    }
}

#[cfg(all(test, unix))]
mod tests;
