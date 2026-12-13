//! The thread's one live status (board 2): the strip above the composer. A dot, the state
//! ("Working", "Waiting on you" …), what the agent is doing now, the turn's elapsed time and Stop.
//! The transcript does not repeat any of it, so the strip is the only place a running turn shows.
//!
//! The strip keeps its height in every state, idle too, so nothing below it moves when a turn
//! starts or ends. Its `announcement` changes only with the state, never with the step or the
//! clock, so a screen reader hears each change once.

use crate::common::Tone;
use crate::thread_chrome::ThreadStatus;

use super::{ActivityGroupView, ChatPhase};

/// Where the thread stands, as the strip draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripState {
    /// Loading the thread or (re)connecting its live stream.
    Connecting,
    /// A turn runs and needs nothing.
    Working,
    /// A turn waits on an approval or an answer.
    Waiting,
    /// Stop was asked for; the turn has not ended yet.
    Stopping,
    /// No turn runs.
    Idle,
}

/// The strip above the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusStripView {
    pub state: StripState,
    /// "Working", "Waiting on you", "Stopping", "Connecting", or when idle the last turn's end:
    /// "Done", "Failed", "Stopped", else "Ready".
    pub label: String,
    pub tone: Tone,
    /// The dot pulses: a turn runs.
    pub active: bool,
    /// What the agent is doing now: "Reading src/lib.rs · step 3", "Thinking", "Needs approval".
    /// None when idle.
    pub doing: Option<String>,
    /// How long the turn has run: "8s", "14m 08s", "1h 02m". None when idle.
    pub elapsed_label: Option<String>,
    /// Stop shows: a turn is open.
    pub stop_visible: bool,
    pub can_stop: bool,
    /// Stop's tooltip: "Stop the running turn (Esc)", or why it cannot.
    pub stop_title: String,
    /// The key that stops the turn, drawn as a hint beside Stop.
    pub stop_key: String,
    /// What the polite live region says: the state alone, so it is spoken once per change.
    pub announcement: String,
}

/// What the strip is built from.
pub(super) struct StripInput<'a> {
    pub phase: ChatPhase,
    pub phase_label: &'a str,
    pub status: Option<ThreadStatus>,
    /// The newest turn's line, when it has one.
    pub group: Option<&'a ActivityGroupView>,
    /// When the open turn started; none with no turn open.
    pub started_ms: Option<i64>,
    pub now_ms: i64,
    pub can_stop: bool,
    pub stop_disabled_reason: Option<&'a str>,
}

const STOP_TITLE: &str = "Stop the running turn (Esc)";

pub(super) fn build(input: &StripInput<'_>) -> StatusStripView {
    let open = input.started_ms.is_some();
    let state = if input.phase == ChatPhase::Connecting {
        StripState::Connecting
    } else if !open {
        StripState::Idle
    } else if !input.can_stop && input.stop_disabled_reason.is_none() {
        StripState::Stopping
    } else if matches!(input.status, Some(ThreadStatus::NeedsYou { .. })) {
        StripState::Waiting
    } else {
        StripState::Working
    };
    let (label, tone) = match state {
        StripState::Connecting => ("Connecting".to_owned(), Tone::Neutral),
        StripState::Working => ("Working".to_owned(), Tone::Active),
        StripState::Waiting => ("Waiting on you".to_owned(), Tone::Warning),
        StripState::Stopping => ("Stopping".to_owned(), Tone::Neutral),
        StripState::Idle => match input.status {
            Some(status @ (ThreadStatus::Done | ThreadStatus::Failed | ThreadStatus::Stopped)) => {
                (status.label().to_owned(), status.tone())
            }
            Some(ThreadStatus::Archived) => ("Archived".to_owned(), Tone::Neutral),
            _ => ("Ready".to_owned(), Tone::Neutral),
        },
    };
    let doing = open.then(|| doing(input, state)).flatten();
    let elapsed_label = input
        .started_ms
        .map(|started| clock(input.now_ms.saturating_sub(started)));
    StatusStripView {
        state,
        active: matches!(state, StripState::Working | StripState::Connecting) && open,
        announcement: match (&doing, state) {
            // Say what it waits for: that is what the user has to act on.
            (Some(what), StripState::Waiting) => format!("{label}: {what}"),
            _ => label.clone(),
        },
        label,
        tone,
        doing,
        elapsed_label,
        stop_visible: open,
        can_stop: input.can_stop,
        stop_title: input
            .stop_disabled_reason
            .map_or_else(
                || {
                    if input.can_stop {
                        STOP_TITLE
                    } else {
                        "Stopping…"
                    }
                },
                |reason| reason,
            )
            .to_owned(),
        stop_key: "Esc".to_owned(),
    }
}

/// The step in flight, else what the turn waits on, else the phase in a word.
fn doing(input: &StripInput<'_>, state: StripState) -> Option<String> {
    let group = input.group.filter(|g| g.running);
    if state == StripState::Waiting {
        let waiting = group.and_then(|g| g.waiting_label.clone());
        return Some(waiting.unwrap_or_else(|| "Needs your answer".to_owned()));
    }
    if let Some(live) = group.and_then(|g| g.live.as_ref()) {
        let what = format!("{} {}", live.verb, live.target);
        return Some(format!("{} · step {}", what.trim(), live.step_number));
    }
    let word = input.phase_label.trim_end_matches('…').trim();
    (!word.is_empty()).then(|| word.to_owned())
}

/// A running time as the strip writes it, to the second: "8s", "14m 08s", "1h 02m".
#[must_use]
pub(super) fn clock(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(phase: ChatPhase, status: Option<ThreadStatus>) -> StripInput<'static> {
        StripInput {
            phase,
            phase_label: "Thinking…",
            status,
            group: None,
            started_ms: Some(1_000),
            now_ms: 849_000,
            can_stop: true,
            stop_disabled_reason: None,
        }
    }

    #[test]
    fn the_clock_reads_seconds_minutes_and_hours() {
        assert_eq!(clock(8_400), "8s");
        assert_eq!(clock(848_000), "14m 08s");
        assert_eq!(clock(3_720_000), "1h 02m");
        assert_eq!(clock(-5), "0s");
    }

    #[test]
    fn a_running_turn_is_working_with_its_time_and_stop() {
        let s = build(&input(
            ChatPhase::Thinking,
            Some(ThreadStatus::Working { since_ms: 1_000 }),
        ));
        assert_eq!(s.state, StripState::Working);
        assert_eq!(s.label, "Working");
        assert!(s.active);
        assert_eq!(s.doing.as_deref(), Some("Thinking"));
        assert_eq!(s.elapsed_label.as_deref(), Some("14m 08s"));
        assert!(s.stop_visible && s.can_stop);
        assert_eq!(s.stop_title, STOP_TITLE);
        assert_eq!(s.announcement, "Working");
    }

    #[test]
    fn a_waiting_turn_says_what_it_needs_and_announces_it() {
        let s = build(&input(
            ChatPhase::Thinking,
            Some(ThreadStatus::NeedsYou { since_ms: None }),
        ));
        assert_eq!(s.state, StripState::Waiting);
        assert_eq!(s.label, "Waiting on you");
        assert_eq!(s.tone, Tone::Warning);
        assert!(!s.active);
        assert_eq!(s.announcement, "Waiting on you: Needs your answer");
    }

    #[test]
    fn a_stop_asked_for_is_stopping_and_offline_stays_working() {
        let mut i = input(ChatPhase::Thinking, None);
        i.can_stop = false;
        let s = build(&i);
        assert_eq!(s.state, StripState::Stopping);
        assert!(s.stop_visible && !s.can_stop);
        i.stop_disabled_reason = Some("You are offline");
        let s = build(&i);
        assert_eq!(s.state, StripState::Working);
        assert_eq!(s.stop_title, "You are offline");
    }

    #[test]
    fn idle_names_the_last_end_and_hides_time_and_stop() {
        let mut i = input(ChatPhase::Idle, Some(ThreadStatus::Done));
        i.started_ms = None;
        let s = build(&i);
        assert_eq!(s.state, StripState::Idle);
        assert_eq!(s.label, "Done");
        assert_eq!(s.tone, Tone::Success);
        assert!(s.doing.is_none() && s.elapsed_label.is_none() && !s.stop_visible);
        i.status = None;
        assert_eq!(build(&i).label, "Ready");
    }
}
