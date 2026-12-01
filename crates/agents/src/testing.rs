//! Checks every driver's tests run against its decoder: the [`Decoder`] contract, proved per CLI.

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
