//! Checks every driver's tests run against its decoder: the [`Decoder`] contract, proved per CLI.

use std::path::PathBuf;

use crate::{AgentEvent, Decoder, Outcome, UsageLimit};

/// Decode `lines` and return the usage limit the run ended on.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished { outcome: UsageLimited(..) }`.
pub fn assert_usage_limited(decoder: &mut dyn Decoder, lines: &[&str]) -> UsageLimit {
    let events: Vec<AgentEvent> = lines.iter().flat_map(|line| decoder.decode(line)).collect();
    let mut finished = events.iter().filter_map(|event| match event {
        AgentEvent::Finished { outcome, .. } => Some(outcome),
        _ => None,
    });
    match (finished.next(), finished.next()) {
        (Some(Outcome::UsageLimited(limit)), None) => limit.clone(),
        _ => panic!("expected one Finished with a UsageLimited outcome, got {events:?}"),
    }
}

/// Decode `lines` and return the message of the context overflow the run ended on.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished { outcome: ContextOverflow { .. } }`.
pub fn assert_context_overflow(decoder: &mut dyn Decoder, lines: &[&str]) -> String {
    match finished_outcome(decoder, lines) {
        Outcome::ContextOverflow { message } => message,
        other => panic!("expected a ContextOverflow outcome, got {other:?}"),
    }
}

/// Decode `lines`, which end the run in an error that is not a full context window (a usage limit,
/// a network error), and return how it ended.
///
/// # Panics
///
/// When the lines do not end the run as exactly one `Finished`, or end it as a `ContextOverflow`
/// or a `Success`.
pub fn assert_not_context_overflow(decoder: &mut dyn Decoder, lines: &[&str]) -> Outcome {
    match finished_outcome(decoder, lines) {
        outcome @ (Outcome::Error { .. } | Outcome::UsageLimited(_)) => outcome,
        other => panic!("expected an error that is not an overflow, got {other:?}"),
    }
}

fn finished_outcome(decoder: &mut dyn Decoder, lines: &[&str]) -> Outcome {
    let events: Vec<AgentEvent> = lines.iter().flat_map(|line| decoder.decode(line)).collect();
    let mut finished = events.iter().filter_map(|event| match event {
        AgentEvent::Finished { outcome, .. } => Some(outcome),
        _ => None,
    });
    match (finished.next(), finished.next()) {
        (Some(outcome), None) => outcome.clone(),
        _ => panic!("expected exactly one Finished, got {events:?}"),
    }
}

/// A made-up folder to run in, absolute on this system.
#[must_use]
pub fn work_dir() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "C:/work" } else { "/work" })
}
