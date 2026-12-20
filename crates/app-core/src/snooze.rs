//! Snooze (plan 01a29436): the preset wake times, how a wake time reads, and the dialog that picks
//! one.
//!
//! The daemon stores only an absolute wake time, or none for "until I wake it", so a preset is
//! turned into a time here, in the device's time zone. The calendar presets are wall-clock times
//! (9:00 tomorrow is 9:00 whatever the clocks did overnight), so they need the zone itself, not
//! its offset of the moment. Everything below is a pure function of now and the zone.

use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::{Timestamp, ToSpan};
use ot_client::domain::{Chat, ChatId};

const HOUR_MS: i64 = 3_600_000;

/// The hour the calendar presets wake a thread at.
const MORNING: i8 = 9;

/// A choice of the snooze menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SnoozePreset {
    InOneHour,
    InThreeHours,
    /// 9:00 tomorrow.
    Tomorrow,
    /// 9:00 on the Monday after today: a week away when today is Monday.
    NextMonday,
    /// "Pick a time…": opens the dialog's date and time fields.
    PickTime,
    /// No wake time: until the user, a send or something that needs the user wakes it.
    UntilWoken,
}

impl SnoozePreset {
    /// The menu's order.
    pub const ALL: [Self; 6] = [
        Self::InOneHour,
        Self::InThreeHours,
        Self::Tomorrow,
        Self::NextMonday,
        Self::PickTime,
        Self::UntilWoken,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::InOneHour => "In 1 hour",
            Self::InThreeHours => "In 3 hours",
            Self::Tomorrow => "Tomorrow 9:00",
            Self::NextMonday => "Next Monday 9:00",
            Self::PickTime => "Pick a time…",
            Self::UntilWoken => "Until I wake it",
        }
    }
}

/// One entry of the snooze menu, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnoozePresetView {
    pub preset: SnoozePreset,
    pub label: String,
    /// The day and time it wakes the thread ("Mon 9:00"); empty for the entries with none.
    pub time_label: String,
}

/// The dialog's date and time fields, after "Pick a time…".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnoozePickerView {
    /// `YYYY-MM-DD`, as a date field holds it.
    pub date: String,
    /// `HH:MM`, as a time field holds it.
    pub time: String,
    /// The earliest date to offer: today.
    pub min_date: String,
    /// "Wakes Mon 9:00", when the fields hold a time that can be used.
    pub result_label: Option<String>,
    /// Why the time cannot be used, when it cannot.
    pub error: Option<String>,
    pub can_save: bool,
    pub save_label: String,
}

/// The snooze dialog: the presets for one thread (dropped on Snoozed, or `Z`), or with `picker`
/// the date and time fields, for one thread or the picked ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnoozeDialogView {
    /// "Snooze “Draft the release notes”" or "Snooze 3 threads".
    pub title: String,
    /// The thread it is for; none for the picked threads.
    pub chat_id: Option<String>,
    pub presets: Vec<SnoozePresetView>,
    pub picker: Option<SnoozePickerView>,
}

/// The line above the composer of a snoozed thread, with a Wake button ([`SnoozeInput::Wake`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnoozedBarView {
    /// "Snoozed until Mon 9:00 · sending a message wakes it".
    pub message: String,
    pub action_label: String,
}

/// What the user does about snoozing (`Intent::Snooze`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnoozeInput {
    /// A preset, for one thread or (no id) the picked ones. [`SnoozePreset::PickTime`] opens the
    /// dialog's fields.
    Choose {
        chat_id: Option<String>,
        preset: SnoozePreset,
    },
    /// Wake a thread.
    Wake {
        chat_id: String,
    },
    /// Open the dialog with the presets for a thread.
    OpenDialog {
        chat_id: String,
    },
    /// The dialog's date field changed.
    SetDate {
        date: String,
    },
    /// The dialog's time field changed.
    SetTime {
        time: String,
    },
    /// Snooze until the picked time.
    Save,
    CloseDialog,
    /// Open or close the Snoozed section; opening it loads its first page.
    ToggleSection,
    /// Load the next page of the Snoozed section.
    LoadMore,
}

/// The time zone called `name`, or the fixed offset when the zone is not known.
pub(crate) fn zone(name: &str, utc_offset_secs: i32) -> TimeZone {
    TimeZone::get(name).unwrap_or_else(|_| {
        TimeZone::fixed(Offset::from_seconds(utc_offset_secs).unwrap_or(Offset::UTC))
    })
}

/// What the clocks in `zone` show at `ms`.
fn local(ms: i64, zone: &TimeZone) -> Option<DateTime> {
    Some(zone.to_datetime(Timestamp::from_millisecond(ms).ok()?))
}

/// The instant the clocks in `zone` show `date` and `time`. A time the clocks skip is the same
/// time after the jump; one they show twice is the first.
fn at(date: Date, time: Time, zone: &TimeZone) -> Option<i64> {
    let instant = zone.to_timestamp(date.to_datetime(time)).ok()?;
    Some(instant.as_millisecond())
}

/// When `preset` wakes a thread snoozed at `now_ms`; `None` for the two without a time of their
/// own.
#[must_use]
pub fn wake_time(preset: SnoozePreset, now_ms: i64, zone: &TimeZone) -> Option<i64> {
    let morning = Time::constant(MORNING, 0, 0, 0);
    let today = || local(now_ms, zone).map(|now| now.date());
    match preset {
        SnoozePreset::InOneHour => Some(now_ms + HOUR_MS),
        SnoozePreset::InThreeHours => Some(now_ms + 3 * HOUR_MS),
        SnoozePreset::Tomorrow => at(today()?.tomorrow().ok()?, morning, zone),
        SnoozePreset::NextMonday => at(
            today()?.nth_weekday(1, Weekday::Monday).ok()?,
            morning,
            zone,
        ),
        SnoozePreset::PickTime | SnoozePreset::UntilWoken => None,
    }
}

/// A time as a day and a time of day: "Mon 9:00" within the next six days, then with its date
/// ("Mon 28 Dec 9:00"), and its year when that is another one.
#[must_use]
pub fn day_time(ms: i64, now_ms: i64, zone: &TimeZone) -> String {
    let (Some(then), Some(now)) = (local(ms, zone), local(now_ms, zone)) else {
        return String::new();
    };
    let near = now
        .date()
        .checked_add(6.days())
        .is_ok_and(|last| then.date() <= last && then.date() >= now.date());
    let format = if near {
        "%a %-H:%M"
    } else if then.year() == now.year() {
        "%a %-d %b %-H:%M"
    } else {
        "%a %-d %b %Y %-H:%M"
    };
    then.strftime(format).to_string()
}

/// The menu's entries as of now.
#[must_use]
pub fn presets(now_ms: i64, zone: &TimeZone) -> Vec<SnoozePresetView> {
    SnoozePreset::ALL
        .iter()
        .map(|&preset| SnoozePresetView {
            preset,
            label: preset.label().to_owned(),
            time_label: wake_time(preset, now_ms, zone)
                .map(|ms| day_time(ms, now_ms, zone))
                .unwrap_or_default(),
        })
        .collect()
}

/// Whether a chat sits in Snoozed.
pub(crate) fn is_snoozed(chat: &Chat) -> bool {
    chat.snoozed_at.is_some() && chat.archived_at.is_none()
}

/// What a row says about a snooze: "Snoozed until Mon 9:00", "Snoozed", or "Snooze over" on a
/// thread its wake time brought back, until it is read or a turn runs. `None` for any other.
pub(crate) fn caption(chat: &Chat, now_ms: i64, zone: &TimeZone) -> Option<String> {
    if is_snoozed(chat) {
        return Some(match chat.snoozed_until {
            Some(until) => format!("Snoozed until {}", day_time(until.0, now_ms, zone)),
            None => "Snoozed".to_owned(),
        });
    }
    let over = chat.unread
        && chat.archived_at.is_none()
        && chat.settled_at.is_none()
        && chat.woke_at.is_some_and(|woke| woke >= chat.updated_at);
    over.then(|| "Snooze over".to_owned())
}

/// The bar of an open snoozed thread; `None` for any other.
pub(crate) fn bar(chat: &Chat, now_ms: i64, zone: &TimeZone) -> Option<SnoozedBarView> {
    is_snoozed(chat).then(|| SnoozedBarView {
        message: format!(
            "{} · sending a message wakes it",
            caption(chat, now_ms, zone).unwrap_or_default()
        ),
        action_label: "Wake".to_owned(),
    })
}

/// What the open dialog snoozes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Chat(ChatId),
    /// The threads picked in the list.
    Picked,
}

/// The open dialog's own state.
#[derive(Clone, Debug)]
pub(crate) struct Dialog {
    pub(crate) target: Target,
    title: String,
    picking: bool,
    pub(crate) date: String,
    pub(crate) time: String,
}

impl Dialog {
    /// The dialog for `target`, its fields on tomorrow at 9:00.
    pub(crate) fn new(
        target: Target,
        title: String,
        picking: bool,
        now_ms: i64,
        zone: &TimeZone,
    ) -> Self {
        let start = wake_time(SnoozePreset::Tomorrow, now_ms, zone).and_then(|ms| local(ms, zone));
        Self {
            target,
            title,
            picking,
            date: start
                .as_ref()
                .map(|at| at.strftime("%Y-%m-%d").to_string())
                .unwrap_or_default(),
            time: start
                .map(|at| at.strftime("%H:%M").to_string())
                .unwrap_or_default(),
        }
    }

    pub(crate) fn pick_time(&mut self) {
        self.picking = true;
    }

    /// The time the fields hold, or why it cannot be used (empty while a field is not filled in).
    pub(crate) fn until(&self, now_ms: i64, zone: &TimeZone) -> Result<i64, String> {
        let (Ok(date), Ok(time)) = (self.date.parse::<Date>(), self.time.parse::<Time>()) else {
            return Err(String::new());
        };
        match at(date, time, zone) {
            Some(ms) if ms > now_ms => Ok(ms),
            Some(_) => Err("Pick a time in the future".to_owned()),
            None => Err("That date is out of range".to_owned()),
        }
    }

    pub(crate) fn view(&self, now_ms: i64, zone: &TimeZone) -> SnoozeDialogView {
        let picker = self.picking.then(|| {
            let until = self.until(now_ms, zone);
            SnoozePickerView {
                date: self.date.clone(),
                time: self.time.clone(),
                min_date: local(now_ms, zone)
                    .map(|now| now.date().to_string())
                    .unwrap_or_default(),
                can_save: until.is_ok(),
                result_label: until
                    .as_ref()
                    .ok()
                    .map(|ms| format!("Wakes {}", day_time(*ms, now_ms, zone))),
                error: until.err().filter(|error| !error.is_empty()),
                save_label: "Snooze".to_owned(),
            }
        });
        SnoozeDialogView {
            title: self.title.clone(),
            chat_id: match self.target {
                Target::Chat(id) => Some(id.to_string()),
                Target::Picked => None,
            },
            presets: presets(now_ms, zone),
            picker,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tz(name: &str) -> TimeZone {
        TimeZone::get(name).expect("a known zone")
    }

    fn ms(text: &str) -> i64 {
        text.parse::<Timestamp>()
            .expect("a timestamp")
            .as_millisecond()
    }

    #[test]
    fn the_hour_presets_are_elapsed_time() {
        let (now, zone) = (ms("2026-12-20T10:15:00Z"), tz("Europe/London"));
        assert_eq!(
            wake_time(SnoozePreset::InOneHour, now, &zone),
            Some(ms("2026-12-20T11:15:00Z"))
        );
        assert_eq!(
            wake_time(SnoozePreset::InThreeHours, now, &zone),
            Some(ms("2026-12-20T13:15:00Z"))
        );
        assert_eq!(wake_time(SnoozePreset::PickTime, now, &zone), None);
        assert_eq!(wake_time(SnoozePreset::UntilWoken, now, &zone), None);
    }

    #[test]
    fn tomorrow_is_nine_by_the_clock_across_both_daylight_saving_changes() {
        let zone = tz("Europe/London");
        // Clocks go forward on 29 March 2026: the evening before is UTC+0, the morning UTC+1.
        assert_eq!(
            wake_time(SnoozePreset::Tomorrow, ms("2026-03-28T20:00:00Z"), &zone),
            Some(ms("2026-03-29T08:00:00Z"))
        );
        // They go back on 25 October: from UTC+1 to UTC+0.
        assert_eq!(
            wake_time(SnoozePreset::Tomorrow, ms("2026-10-24T20:00:00Z"), &zone),
            Some(ms("2026-10-25T09:00:00Z"))
        );
    }

    #[test]
    fn tomorrow_is_the_devices_tomorrow() {
        // 23:30 UTC on the 20th is already the 21st in Tokyo, so tomorrow there is the 22nd.
        assert_eq!(
            wake_time(
                SnoozePreset::Tomorrow,
                ms("2026-12-20T23:30:00Z"),
                &tz("Asia/Tokyo")
            ),
            Some(ms("2026-12-22T00:00:00Z"))
        );
    }

    #[test]
    fn next_monday_is_a_week_away_on_a_monday_and_tomorrow_on_a_sunday() {
        let zone = tz("Europe/London");
        let next = |now| wake_time(SnoozePreset::NextMonday, ms(now), &zone);
        let week_later = Some(ms("2026-12-28T09:00:00Z"));
        // 21 December 2026 is a Monday: before and after 9:00 alike.
        assert_eq!(next("2026-12-21T07:00:00Z"), week_later);
        assert_eq!(next("2026-12-21T12:00:00Z"), week_later);
        assert_eq!(
            next("2026-12-20T12:00:00Z"),
            Some(ms("2026-12-21T09:00:00Z"))
        );
        // The Monday after the clocks went forward.
        assert_eq!(
            next("2026-03-27T12:00:00Z"),
            Some(ms("2026-03-30T08:00:00Z"))
        );
    }

    #[test]
    fn a_time_reads_as_a_day_with_its_date_once_the_day_alone_is_not_enough() {
        let (now, zone) = (ms("2026-12-21T12:00:00Z"), tz("Europe/London"));
        let read = |at| day_time(ms(at), now, &zone);
        assert_eq!(read("2026-12-22T09:00:00Z"), "Tue 9:00");
        assert_eq!(read("2026-12-28T09:00:00Z"), "Mon 28 Dec 9:00");
        assert_eq!(read("2027-01-04T14:05:00Z"), "Mon 4 Jan 2027 14:05");
        let labels: Vec<String> = presets(now, &zone)
            .into_iter()
            .map(|entry| entry.time_label)
            .collect();
        assert_eq!(
            labels,
            [
                "Mon 13:00",
                "Mon 15:00",
                "Tue 9:00",
                "Mon 28 Dec 9:00",
                "",
                ""
            ]
        );
    }

    #[test]
    fn the_picker_starts_on_tomorrow_and_refuses_a_past_time() {
        let (now, zone) = (ms("2026-12-20T10:00:00Z"), tz("Europe/London"));
        let mut dialog = Dialog::new(Target::Picked, "Snooze".to_owned(), true, now, &zone);
        let picker = |dialog: &Dialog| dialog.view(now, &zone).picker.expect("the fields");
        let view = picker(&dialog);
        assert_eq!((&*view.date, &*view.time), ("2026-12-21", "09:00"));
        assert_eq!(view.min_date, "2026-12-20");
        assert_eq!(view.result_label.as_deref(), Some("Wakes Mon 9:00"));
        assert!(view.can_save && view.error.is_none());

        dialog.date = "2026-12-20".to_owned();
        let view = picker(&dialog);
        assert_eq!(view.error.as_deref(), Some("Pick a time in the future"));
        assert!(!view.can_save && view.result_label.is_none());

        dialog.date = String::new();
        let view = picker(&dialog);
        assert!(!view.can_save && view.error.is_none(), "not filled in yet");
    }

    #[test]
    fn an_unknown_zone_falls_back_to_the_offset() {
        let zone = zone("Not/AZone", 2 * 3600);
        assert_eq!(
            wake_time(SnoozePreset::Tomorrow, ms("2026-12-20T12:00:00Z"), &zone),
            Some(ms("2026-12-21T07:00:00Z"))
        );
    }
}
