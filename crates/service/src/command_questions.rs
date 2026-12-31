//! The questions of a command run (`ot ask`, plan 735b50a9, C8 and C12).
//!
//! The store keeps each question and its answer, so both outlive `otd`. This process knows which
//! are being asked now, by which `ot ask` ([`CommandRuns::hold_question`]): the run is `WAITING`
//! exactly while one of those is open. One a script asked before a restart and has not come back
//! to yet does not pause anything, though it can be answered already.
//!
//! `ot ask` waits by calling [`Service::ask`] over and over. Asking again changes nothing, so it can
//! do so on a new connection, and an `otd` that restarted knows the question.
//!
//! [`CommandRuns::hold_question`]: crate::command_runs::CommandRuns::hold_question

use std::pin::pin;
use std::time::Duration;

use ot_api::domain::{
    AnsweredBy, AutomationRunId, AutomationRunStatus, CommandAnswer, CommandQuestion,
    NewCommandQuestion, UnixMillis,
};
use ot_api::{CommandAsk, CommandAskState};
use ot_store::StoreError;
use tokio::time::Instant;

use crate::Service;
use crate::command_runs::Stop;
use crate::command_steps::bad_name;

/// How long a call is held: well under the minute a client waits for any reply.
const HOLD: Duration = Duration::from_secs(20);
/// How often to look at a run this process does not have.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
const TITLE_MAX: usize = 4_000;
const CHOICES_MAX: usize = 20;
const CHOICE_MAX: usize = 200;
const NOTE_MAX: usize = 4_000;

/// Why `ask` is not a question.
fn bad_ask(ask: &CommandAsk) -> Option<String> {
    if let Some(why) = bad_name("question", &ask.name) {
        return Some(why);
    }
    if ask.title.trim().is_empty() {
        return Some("a question needs a title".to_owned());
    }
    if ask.title.chars().count() > TITLE_MAX {
        return Some(format!(
            "a question's title has at most {TITLE_MAX} characters"
        ));
    }
    if ask.choices.is_empty() || ask.choices.len() > CHOICES_MAX {
        return Some(format!("a question needs 1 to {CHOICES_MAX} choices"));
    }
    for (at, choice) in ask.choices.iter().enumerate() {
        if choice.trim().is_empty()
            || choice.chars().count() > CHOICE_MAX
            || choice.chars().any(char::is_control)
        {
            return Some(format!(
                "a choice is 1 to {CHOICE_MAX} characters on one line"
            ));
        }
        if ask.choices[..at].contains(choice) {
            return Some(format!("the choice {choice:?} is there twice"));
        }
    }
    None
}

fn is_open(question: &CommandQuestion, now: UnixMillis) -> bool {
    question.answer.is_none() && question.question.deadline.is_none_or(|at| at > now)
}

impl Service {
    /// Ask a question, or go on waiting for its answer, for at most [`HOLD`].
    pub(crate) async fn ask(&self, ask: &CommandAsk) -> Result<CommandAskState, StoreError> {
        if let Some(why) = bad_ask(ask) {
            return Err(StoreError::Invalid(why));
        }
        let run_id = ask.run_id;
        let until = Instant::now() + HOLD;
        loop {
            // Before the look, so an answer in between is not missed.
            let mut changed = pin!(self.commands.questions_changed.notified());
            changed.as_mut().enable();
            let Some((stop, why)) = self.commands.stopping(run_id) else {
                // Not this process's. An earlier `otd`'s script is about to be stopped, whatever its
                // question came to: keep it where it is until then.
                let run = self.store.get_automation_run(run_id).await?;
                let run = run.ok_or(StoreError::NotFound("automation run"))?;
                if !run.status.is_open() {
                    return Ok(CommandAskState::Stopped);
                }
                if self.commands.is_closed() || Instant::now() >= until {
                    return Ok(CommandAskState::Open { deadline: None });
                }
                tokio::time::sleep(LOOK_AGAIN).await;
                continue;
            };
            if let Some(why) = why {
                // Its script must not go on for the moment it still has.
                self.stopped(run_id).await;
                return Ok(if why == Stop::Shutdown {
                    CommandAskState::Open { deadline: None }
                } else {
                    CommandAskState::Stopped
                });
            }
            let state = self.ask_once(ask).await?;
            let CommandAskState::Open { deadline } = state else {
                return Ok(state);
            };
            let mut wait = until.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Ok(state);
            }
            if let Some(deadline) = deadline {
                let left = u64::try_from(deadline.0 - self.now().0).unwrap_or(0);
                wait = wait.min(Duration::from_millis(left));
            }
            tokio::select! {
                () = changed => {}
                () = stop.cancelled() => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// Where the question stands, recording it when it is new, and the run waiting on it when it is
    /// open.
    async fn ask_once(&self, ask: &CommandAsk) -> Result<CommandAskState, StoreError> {
        let run_id = ask.run_id;
        let asking = self.commands.asking.lock().await;
        let now = self.now();
        let known = self
            .store
            .command_questions(run_id)
            .await?
            .into_iter()
            .find(|known| known.question.name == ask.name);
        let question = match known {
            Some(known) if known.question.choices != ask.choices => {
                drop(asking);
                self.store.mark_question_changed(run_id, &ask.name).await?;
                self.commands.stop(run_id, Stop::StepChanged);
                self.stop_command_chats(run_id).await;
                self.stopped(run_id).await;
                return Err(StoreError::Invalid(format!(
                    "question {:?} was already asked with different choices, so the run was stopped",
                    ask.name
                )));
            }
            Some(known) => known,
            None => {
                let deadline = ask.timeout_ms.map(|ms| {
                    UnixMillis(now.0.saturating_add(i64::try_from(ms).unwrap_or(i64::MAX)))
                });
                let new = NewCommandQuestion {
                    run_id,
                    name: ask.name.clone(),
                    title: ask.title.clone(),
                    choices: ask.choices.clone(),
                    deadline,
                };
                self.store.ask_command_question(new, now).await?
            }
        };
        let open = is_open(&question, now);
        if open {
            self.commands.hold_question(run_id, &ask.name, ask.pid);
        }
        self.sync_waiting(run_id, now).await?;
        Ok(match question.answer {
            Some(answer) => CommandAskState::Answered { answer },
            None if open => CommandAskState::Open {
                deadline: question.question.deadline,
            },
            None => CommandAskState::TimedOut,
        })
    }

    /// Bring a run's status in line with the questions it is asking. The caller holds
    /// `CommandRuns::asking`.
    async fn sync_waiting(
        &self,
        run_id: AutomationRunId,
        now: UnixMillis,
    ) -> Result<(), StoreError> {
        // None was asked here: its status is not about questions this process knows.
        let Some(asked) = self.commands.held_questions(run_id) else {
            return Ok(());
        };
        let waits = self
            .store
            .command_questions(run_id)
            .await?
            .iter()
            .any(|question| is_open(question, now) && asked.contains(&question.question.name));
        if self.store.set_command_waiting(run_id, waits, now).await? {
            self.commands.questions_changed.notify_waiters();
        }
        Ok(())
    }

    /// Let runs go on whose question timed out, or whose `ot ask` was killed.
    pub(crate) async fn sync_waiting_runs(&self, now: UnixMillis) -> Result<(), StoreError> {
        for run in self.store.open_automation_runs().await? {
            if run.status == AutomationRunStatus::Waiting {
                let _asking = self.commands.asking.lock().await;
                self.sync_waiting(run.id, now).await?;
            }
        }
        Ok(())
    }

    /// Answer a question, for a person.
    pub(crate) async fn answer_question(
        &self,
        run_id: AutomationRunId,
        name: &str,
        choice: String,
        note: Option<String>,
        answered_by: AnsweredBy,
    ) -> Result<CommandQuestion, StoreError> {
        let note = note.filter(|note| !note.trim().is_empty());
        if note
            .as_ref()
            .is_some_and(|note| note.chars().count() > NOTE_MAX)
        {
            return Err(StoreError::Invalid(format!(
                "a note has at most {NOTE_MAX} characters"
            )));
        }
        let _asking = self.commands.asking.lock().await;
        let now = self.now();
        let answer = CommandAnswer {
            choice,
            note,
            answered_at: now,
            answered_by,
        };
        let answered = self
            .store
            .answer_command_question(run_id, name, answer)
            .await?;
        self.commands.questions_changed.notify_waiters();
        // The answer stands whatever comes of this, and `ot ask` does it again.
        if let Err(err) = self.sync_waiting(run_id, now).await {
            tracing::warn!(%err, run = %run_id, "could not let an answered run go on");
        }
        Ok(answered)
    }
}
