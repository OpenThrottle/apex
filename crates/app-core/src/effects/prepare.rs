//! Asking `otd` for the worktree of a message still being typed (OT plan 01a2bf4f).

use ot_client::NewWorktree;

use super::Out;
use crate::app::Event;
use crate::client::AppClient;
use crate::composer;

/// `chat.worktree.prepare` on `client`, the one of `environment` when it is a linked one. A
/// failure (an older otd has no such method) counts as nothing prepared: the send works without.
pub(crate) async fn prepare_worktree<C: AppClient>(
    client: &C,
    draft: String,
    worktree: Option<NewWorktree>,
    environment: Option<String>,
    out: &Out,
) {
    let asked = worktree.is_some();
    let token = match client.chat_worktree_prepare(draft.clone(), worktree).await {
        Ok(token) => token,
        Err(failure) => {
            tracing::debug!(?failure, "no worktree is prepared");
            None
        }
    };
    if asked {
        out.send(Event::Composer(composer::Event::WorktreePrepared {
            draft,
            token,
            environment,
        }));
    }
}
