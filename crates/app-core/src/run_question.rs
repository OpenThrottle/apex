//! A question a command run asks a person (`ot ask`, plan 735b50a9, C12), as the run's own view
//! and the Needs-you panel both draw it: the numbered choices, an optional note, how long it has
//! waited, and once it is over, its answer or why there is none.
//!
//! The open ones come with the automations list ([`crate::automations::AutomationsScreen::questions`]),
//! which the app follows whatever is on screen, so an answer given on another device takes the
//! question away here as soon as the list hears of it.

use ot_client::domain::{AnsweredBy, AutomationId, AutomationRunId, CommandQuestion, UnixMillis};

use crate::automations::relative_time;
use crate::common::OFFLINE_REASON;
use crate::conversation::{option_key, waiting_label};
use crate::needs_you::NeedsYouOptionView;

/// An open question with the automation it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenRunQuestion {
    pub automation_id: AutomationId,
    pub automation_name: String,
    pub question: CommandQuestion,
    /// An answer was sent and the daemon has not taken it yet.
    pub sending: bool,
}

impl OpenRunQuestion {
    pub(crate) const fn run_id(&self) -> AutomationRunId {
        self.question.question.run_id
    }

    pub(crate) fn name(&self) -> &str {
        &self.question.question.name
    }
}

/// A run's question, ready to draw. Answer it with `Intent::AnswerRunQuestion`, naming `run_id`,
/// `name`, the choice's `label` and the note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandQuestionView {
    pub run_id: String,
    pub name: String,
    /// "Nightly build asks".
    pub heading: String,
    pub question: String,
    /// "Waiting 6 minutes"; empty once it is over.
    pub waiting_label: String,
    /// "Stops waiting in 5 min", for one with a timeout.
    pub deadline_label: Option<String>,
    pub options: Vec<NeedsYouOptionView>,
    /// "Press a number to pick an answer"; empty when it cannot be answered.
    pub key_hint: String,
    /// It waits for an answer: draw the choices and the note field.
    pub open: bool,
    pub can_answer: bool,
    pub disabled_reason: Option<String>,
    /// "Note (optional)".
    pub note_label: String,
    pub note_placeholder: String,
    /// Once it is over: "Answered “yes” in the app 2 min ago", or why nobody answered.
    pub outcome: Option<String>,
    /// The note that came with the answer.
    pub answer_note: Option<String>,
}

/// Whether `question` still waits: no answer, and its time is not up.
pub(crate) fn is_waiting(question: &CommandQuestion, now: i64) -> bool {
    question.answer.is_none() && question.question.deadline.is_none_or(|at| at.0 > now)
}

/// `question` as drawn. `run_open`: its run can still take an answer.
pub(crate) fn view(
    question: &CommandQuestion,
    automation_name: &str,
    run_open: bool,
    sending: bool,
    online: bool,
    now: i64,
) -> CommandQuestionView {
    let asked = &question.question;
    let open = run_open && is_waiting(question, now);
    let disabled_reason = if !open {
        None
    } else if !online {
        Some(OFFLINE_REASON.to_owned())
    } else if sending {
        Some("Sending your answer…".to_owned())
    } else {
        None
    };
    let outcome = match &question.answer {
        Some(answer) => Some(format!(
            "Answered “{}” {} {}",
            answer.choice,
            match answer.answered_by {
                AnsweredBy::App => "in the app",
                AnsweredBy::Phone => "on a phone",
                AnsweredBy::Cli => "with ot",
            },
            relative_time(now, answer.answered_at.0.min(now)),
        )),
        None if open => None,
        None if asked.deadline.is_some_and(|UnixMillis(at)| at <= now) => {
            Some("Nobody answered in time".to_owned())
        }
        None => Some("The run ended before it was answered".to_owned()),
    };
    CommandQuestionView {
        run_id: asked.run_id.to_string(),
        name: asked.name.clone(),
        heading: format!("{automation_name} asks"),
        question: asked.title.clone(),
        waiting_label: if open {
            waiting_label(now - question.asked_at.0)
        } else {
            String::new()
        },
        deadline_label: asked
            .deadline
            .filter(|_| open)
            .map(|at| format!("Stops waiting {}", relative_time(now, at.0))),
        options: asked
            .choices
            .iter()
            .enumerate()
            .map(|(index, choice)| NeedsYouOptionView {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                label: choice.clone(),
                description: None,
                key_hint: option_key(index),
            })
            .collect(),
        key_hint: if open {
            "Press a number to answer".to_owned()
        } else {
            String::new()
        },
        open,
        can_answer: open && disabled_reason.is_none(),
        disabled_reason,
        note_label: "Note (optional)".to_owned(),
        note_placeholder: "Sent with your answer".to_owned(),
        outcome,
        answer_note: question.answer.as_ref().and_then(|a| a.note.clone()),
    }
}

/// "1 needs you", "3 need you": the panel's badge, the sidebar's Threads row and the tray all say
/// it with these words, from the one count.
pub(crate) fn needs_you_label(count: usize) -> String {
    if count == 1 {
        "1 needs you".to_owned()
    } else {
        format!("{count} need you")
    }
}
