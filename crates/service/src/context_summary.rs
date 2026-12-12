//! The `context_summary` job (plan 3ec070a7): the text-generation setting's generator (plan
//! 01a23a7f) writes the digest of a thread that a project feeds into its plans. When the setting
//! is Off or its generator cannot run, the item stays unsummarized and says why: a thread is never
//! sent to a generator the user did not choose (plan 01a26736).
//!
//! The item names the job it waits for (`summary_job_id`). Cancelling, editing the summary or
//! deleting the item clears that, which the job polls for, as a chat turn polls for its cancel.

use std::time::Duration;

use ot_api::domain::{CONTEXT_SUMMARY_MAX_BYTES, ContextItemId, ContextSource, JobId, UnixMillis};
use ot_jobs::{HandlerError, Job};
use ot_store::{Store, StoreError, TranscriptTurn};
use ot_textgen::{Prompt, TextKind, clean};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

/// How long the generator may take: longer than a title, for a whole transcript.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How often a running job checks whether it is still wanted.
const CANCEL_POLL: Duration = Duration::from_millis(250);

/// The most of a transcript an agent is given, in bytes. A prompt is one command-line argument,
/// which Linux caps at 128 KiB.
const TRANSCRIPT_MAX_BYTES: usize = 96 * 1024;

pub(crate) const SOURCE_DELETED: &str = "the thread was deleted";
pub(crate) const NOTHING_SAID: &str = "the thread has no messages yet";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Payload {
    item_id: ContextItemId,
}

/// Why a job wrote no summary.
enum Stop {
    /// Told to the user on the item.
    Failed(String),
    Store(StoreError),
}

impl From<StoreError> for Stop {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

/// Runs the job.
#[derive(Debug)]
pub(crate) struct ContextSummaries {
    pub(crate) store: Store,
    /// Whose text-generation setting picks the generator.
    pub(crate) service: crate::Service,
    /// Cancelled when `otd` shuts down: the job goes back on the queue for the next start.
    pub(crate) stop: CancellationToken,
}

impl ContextSummaries {
    pub(crate) async fn handle(
        &self,
        job: Job,
        cancel: CancellationToken,
    ) -> Result<(), HandlerError> {
        let payload: Payload = serde_json::from_value(job.payload)
            .map_err(|err| HandlerError::fatal(format!("payload: {err}")))?;
        let (item, job) = (payload.item_id, JobId::from(job.id));
        // Dropping the work stops the agent.
        let written = tokio::select! {
            written = self.summarize(item) => written,
            unwanted = self.unwanted(item, job) => return unwanted.map_err(retry),
            () = cancel.cancelled() => return Err(HandlerError::retry("the lease was lost")),
            () = self.stop.cancelled() => return Err(HandlerError::retry("otd is shutting down")),
        };
        let (read_at, result) = match written {
            Ok((read_at, summary)) => (read_at, Ok(summary)),
            Err(Stop::Failed(why)) => (UnixMillis::now(), Err(why)),
            Err(Stop::Store(err)) => return Err(retry(err)),
        };
        let stored = result.as_deref().map_err(String::as_str);
        let wanted = self
            .store
            .finish_context_summary(item, job, read_at, stored)
            .await
            .map_err(retry)?;
        match result {
            Err(why) if wanted => Err(HandlerError::fatal(why)),
            _ => Ok(()),
        }
    }

    /// Returns once the item no longer waits for the job.
    async fn unwanted(&self, item: ContextItemId, job: JobId) -> Result<(), StoreError> {
        while self.store.wants_context_summary(item, job).await? {
            tokio::time::sleep(CANCEL_POLL).await;
        }
        Ok(())
    }

    /// The thread's digest, and when the thread was read: a turn after that makes it stale.
    async fn summarize(&self, id: ContextItemId) -> Result<(UnixMillis, String), Stop> {
        let failed = |why: &str| Stop::Failed(why.to_owned());
        let Some(item) = self.store.get_context_item(id).await? else {
            return Err(failed("the item was deleted"));
        };
        let ContextSource::Thread {
            chat_id,
            source_deleted,
            ..
        } = item.source
        else {
            return Err(failed("the item is not a thread"));
        };
        let chat = self.store.get_chat(chat_id).await?;
        let Some(chat) = chat.filter(|_| !source_deleted) else {
            return Err(failed(SOURCE_DELETED));
        };
        let read_at = UnixMillis::now();
        let turns = self.store.chat_transcript(chat_id).await?;
        if turns.is_empty() {
            return Err(failed(NOTHING_SAID));
        }
        let generator = self
            .service
            .saved_generator()
            .await
            .map_err(|why| Stop::Failed(format!("not summarized: {why}")))?;
        let kind = TextKind::ThreadSummary;
        let prompt = Prompt {
            kind,
            system: kind.instructions().to_owned(),
            user: request(&chat.title, &turns),
        };
        let answer = tokio::time::timeout(TIMEOUT, generator.complete(&prompt))
            .await
            .map_err(|_| {
                Stop::Failed(format!(
                    "{} took longer than {TIMEOUT:?}",
                    generator.label()
                ))
            })?
            .map_err(|err| Stop::Failed(err.to_string()))?;
        let summary = clean(kind, &answer).ok_or_else(|| failed("the agent's answer was empty"))?;
        Ok((
            read_at,
            start(&summary, CONTEXT_SUMMARY_MAX_BYTES).to_owned(),
        ))
    }
}

fn retry(err: StoreError) -> HandlerError {
    HandlerError::retry(err.to_string())
}

/// The first `max` bytes of `text`, or a little less, at a character boundary.
fn start(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

/// The message to the agent. A transcript over the limit loses its start: where a conversation
/// ended up counts most.
fn request(title: &str, turns: &[TranscriptTurn]) -> String {
    let mut transcript = String::new();
    for TranscriptTurn { prompt, reply } in turns {
        transcript.push_str(&format!("### User\n\n{}\n\n", prompt.trim()));
        if !reply.trim().is_empty() {
            transcript.push_str(&format!("### Agent\n\n{}\n\n", reply.trim()));
        }
    }
    let mut kept = transcript.trim_end();
    let mut cut = "";
    if let Some(over) = kept.len().checked_sub(TRANSCRIPT_MAX_BYTES + 1) {
        kept = &kept[kept.ceil_char_boundary(over + 1)..];
        cut = "[The start of the conversation is left out.]\n\n";
    }
    let title = start(title, 1024);
    format!(
        "Write the digest of the conversation \"{title}\".\n\n\
         <transcript>\n{cut}{kept}\n</transcript>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(prompt: &str, reply: &str) -> TranscriptTurn {
        TranscriptTurn {
            prompt: prompt.to_owned(),
            reply: reply.to_owned(),
        }
    }

    #[test]
    fn a_request_has_both_sides_and_no_empty_reply() {
        let text = request("Talk", &[turn("why?", "because"), turn("stop", "")]);
        assert_eq!(
            text,
            "Write the digest of the conversation \"Talk\".\n\n<transcript>\n### User\n\nwhy?\n\n\
             ### Agent\n\nbecause\n\n### User\n\nstop\n</transcript>"
        );
    }

    #[test]
    fn a_long_transcript_keeps_its_end() {
        let text = request(
            "t",
            &[
                turn("first", &"é".repeat(TRANSCRIPT_MAX_BYTES)),
                turn("last", ""),
            ],
        );
        assert!(text.len() < TRANSCRIPT_MAX_BYTES + 200);
        assert!(text.contains("is left out") && text.contains("last"));
        assert!(!text.contains("first"));
        let exact = "x".repeat(TRANSCRIPT_MAX_BYTES - "### User\n\n".len());
        assert!(!request("t", &[turn(&exact, "")]).contains("left out"));
    }
}
