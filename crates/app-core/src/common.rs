//! Small pieces every screen shares: tones, labels, progress text.

use std::sync::Arc;

use ot_client::domain::{CheckoutKind, RunStatus, UnixMillis, WorkStatus};
use serde::{Deserialize, Serialize};

/// Why a write intent is disabled while the daemon cannot be reached (ADR-16: the phone is a
/// read-only cache offline).
pub const OFFLINE_REASON: &str = "Offline: reconnect to the daemon to make changes";

/// What a checkout is, as a tag: "Primary", "Clone" or "Worktree".
#[must_use]
pub const fn checkout_kind_label(kind: CheckoutKind) -> &'static str {
    match kind {
        CheckoutKind::Primary => "Primary",
        CheckoutKind::Clone => "Clone",
        CheckoutKind::Worktree => "Worktree",
    }
}

/// Where a checkout sorts among its repository's: the primary, then other clones (folders in
/// their own right), then worktrees.
#[must_use]
pub const fn checkout_kind_rank(kind: CheckoutKind) -> u8 {
    match kind {
        CheckoutKind::Primary => 0,
        CheckoutKind::Clone => 1,
        CheckoutKind::Worktree => 2,
    }
}

/// The colour role a UI gives something. Each maps to a design token (`tone.<name>`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tone {
    #[default]
    Neutral,
    Active,
    Success,
    Warning,
    Danger,
}

impl Tone {
    /// The tone of a plan or task status.
    #[must_use]
    pub const fn of_work(status: WorkStatus) -> Self {
        match status {
            WorkStatus::InProgress => Self::Active,
            WorkStatus::Completed => Self::Success,
            WorkStatus::Blocked => Self::Warning,
            WorkStatus::Canceled => Self::Danger,
            _ => Self::Neutral,
        }
    }

    /// The tone of a run status.
    #[must_use]
    pub const fn of_run(status: RunStatus) -> Self {
        match status {
            RunStatus::Queued => Self::Neutral,
            RunStatus::InProgress => Self::Active,
            RunStatus::Completed => Self::Success,
            RunStatus::Failed => Self::Danger,
            RunStatus::Cancelled | RunStatus::Stale => Self::Warning,
        }
    }
}

/// The label a plan or task status is shown with.
#[must_use]
pub const fn work_label(status: WorkStatus) -> &'static str {
    match status {
        WorkStatus::Backlog => "Backlog",
        WorkStatus::Blocked => "Blocked",
        WorkStatus::Canceled => "Canceled",
        WorkStatus::Completed => "Done",
        WorkStatus::InProgress => "Running",
        WorkStatus::Pending => "Pending",
        WorkStatus::Promoted => "Promoted",
        WorkStatus::Queued => "Queued",
        WorkStatus::Skipped => "Skipped",
    }
}

/// What a task whose work waits for the reviewer is called, whatever its status (plan 01a263bd).
pub const IN_REVIEW: &str = "In review";

/// The label and tone a task is shown with. `in_review` is what the daemon last said; a task that
/// has ended since is not.
#[must_use]
pub fn task_label(status: WorkStatus, in_review: bool) -> (&'static str, Tone) {
    if in_review && !status.is_resolved() {
        (IN_REVIEW, Tone::Warning)
    } else {
        (work_label(status), Tone::of_work(status))
    }
}

/// The label a run status is shown with.
#[must_use]
pub const fn run_label(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Queued => "Queued",
        RunStatus::InProgress => "Running",
        RunStatus::Completed => "Completed",
        RunStatus::Failed => "Failed",
        RunStatus::Cancelled => "Cancelled",
        RunStatus::Stale => "Lost contact",
    }
}

/// "3 of 7 tasks done" and 0.0 to 1.0 (an empty plan reads as no text, no progress).
pub(crate) fn progress(done: usize, total: usize) -> (String, f32) {
    if total == 0 {
        (String::new(), 0.0)
    } else {
        (
            format!("{done} of {total} tasks done"),
            done as f32 / total as f32,
        )
    }
}

/// Where "now" comes from. Screens that group by age (the chat sidebar) read it, so tests inject
/// a fixed one instead of the system clock.
#[derive(Clone)]
pub struct Clock(Arc<dyn Fn() -> i64 + Send + Sync>);

impl Clock {
    /// The system clock.
    #[must_use]
    pub fn system() -> Self {
        Self(Arc::new(|| UnixMillis::now().0))
    }

    /// A clock that always reads `now_ms` (Unix milliseconds).
    #[must_use]
    pub fn fixed(now_ms: i64) -> Self {
        Self(Arc::new(move || now_ms))
    }

    /// A clock that calls `now`.
    #[must_use]
    pub fn from_fn(now: impl Fn() -> i64 + Send + Sync + 'static) -> Self {
        Self(Arc::new(now))
    }

    /// Unix milliseconds now.
    #[must_use]
    pub fn now_ms(&self) -> i64 {
        (self.0)()
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::system()
    }
}

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

/// `text` cut to at most `max` characters, with an ellipsis note of how much was dropped.
pub(crate) fn clip(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}… ({} more characters)", count - max)
}

/// `11:40 AM` for `at_ms` (Unix milliseconds) in the zone `offset_secs` east of UTC.
pub(crate) fn clock_label(at_ms: i64, offset_secs: i32) -> String {
    let local = at_ms.div_euclid(1000) + i64::from(offset_secs);
    let minutes = local.rem_euclid(86_400) / 60;
    let (hour, minute) = (minutes / 60, minutes % 60);
    let twelve = match hour % 12 {
        0 => 12,
        other => other,
    };
    let half = if hour < 12 { "AM" } else { "PM" };
    format!("{twelve}:{minute:02} {half}")
}

/// `11:40 AM` for a time on `now_ms`'s local day, else `Dec 5, 11:40 AM`.
pub(crate) fn when_label(now_ms: i64, at_ms: i64, offset_secs: i32) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day = |ms: i64| (ms.div_euclid(1000) + i64::from(offset_secs)).div_euclid(86_400);
    let clock = clock_label(at_ms, offset_secs);
    if day(now_ms) == day(at_ms) {
        return clock;
    }
    // Civil-from-days (Howard Hinnant).
    let z = day(at_ms) + 719_468;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let date = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let name = usize::try_from(month - 1)
        .ok()
        .and_then(|index| MONTHS.get(index))
        .copied()
        .unwrap_or("");
    format!("{name} {date}, {clock}")
}

/// "1 plan", "3 plans".
pub(crate) fn count_of(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Why a repository's checkout cannot be used, in plain words naming the repository and the
/// folder ("The checkout for OpenThrottle/monorepo at /Users/me/dev isn't a git repository").
fn checkout_sentence(
    repository: &str,
    path: Option<&str>,
    problem: &ot_client::CheckoutProblem,
) -> String {
    use ot_client::CheckoutProblem;
    let at = path.map_or_else(String::new, |path| format!(" at {path}"));
    match problem {
        CheckoutProblem::NoPrimary => format!(
            "{repository} has no checkout on this Mac. Add a folder to the repository to use it."
        ),
        CheckoutProblem::Missing => {
            format!("The checkout for {repository}{at} is missing from this Mac.")
        }
        CheckoutProblem::NotGit => {
            format!("The checkout for {repository}{at} isn't a git repository.")
        }
        CheckoutProblem::OriginMismatch { origin, remote } => {
            format!("The checkout for {repository}{at} points at {origin}, not {remote}.")
        }
    }
}

/// A conflict (ADR-25) as a short, plain sentence for a screen's banner.
#[must_use]
pub fn conflict_message(conflict: &ot_client::Conflict) -> String {
    use ot_client::Conflict;
    match conflict {
        Conflict::RepositoryInUse { plans: 1, .. } => {
            "A plan in this project runs in this repository. Change its repository first."
                .to_owned()
        }
        Conflict::RepositoryInUse { plans, .. } => format!(
            "{plans} plans in this project run in this repository. Change their repository first."
        ),
        Conflict::RepositoryHasHistory {
            checkouts,
            artifacts,
            ..
        } => format!(
            "This repository has history ({}, {}). Archive it instead.",
            count_of(*checkouts, "checkout", "checkouts"),
            count_of(*artifacts, "commit", "commits")
        ),
        Conflict::RepositoryNotInProject { .. } => {
            "That repository is not one of the project's repositories.".to_owned()
        }
        Conflict::AvatarTooLarge { len, max } => format!(
            "That image is {} KB; the most allowed is {} KB.",
            len.div_ceil(1024),
            max / 1024
        ),
        Conflict::AvatarType { .. } => "Use a PNG, JPEG or WebP image.".to_owned(),
        Conflict::AttachmentTooLarge { len, max } => format!(
            "That file is {} MB; the most allowed is {} MB.",
            len.div_ceil(1024 * 1024),
            max / (1024 * 1024)
        ),
        Conflict::AttachmentType => "Attach a PNG, JPEG, GIF or WebP image.".to_owned(),
        Conflict::RunTargetAmbiguous { candidates, .. } => {
            let names: Vec<&str> = candidates.iter().map(|r| r.name.as_str()).collect();
            format!(
                "This plan could run in {} repositories ({}). Pick one on the plan.",
                candidates.len(),
                names.join(", ")
            )
        }
        Conflict::RunTargetNone { .. } => {
            "This plan has no repository to run in. Set one on the plan or its project.".to_owned()
        }
        Conflict::AllowedCommandsFull { max } => format!(
            "This automation already allows {max} commands. Remove one in the automation editor."
        ),
        Conflict::CannotSteer { why, .. } => format!("{why}. The message stays queued."),
        Conflict::PermissionAlreadyAnswered { .. } => {
            "That permission request was already answered.".to_owned()
        }
        Conflict::PermissionTurnSettled { .. } => {
            "That turn has already ended, so the request can no longer be answered.".to_owned()
        }
        Conflict::AppUnavailable { server, message } => {
            let mut text = format!("The {server} app is unavailable: {message}");
            if !text.ends_with('.') {
                text.push('.');
            }
            text
        }
        Conflict::NotARepository { path, file_count } => {
            format!("{path} is not a git repository yet ({file_count} files).")
        }
        Conflict::ChatBusy { .. } => {
            "This chat has a turn queued or running. Wait for it or stop it first.".to_owned()
        }
        Conflict::TurnRunning { .. } => "Wait for the turn to finish.".to_owned(),
        Conflict::ChangedOnDisk { path } => format!("{path} changed on disk since you opened it."),
        Conflict::ChatArchived { .. } => {
            "This chat is archived. Unarchive it to send to it.".to_owned()
        }
        Conflict::ChatActiveSince { .. } => {
            "This chat was active or changed since, so it was left as it is.".to_owned()
        }
        Conflict::ChildrenRunning { running: 1, .. } => {
            "An agent this chat delegated is still running. Stop it first.".to_owned()
        }
        Conflict::ChildrenRunning { running, .. } => {
            format!("{running} agents this chat delegated are still running. Stop them first.")
        }
        Conflict::CheckoutUnusable {
            repository_name,
            path,
            problem,
            ..
        } => checkout_sentence(repository_name, path.as_deref(), problem),
        // The sentence names every step that finished and the one that failed.
        Conflict::PublishIncomplete { .. } => conflict.to_string(),
        Conflict::ProjectFolderCapReached { max } => folder_cap_sentence(*max),
        Conflict::ProjectRepositoryCapReached { max } => repository_cap_sentence(*max),
        Conflict::FolderCoveredByRoot { root, .. } => {
            format!("The project's root folder {root} already covers it.")
        }
        // The sentence says which rule and what to change.
        Conflict::ActionCapReached { .. }
        | Conflict::ActionNameTaken { .. }
        | Conflict::ActionShortcutTaken { .. }
        | Conflict::ActionIsShared
        | Conflict::SharedActionNotApproved { .. } => conflict.to_string(),
        Conflict::ContextRefreshUnsupported { .. } => {
            "There is nothing to refresh for this kind of item.".to_owned()
        }
        Conflict::ContextRefreshFailed { message, .. } => {
            format!("It could not be refreshed: {message}.")
        }
        Conflict::Loop(refusal) => loop_sentence(refusal),
        Conflict::Chain(refusal) => chain_sentence(refusal),
    }
}

/// A loop refusal as a plain sentence.
fn loop_sentence(refusal: &ot_client::domain::LoopRefusal) -> String {
    use ot_client::domain::{LoopRefusal, PlanHolder};
    match refusal {
        LoopRefusal::PlanBusy {
            holder: PlanHolder::Loop { .. },
            ..
        } => "That plan already has a loop running or waiting for a slot.".to_owned(),
        LoopRefusal::PlanBusy {
            holder: PlanHolder::Chain { name, .. },
            ..
        } => format!("That plan is already waiting, running or failed in the chain \"{name}\"."),
        LoopRefusal::IllegalTransition { .. }
        | LoopRefusal::TooDeep { .. }
        | LoopRefusal::TooManyChildren { .. }
        | LoopRefusal::WorktreeRefused { .. }
        | LoopRefusal::BrowserSitesRefused { .. }
        | LoopRefusal::AgentOff { .. } => refusal.to_string(),
    }
}

/// A chain refusal as a plain sentence.
fn chain_sentence(refusal: &ot_client::domain::ChainRefusal) -> String {
    use ot_client::domain::{ChainCommand, ChainRefusal};
    match refusal {
        ChainRefusal::IllegalTransition { command, .. } => match command {
            ChainCommand::Pause => "The chain isn't running, so there's nothing to pause.",
            ChainCommand::Stop => "The chain isn't running, so there's nothing to stop.",
            ChainCommand::Start
            | ChainCommand::Halt
            | ChainCommand::Drain
            | ChainCommand::Interrupt => "The chain can't do that right now.",
        }
        .to_owned(),
        ChainRefusal::IllegalEntryTransition { .. } => {
            "That plan can't change like that in the chain.".to_owned()
        }
        ChainRefusal::AlreadyInChain { .. } => "That plan is already in the chain.".to_owned(),
        ChainRefusal::NotQueued { .. } => {
            "That plan has already started, so it can't be moved or removed.".to_owned()
        }
        ChainRefusal::NothingQueued { .. } => "Add a plan to the chain first.".to_owned(),
        ChainRefusal::AnotherRunning { .. } => "A plan in the chain is still running.".to_owned(),
        ChainRefusal::ChainNotRunning { .. } => "The chain isn't running.".to_owned(),
        ChainRefusal::StopPending { .. } => {
            "The chain is still stopping. Try again in a moment.".to_owned()
        }
        ChainRefusal::ParentNotInChain { .. } => {
            "A plan can only stack on a plan in the same chain.".to_owned()
        }
        ChainRefusal::ParentCycle { .. } => {
            "A plan can't stack on itself or on a plan beneath it.".to_owned()
        }
    }
}

/// "1,000" for 1000: digits in groups of three.
pub(crate) fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The one wording of "the project holds as many folders as it can", for a refusal, a disabled
/// button and a daemon conflict alike.
pub(crate) fn folder_cap_sentence(max: impl std::fmt::Display) -> String {
    format!("This project already has the most folders it can hold ({max}). Remove one first.")
}

/// The one wording of "the project has as many repositories as it can".
pub(crate) fn repository_cap_sentence(max: impl std::fmt::Display) -> String {
    format!("This project already has the most repositories it can hold ({max}). Unlink one first.")
}

#[cfg(test)]
mod tests {
    use ot_client::Conflict;
    use ot_client::domain::{ProjectId, RepositoryId};

    use super::*;

    const AT: i64 = 1_800_000_000_000; // 2027-01-15 08:00 UTC
    const HOUR: i64 = 3_600_000;

    #[test]
    fn times_read_in_the_local_zone_on_a_twelve_hour_clock() {
        assert_eq!(clock_label(AT, 0), "8:00 AM");
        assert_eq!(clock_label(AT, -5 * 3600), "3:00 AM");
        assert_eq!(clock_label(AT + 4 * HOUR, 0), "12:00 PM");
        assert_eq!(clock_label(AT + 5 * HOUR + 60_000, 0), "1:01 PM");
        assert_eq!(clock_label(AT - 8 * HOUR + 5 * 60_000, 0), "12:05 AM");
    }

    #[test]
    fn a_time_on_another_day_names_the_day() {
        assert_eq!(when_label(AT + HOUR, AT, 0), "8:00 AM");
        assert_eq!(when_label(AT + 24 * HOUR, AT, 0), "Jan 15, 8:00 AM");
        // 8:00 UTC is 22:00 at +14h: an hour on it is the same day, three hours on it is not.
        assert_eq!(when_label(AT + HOUR, AT, 14 * 3600), "10:00 PM");
        assert_eq!(when_label(AT + 3 * HOUR, AT, 14 * 3600), "Jan 15, 10:00 PM");
    }

    #[test]
    fn conflicts_read_as_plain_sentences() {
        let history = Conflict::RepositoryHasHistory {
            repository_id: RepositoryId::new_v7(),
            checkouts: 3,
            artifacts: 12,
        };
        assert_eq!(
            conflict_message(&history),
            "This repository has history (3 checkouts, 12 commits). Archive it instead."
        );
        let in_use = Conflict::RepositoryInUse {
            project_id: ProjectId::new_v7(),
            repository_id: RepositoryId::new_v7(),
            plans: 1,
        };
        assert_eq!(
            conflict_message(&in_use),
            "A plan in this project runs in this repository. Change its repository first."
        );
        assert_eq!(
            conflict_message(&Conflict::AvatarTooLarge {
                len: 600 * 1024,
                max: 512 * 1024
            }),
            "That image is 600 KB; the most allowed is 512 KB."
        );
        // otd's words for a remote server that refused its token (ot-chat's AppError).
        assert_eq!(
            conflict_message(&Conflict::AppUnavailable {
                server: "linear".to_owned(),
                message: "the MCP server did not accept its credentials, so sign in to it again"
                    .to_owned(),
            }),
            "The linear app is unavailable: the MCP server did not accept its credentials, so \
             sign in to it again."
        );
    }
}
