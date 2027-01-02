//! `pullRequests.agentWrite` (plan 01a2a1b0): the writes `ot-mcp`'s pull requests toolset makes
//! for an agent, with the user's forge sign-in held here. Comments and reviews go through. A
//! merge is the user's call below full access: it becomes a permission card in the agent's
//! running turn, and nothing is written until the user allows it.

use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_api::domain::{
    ChatAccess, ChatId, PermissionAnswer, PullRequestPart, PullRequestWrite, RepositoryId,
    TurnStatus,
};
use ot_api::{AgentPullRequestWrite, ApiError};
use serde_json::json;

use crate::Service;
use crate::rpc::store_error;

/// What the card's tool is called.
const MERGE_TOOL: &str = "merge_pull_request";

/// How often the card is looked at for an answer.
const POLL: Duration = Duration::from_millis(250);

/// How long a merge waits for the user before it gives up (nothing is written then).
const PATIENCE: Duration = Duration::from_secs(30 * 60);

impl Service {
    pub(crate) async fn pull_requests_agent_write(
        &self,
        chat_id: Option<ChatId>,
        repository_id: RepositoryId,
        number: u64,
        write: PullRequestWrite,
    ) -> RpcResult<AgentPullRequestWrite> {
        match &write {
            PullRequestWrite::Comment { .. }
            | PullRequestWrite::Review(_)
            | PullRequestWrite::ReplyToThread { .. }
            | PullRequestWrite::ResolveThread { .. }
            | PullRequestWrite::UnresolveThread { .. } => {}
            PullRequestWrite::Merge(_) => {
                if let Some(why) = self
                    .merge_declined(chat_id, repository_id, number, &write)
                    .await?
                {
                    return Ok(AgentPullRequestWrite::declined(why));
                }
            }
            _ => {
                return Err(ApiError::Invalid(
                    "an agent may comment, review, reply to or resolve a thread, and merge; \
                     other changes to a pull request are the user's"
                        .to_owned(),
                )
                .into());
            }
        }
        self.pull_requests_write_as_user(repository_id, number, write)
            .await?;
        Ok(AgentPullRequestWrite::made())
    }

    /// `None` when the merge may go ahead (the thread is at full access, or the user allowed it),
    /// else why it must not.
    async fn merge_declined(
        &self,
        chat_id: Option<ChatId>,
        repository_id: RepositoryId,
        number: u64,
        write: &PullRequestWrite,
    ) -> RpcResult<Option<String>> {
        let Some(chat_id) = chat_id else {
            return Ok(Some(
                "A merge needs the thread it is made from, so the user can be asked. Nothing was merged."
                    .to_owned(),
            ));
        };
        let chat = self.require_chat(chat_id).await?;
        if chat.access == ChatAccess::FullAccess {
            return Ok(None);
        }
        let Some(turn) = self
            .store
            .active_chat_turn(chat_id)
            .await
            .map_err(store_error)?
            .filter(|turn| turn.status == TurnStatus::Running)
        else {
            return Ok(Some(
                "There is no running turn in this thread to ask the user in. Nothing was merged."
                    .to_owned(),
            ));
        };
        let PullRequestWrite::Merge(merge) = write else {
            return Ok(Some("Not a merge.".to_owned()));
        };
        let detail = self.pull_requests_get(repository_id, number).await.ok();
        let title = detail.as_ref().map_or("", |detail| detail.title.as_str());
        let mut description = format!("Merge pull request #{number} {title}")
            .trim()
            .to_owned();
        // The user decides on this card: what could not be read is said, not taken for empty.
        let diff = self
            .unread_files(repository_id, number)
            .await
            .filter(|_| detail.is_some());
        let unread: Vec<_> = diff
            .into_iter()
            .chain(
                detail
                    .iter()
                    .flat_map(|detail| detail.missing.iter().map(|missing| missing.part)),
            )
            .collect();
        if !unread.is_empty() {
            description.push_str(&format!(
                " (could not be read: {})",
                PullRequestPart::labels(&unread)
            ));
        }
        let request_id = format!("merge-pr-{}", ot_api::domain::UnixMillis::now().0);
        self.store
            .record_permission_request(
                turn.id,
                &request_id,
                MERGE_TOOL,
                &json!({
                    "repositoryId": repository_id,
                    "pullRequest": number,
                    "method": merge.method,
                    "commitTitle": merge.title,
                    "commitBody": merge.body,
                }),
                Some(&description),
                None,
            )
            .await
            .map_err(store_error)?;
        let started = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(POLL).await;
            let request = self
                .store
                .get_permission_request(turn.id, &request_id)
                .await
                .map_err(store_error)?;
            match request.and_then(|request| request.answer) {
                Some(PermissionAnswer::Allow) => return Ok(None),
                Some(PermissionAnswer::Deny { message }) => {
                    return Ok(Some(format!(
                        "The user declined the merge{}. Nothing was merged.",
                        message
                            .filter(|message| !message.trim().is_empty())
                            .map(|message| format!(": {message}"))
                            .unwrap_or_default()
                    )));
                }
                None => {}
            }
            if started.elapsed() > PATIENCE {
                return Ok(Some(
                    "The user did not answer the merge in time. Nothing was merged.".to_owned(),
                ));
            }
        }
    }
}
