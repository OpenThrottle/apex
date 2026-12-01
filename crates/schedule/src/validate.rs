//! Validation at save (D13): a schedule that cannot work fails when it is saved, not at 9am.

use ot_domain::{ChatAccess, Destination, ScheduleDraft, ScheduleSpec, UnixMillis, Workspace};

use crate::ScheduleError;
use crate::next::{parse_date_time, parse_time, timestamp, zone};

/// The shortest interval, in minutes.
pub const MIN_INTERVAL_MINUTES: i64 = 5;
/// The longest interval, in minutes: seven days.
pub const MAX_INTERVAL_MINUTES: i64 = 7 * 24 * 60;
/// The longest a run may take before it is cancelled, in minutes.
pub const MAX_TIMEOUT_MINUTES: u32 = 240;

/// Whether `spec` can fire in `tz`: a known zone, a well-formed time or date, at least one weekday,
/// a `once` still ahead of `now`, and an interval of 5 minutes to 7 days.
pub fn validate(spec: &ScheduleSpec, tz: &str, now: UnixMillis) -> Result<(), ScheduleError> {
    let tz = zone(tz)?;
    match spec {
        ScheduleSpec::AtTime { time, weekdays } => {
            parse_time(time)?;
            if weekdays.is_empty() {
                return Err(ScheduleError::NoWeekdays);
            }
        }
        ScheduleSpec::Once { at } => {
            let civil = parse_date_time(at)?;
            let fire = tz
                .to_ambiguous_timestamp(civil)
                .compatible()
                .map_err(|_| ScheduleError::OutOfRange)?;
            if fire.as_millisecond() <= timestamp(now)?.as_millisecond() {
                return Err(ScheduleError::OnceInPast);
            }
        }
        ScheduleSpec::Interval { every, unit } => {
            let minutes = i64::from(*every) * (unit.millis() / 60_000);
            if minutes < MIN_INTERVAL_MINUTES {
                return Err(ScheduleError::IntervalTooShort {
                    min: MIN_INTERVAL_MINUTES,
                });
            }
            if minutes > MAX_INTERVAL_MINUTES {
                return Err(ScheduleError::IntervalTooLong {
                    max: MAX_INTERVAL_MINUTES,
                });
            }
        }
    }
    Ok(())
}

/// The access cap for an unattended run (D4): `fullAccess` only in a new worktree per run, since a
/// person is not watching; on an existing checkout it is capped at `autoAcceptEdits`.
pub const fn check_access(workspace: &Workspace, access: ChatAccess) -> Result<(), ScheduleError> {
    match (workspace, access) {
        (Workspace::Checkout { .. }, ChatAccess::FullAccess) => {
            Err(ScheduleError::FullAccessNeedsNewWorktree)
        }
        _ => Ok(()),
    }
}

/// Every check that needs no database: the name and prompt, the timeout, the spec, the access
/// cap, and that continuing one chat uses an existing checkout. The repository and checkout being
/// registered is for the store to check. The driver, model and effort are checked against
/// `chat.capabilities` by the service.
pub fn validate_draft(draft: &ScheduleDraft, now: UnixMillis) -> Result<(), ScheduleError> {
    if draft.name.trim().is_empty() {
        return Err(ScheduleError::EmptyName);
    }
    if draft.prompt.trim().is_empty() {
        return Err(ScheduleError::EmptyPrompt);
    }
    if !(1..=MAX_TIMEOUT_MINUTES).contains(&draft.timeout_minutes) {
        return Err(ScheduleError::BadTimeout {
            got: draft.timeout_minutes,
            max: MAX_TIMEOUT_MINUTES,
        });
    }
    if draft.destination == Destination::Chat
        && matches!(draft.workspace, Workspace::NewWorktree { .. })
    {
        return Err(ScheduleError::ChatNeedsCheckout);
    }
    check_access(&draft.workspace, draft.access)?;
    validate(&draft.spec, &draft.timezone, now)
}

#[cfg(test)]
mod tests {
    use ot_domain::{CheckoutId, IntervalUnit, MisfirePolicy, RepositoryId, Weekday};

    use super::*;

    fn interval(every: u32, unit: IntervalUnit) -> ScheduleSpec {
        ScheduleSpec::Interval { every, unit }
    }

    #[test]
    fn interval_bounds() {
        let now = UnixMillis(0);
        assert_eq!(
            validate(&interval(4, IntervalUnit::Minutes), "UTC", now),
            Err(ScheduleError::IntervalTooShort { min: 5 })
        );
        assert_eq!(
            validate(&interval(5, IntervalUnit::Minutes), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&interval(7, IntervalUnit::Days), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&interval(169, IntervalUnit::Hours), "UTC", now),
            Err(ScheduleError::IntervalTooLong { max: 10_080 })
        );
        assert_eq!(
            validate(&interval(0, IntervalUnit::Hours), "UTC", now),
            Err(ScheduleError::IntervalTooShort { min: 5 })
        );
    }

    #[test]
    fn spec_shape() {
        let now = UnixMillis(0);
        let at_time = |time: &str, weekdays: Vec<Weekday>| ScheduleSpec::AtTime {
            time: time.to_owned(),
            weekdays,
        };
        assert_eq!(
            validate(&at_time("09:00", vec![Weekday::Mon]), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&at_time("9:00", vec![Weekday::Mon]), "UTC", now),
            Err(ScheduleError::BadTime("9:00".to_owned()))
        );
        assert_eq!(
            validate(&at_time("25:00", vec![Weekday::Mon]), "UTC", now),
            Err(ScheduleError::BadTime("25:00".to_owned()))
        );
        assert_eq!(
            validate(&at_time("09:00", vec![]), "UTC", now),
            Err(ScheduleError::NoWeekdays)
        );
        assert_eq!(
            validate(&at_time("09:00", vec![Weekday::Mon]), "Nowhere/Land", now),
            Err(ScheduleError::BadTimezone("Nowhere/Land".to_owned()))
        );
    }

    #[test]
    fn once_must_be_ahead() {
        let spec = ScheduleSpec::Once {
            at: "1970-01-02T00:00".to_owned(),
        };
        assert_eq!(validate(&spec, "UTC", UnixMillis(0)), Ok(()));
        assert_eq!(
            validate(&spec, "UTC", UnixMillis(86_400_000)),
            Err(ScheduleError::OnceInPast)
        );
        assert_eq!(
            validate(
                &ScheduleSpec::Once {
                    at: "tomorrow".to_owned()
                },
                "UTC",
                UnixMillis(0)
            ),
            Err(ScheduleError::BadDateTime("tomorrow".to_owned()))
        );
    }

    fn draft(workspace: Workspace) -> ScheduleDraft {
        ScheduleDraft {
            name: "Triage".to_owned(),
            prompt: "Look at the issues".to_owned(),
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            workspace,
            spec: interval(30, IntervalUnit::Minutes),
            timezone: "UTC".to_owned(),
            misfire: MisfirePolicy::RunOnce,
            timeout_minutes: 15,
        }
    }

    fn checkout() -> Workspace {
        Workspace::Checkout {
            repository_id: RepositoryId::new_v7(),
            checkout_id: CheckoutId::new_v7(),
        }
    }

    fn worktree() -> Workspace {
        Workspace::NewWorktree {
            repository_id: RepositoryId::new_v7(),
            base_branch: None,
        }
    }

    #[test]
    fn a_draft_is_checked_whole() {
        let now = UnixMillis(0);
        assert_eq!(validate_draft(&draft(checkout()), now), Ok(()));

        let mut blank = draft(checkout());
        blank.name = "  ".to_owned();
        assert_eq!(validate_draft(&blank, now), Err(ScheduleError::EmptyName));
        blank.name = "x".to_owned();
        blank.prompt = String::new();
        assert_eq!(validate_draft(&blank, now), Err(ScheduleError::EmptyPrompt));

        for got in [0, 241] {
            let mut slow = draft(checkout());
            slow.timeout_minutes = got;
            assert_eq!(
                validate_draft(&slow, now),
                Err(ScheduleError::BadTimeout { got, max: 240 })
            );
        }

        let mut chat = draft(worktree());
        chat.destination = Destination::Chat;
        assert_eq!(
            validate_draft(&chat, now),
            Err(ScheduleError::ChatNeedsCheckout)
        );
    }

    #[test]
    fn full_access_needs_a_new_worktree() {
        let now = UnixMillis(0);
        let mut on_checkout = draft(checkout());
        on_checkout.access = ChatAccess::FullAccess;
        assert_eq!(
            validate_draft(&on_checkout, now),
            Err(ScheduleError::FullAccessNeedsNewWorktree)
        );
        let mut in_worktree = draft(worktree());
        in_worktree.access = ChatAccess::FullAccess;
        assert_eq!(validate_draft(&in_worktree, now), Ok(()));
        // Supervised is allowed anywhere.
        on_checkout.access = ChatAccess::Supervised;
        assert_eq!(validate_draft(&on_checkout, now), Ok(()));
    }
}
