//! The accounts of several machines put together, and one account in words.

use ot_client::domain::{AccountLimits, LimitWindow, LimitsGap, UsageSourceRef};

use super::{LimitsNoteView, capitalised};
use crate::common::{Tone, count_of, when_label};
use crate::session_commands::driver_label;
use crate::usage_prices::and_list;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// Percent left at which a window is called near its limit.
const NEAR: f64 = 20.0;

/// Now, and where: what times are written against.
#[derive(Clone, Copy, Debug)]
pub(crate) struct When {
    pub(crate) now_ms: i64,
    pub(crate) utc_offset_secs: i32,
}

/// One limit of an account.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitWindowView {
    pub id: String,
    /// "Weekly".
    pub label: String,
    /// What is left, from 0 to 100: the bar's length. `None` when the window has started again since it
    /// was read, so that nothing is known: no bar then.
    pub percent_left: Option<f64>,
    /// "75% left".
    pub left_label: String,
    /// "Resets in 3 days 4 hr"; `None` when the agent does not say.
    pub reset_label: Option<String>,
    /// "Resets Jan 4, 4:00 AM", for a tooltip.
    pub reset_at_label: Option<String>,
    /// "Near the limit" or "Limit reached", beside the tone.
    pub state_label: Option<String>,
    pub tone: Tone,
    /// The bar, read out: "75% left, near the limit, resets in 3 days".
    pub spoken: String,
}

/// One account. Every string is final copy.
#[derive(Clone, Debug, PartialEq)]
pub struct LimitsAccountView {
    pub id: String,
    /// The email, or what the HTTP source calls it.
    pub title: String,
    /// "Max".
    pub plan: Option<String>,
    /// "On this computer and studio".
    pub machines: String,
    /// "From My plans", for an account an HTTP source reports.
    pub source: Option<String>,
    pub windows: Vec<LimitWindowView>,
    /// "Read 5 min ago".
    pub read_label: Option<String>,
    /// Why there is no newer reading, or none.
    pub problem: Option<String>,
    /// "2 banked resets, the next expires Jan 12, 3:00 PM".
    pub credits: Option<String>,
    /// "Redeem them in Codex.": nothing here does.
    pub credits_note: Option<String>,
}

/// An account, and the machines that know it.
#[derive(Debug)]
pub(crate) struct Merged<'a> {
    pub(crate) limits: &'a AccountLimits,
    /// Who read `limits`.
    from: &'a str,
    machines: Vec<&'a str>,
}

/// What tells one endpoint from another, on every machine.
pub(super) fn endpoint(source: &UsageSourceRef) -> String {
    if source.endpoint.is_empty() {
        source.id.to_string()
    } else {
        source.endpoint.clone()
    }
}

/// The same account has the same one on every machine. Never by the email: one can have a plan of its
/// own and a team's. `None` for an account that cannot be told from another.
fn key(limits: &AccountLimits) -> Option<(Option<&str>, Option<String>, &str)> {
    let account = limits.account.as_deref()?;
    let source = limits.source.as_ref().map(endpoint);
    Some((limits.provider.as_deref(), source, account))
}

/// Every account once, with its newest reading and every machine it is on, in the order first seen.
/// `read` is each machine's name with one entry of it. What is about no account is left out.
pub(crate) fn merged<'a>(
    read: impl Iterator<Item = (&'a str, &'a AccountLimits)>,
) -> Vec<Merged<'a>> {
    let newness = |limits: &AccountLimits| (limits.read_at.map(|at| at.0), limits.gap.is_none());
    let mut all: Vec<Merged<'a>> = Vec::new();
    for (machine, limits) in read.filter(|(_, limits)| !super::is_about_no_account(limits)) {
        let account = key(limits);
        let known = all
            .iter_mut()
            .find(|one| account.is_some() && key(one.limits) == account);
        let Some(one) = known else {
            all.push(Merged {
                limits,
                from: machine,
                machines: vec![machine],
            });
            continue;
        };
        if !one.machines.contains(&machine) {
            one.machines.push(machine);
        }
        if newness(limits) > newness(one.limits) {
            one.limits = limits;
            one.from = machine;
        }
    }
    all
}

/// `account` in words. `only` is for an app with one machine.
pub(crate) fn account_view(account: &Merged<'_>, only: bool, when: When) -> LimitsAccountView {
    let limits = account.limits;
    let agent = limits.provider.as_deref().map(driver_label);
    let place = if only || account.machines.len() == 1 {
        String::new()
    } else {
        format!(" on {}", account.from)
    };
    let problem = limits.gap.as_ref().map(|gap| match gap {
        LimitsGap::NotAllowed => {
            format!("Not read any more{place}: reading its limits is turned off")
        }
        LimitsGap::Failed { at, message } if limits.read_at.is_some() => format!(
            "No newer reading{place}, last tried {}: {message}",
            ago(at.0, when.now_ms)
        ),
        LimitsGap::Failed { message, .. } => format!("Could not be read{place}: {message}"),
        LimitsGap::NotInstalled => format!("Not read any more{place}: the agent is not installed"),
        LimitsGap::NotSignedIn => format!("Not read any more{place}: signed out"),
        LimitsGap::ApiKey => format!("Not read any more{place}: it uses an API key now"),
        LimitsGap::NotReported => format!("No limits are reported{place}"),
    });
    let credits = limits.reset_credits.filter(|credits| credits.available > 0);
    LimitsAccountView {
        id: key(limits).map_or_else(
            || format!("{}-{}", account.from, limits.label.as_deref().unwrap_or("")),
            |(agent, source, account)| {
                let (agent, source) = (agent.unwrap_or(""), source.unwrap_or_default());
                format!("{agent}/{source}/{account}")
            },
        ),
        title: [&limits.label, &limits.email]
            .into_iter()
            .flatten()
            .find(|name| !name.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "Signed-in account".to_owned()),
        plan: limits.plan.as_deref().map(capitalised),
        machines: format!("On {}", and_list(&account.machines)),
        source: limits
            .source
            .as_ref()
            .map(|source| format!("From {}", source.label)),
        windows: limits
            .windows
            .iter()
            .map(|window| window_view(window, when))
            .collect(),
        read_label: limits
            .read_at
            .map(|at| format!("Read {}", ago(at.0, when.now_ms))),
        problem,
        credits: credits.map(|credits| {
            let count = count_of(credits.available, "banked reset", "banked resets");
            match credits.next_expires_at {
                Some(at) => {
                    let first = if credits.available == 1 {
                        "it"
                    } else {
                        "the next"
                    };
                    let at = when_label(when.now_ms, at.0, when.utc_offset_secs);
                    format!("{count}, {first} expires {at}")
                }
                None => count,
            }
        }),
        credits_note: credits.map(|credits| {
            let them = if credits.available == 1 { "it" } else { "them" };
            format!("Redeem {them} in {}.", agent.unwrap_or("the agent"))
        }),
    }
}

fn window_view(window: &LimitWindow, when: When) -> LimitWindowView {
    let resets = window.resets_at.map(|at| at.0);
    let reset_at_label = resets.map(|at| {
        format!(
            "Resets {}",
            when_label(when.now_ms, at, when.utc_offset_secs)
        )
    });
    // What was used then says nothing of the window that runs now.
    if resets.is_some_and(|at| at <= when.now_ms) {
        return LimitWindowView {
            id: window.id.clone(),
            label: window.label.clone(),
            percent_left: None,
            left_label: "Reset since it was read".to_owned(),
            reset_label: None,
            reset_at_label: None,
            state_label: None,
            tone: Tone::Neutral,
            spoken: "Reset since it was read".to_owned(),
        };
    }
    let left = (100.0 - window.used_percent).clamp(0.0, 100.0);
    let (state, tone) = if left <= 0.0 {
        (Some("Limit reached"), Tone::Danger)
    } else if left <= NEAR {
        (Some("Near the limit"), Tone::Warning)
    } else {
        (None, Tone::Active)
    };
    // Rounded, and never to "0%" or "100%" when it is not that.
    let left_label = if left > 0.0 && left < 1.0 {
        "Under 1% left".to_owned()
    } else if left < 100.0 {
        format!("{:.0}% left", left.round().min(99.0))
    } else {
        "100% left".to_owned()
    };
    let reset_label = resets.map(|at| format!("Resets in {}", span(at - when.now_ms)));
    let spoken = [
        Some(left_label.clone()),
        state.map(str::to_lowercase),
        reset_label
            .as_ref()
            .map(|label| label.replacen('R', "r", 1)),
    ];
    LimitWindowView {
        id: window.id.clone(),
        label: window.label.clone(),
        percent_left: Some(left),
        left_label,
        reset_label,
        reset_at_label,
        state_label: state.map(str::to_owned),
        tone,
        spoken: spoken.into_iter().flatten().collect::<Vec<_>>().join(", "),
    }
}

/// What a machine says of an agent or a source with no account to show. Nothing for an agent that is not
/// there.
pub(crate) fn gap_note(
    entry: &AccountLimits,
    machine: &str,
    only: bool,
    reading: bool,
    when: When,
) -> Option<LimitsNoteView> {
    let agent = entry.provider.as_deref().map_or("The source", driver_label);
    let on = if only {
        String::new()
    } else {
        format!(" on {machine}")
    };
    let (text, tone) = match &entry.gap {
        Some(LimitsGap::NotInstalled | LimitsGap::NotReported) => return None,
        Some(LimitsGap::NotAllowed) => (
            format!(
                "Reading its limits is turned off{on}. Turn it on in Settings › Agent CLIs{on}."
            ),
            Tone::Neutral,
        ),
        Some(LimitsGap::NotSignedIn) => (format!("{agent} is not signed in{on}."), Tone::Neutral),
        Some(LimitsGap::ApiKey) => (
            format!("{agent} uses an API key{on}, which has no subscription limits."),
            Tone::Neutral,
        ),
        Some(LimitsGap::Failed { at, message }) => (
            format!(
                "Could not be read{on}, last tried {}: {message}",
                ago(at.0, when.now_ms)
            ),
            Tone::Warning,
        ),
        None if reading => (format!("Reading its limits{on}…"), Tone::Neutral),
        None => (format!("Nothing was read yet{on}."), Tone::Neutral),
    };
    Some(LimitsNoteView { text, tone })
}

/// Two accounts that would look the same get the part of their ids that differs: one person's accounts
/// in two organisations may share the end.
pub(super) fn tell_apart(accounts: &mut [LimitsAccountView]) {
    let named: Vec<_> = accounts
        .iter()
        .map(|a| (a.title.clone(), a.plan.clone(), a.source.clone()))
        .collect();
    let ids: Vec<Vec<char>> = accounts.iter().map(|a| a.id.chars().collect()).collect();
    for (at, account) in accounts.iter_mut().enumerate() {
        let alike: Vec<&[char]> = (0..named.len())
            .filter(|other| named[*other] == named[at])
            .map(|other| ids[other].as_slice())
            .collect();
        if alike.len() > 1 {
            account.title = format!("{} (…{})", account.title, differing(&ids[at], &alike));
        }
    }
}

/// Four characters of `id`, or as many more as it takes, that no other of `alike` has in that place.
fn differing(id: &[char], alike: &[&[char]]) -> String {
    let shared = (0..id.len())
        .take_while(|n| {
            alike
                .iter()
                .all(|o| o.iter().rev().nth(*n) == id.iter().rev().nth(*n))
        })
        .count();
    let part = |id: &[char], len: usize| -> String {
        let end = id.len().saturating_sub(shared);
        id[end.saturating_sub(len)..end].iter().collect()
    };
    let unique = |len: &usize| {
        let own = part(id, *len);
        alike
            .iter()
            .filter(|other| part(other, *len) == own)
            .count()
            == 1
    };
    let len = (4..=id.len()).find(unique).unwrap_or(id.len());
    part(id, len)
}

/// "just now", "5 min ago", "3 hr ago", "2 days ago".
pub(crate) fn ago(at_ms: i64, now_ms: i64) -> String {
    let age = now_ms - at_ms;
    if age < MINUTE {
        return "just now".to_owned();
    }
    let text = match age {
        ..HOUR => format!("{} min", age / MINUTE),
        HOUR..DAY => format!("{} hr", age / HOUR),
        _ => days(age / DAY),
    };
    format!("{text} ago")
}

/// "under a minute", "42 min", "3 hr 12 min", "6 days 4 hr".
fn span(ms: i64) -> String {
    let (whole, rest) = match ms {
        ..MINUTE => return "under a minute".to_owned(),
        MINUTE..HOUR => return format!("{} min", ms / MINUTE),
        HOUR..DAY => (format!("{} hr", ms / HOUR), (ms % HOUR / MINUTE, "min")),
        _ => (days(ms / DAY), (ms % DAY / HOUR, "hr")),
    };
    match rest {
        (0, _) => whole,
        (n, unit) => format!("{whole} {n} {unit}"),
    }
}

fn days(n: i64) -> String {
    count_of(u32::try_from(n).unwrap_or(u32::MAX), "day", "days")
}
