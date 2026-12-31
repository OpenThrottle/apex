//! Notifications for automation runs (plan 9be2c046): when a run settles, whether to tell the user
//! and in what words.
//!
//! Both shells share these rules and only deliver. app-core decides (this module, driven by
//! [`crate::automations::AutomationsScreen`] as the daemon's automation stream reports a run settling)
//! and emits [`crate::effect::Effect::Notify`]; the shell posts it through its platform
//! (`UNUserNotificationCenter` in the Apple apps) through a [`Notifier`], and sends
//! `Intent::OpenChat` when the user taps one. Nothing is sent to the daemon: the setting is this
//! device's, kept in a small file in the cache folder (like the composer's), so a phone and a Mac
//! can differ.
//!
//! The rules:
//!
//! - A run that **failed** (including a timeout), was **interrupted**, or hit a **usage limit that
//!   was not resumed** (it was held: `held_reason`) notifies. A usage-limited run the daemon
//!   resumes by itself does not: the resume run's own outcome notifies instead.
//! - A run that **completed** notifies only when the automation opted in (`notifyOnSuccess`) or the
//!   user chose "every run" here.
//! - A **question** a command's script asks (`ot ask`) notifies when it is asked: nothing goes on
//!   until somebody answers. One already open when the client first loads the list does not; one
//!   asked while it was disconnected does.
//! - Cancelled and skipped runs never notify: the user cancelled them, or the scheduler chose not
//!   to run them.
//! - A run that had settled before the client started watching never notifies (no flood at
//!   launch or after a reconnect), and a run notifies once each
//!   time it ends (one that is resumed can end again).

use std::io;
use std::path::Path;

use ot_client::domain::{Automation, AutomationRun, AutomationRunStatus, ChatId, CommandQuestion};

use serde::{Deserialize, Serialize};

use crate::automations::run_warning;

/// The file's name inside the cache directory.
pub const FILE: &str = "notify-prefs.json";

/// Bump when the stored shape changes: an older file is ignored.
pub const VERSION: u32 = 1;

/// The longest body, in characters: a notification shows two or three lines.
const MAX_BODY_CHARS: usize = 140;

/// Which settled runs notify.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotifyScope {
    /// Failures, and successes of automations that asked for them.
    #[default]
    Failures,
    /// Every run that completes too.
    EveryRun,
}

/// The notification setting: on by default, for failures only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyPrefs {
    pub version: u32,
    pub enabled: bool,
    pub scope: NotifyScope,
}

impl Default for NotifyPrefs {
    fn default() -> Self {
        Self {
            version: VERSION,
            enabled: true,
            scope: NotifyScope::Failures,
        }
    }
}

/// What a notification says and where a tap goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// The run's, or the question's, so a platform can replace a notification it already shows for it.
    pub id: String,
    pub title: String,
    pub body: String,
    /// The run's chat; none once it was hard-deleted.
    pub chat_id: Option<ChatId>,
    /// How bad the news is: the tone of the in-app toast that accompanies it.
    pub tone: NoticeTone,
}

/// How a [`Notice`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    /// The run completed.
    Success,
    /// It completed but was blocked, hit a usage limit it was not resumed from, or asks something.
    Warning,
    /// It failed or was interrupted.
    Failure,
}

/// What a shell posts: [`Notice`] with plain-string ids, the way the UIs carry them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Stable per run or question: posting twice replaces rather than stacks.
    pub id: String,
    pub title: String,
    pub body: String,
    /// The chat to open when the notification is tapped: send `Intent::OpenChat` with it.
    pub chat_id: Option<String>,
}

impl From<&Notice> for Notification {
    fn from(notice: &Notice) -> Self {
        Self {
            id: notice.id.clone(),
            title: notice.title.clone(),
            body: notice.body.clone(),
            chat_id: notice.chat_id.map(|id| id.to_string()),
        }
    }
}

/// Posts notifications for the app. Implemented by a platform (Swift over UniFFI); with none the
/// driver logs them ([`LogNotifier`]).
///
/// Every call must return quickly: the platform does its work on its own threads.
pub trait Notifier: Send + Sync + 'static {
    /// Show `notification`. The first call may have to ask the user's permission first.
    fn notify(&self, notification: Notification);
    /// The user turned notifications on: ask the platform's permission now if it has not been
    /// asked yet, so the prompt comes with the switch rather than with the first failure.
    fn prepare(&self);
    /// Whether a window of the app has the focus, so a toast is enough. A platform that cannot
    /// tell says no, and the notification is posted.
    fn app_is_focused(&self) -> bool {
        false
    }
}

/// The notifier a shell without a platform delivery gets: it writes the notification to the log
/// (`ot::notify`). The Dioxus app uses it, as no maintained notification crate is in the
/// dependency graph; the rules are the same as the SwiftUI app's.
#[derive(Clone, Copy, Debug, Default)]
pub struct LogNotifier;

impl Notifier for LogNotifier {
    fn notify(&self, notification: Notification) {
        tracing::info!(
            target: "ot::notify",
            id = %notification.id,
            chat = ?notification.chat_id,
            title = %notification.title,
            body = %notification.body,
            "notification (no platform delivery in this shell)"
        );
    }

    fn prepare(&self) {}
}

/// Whether a run is settled in a way that can be told about now: it is over, and a usage-limited
/// one has been decided (resumed runs are followed by their resume run; held ones carry a reason).
#[must_use]
pub fn is_decided(run: &AutomationRun) -> bool {
    match run.status {
        AutomationRunStatus::Queued
        | AutomationRunStatus::Running
        | AutomationRunStatus::Waiting => false,
        AutomationRunStatus::UsageLimited => run.held_reason.is_some(),
        _ => true,
    }
}

/// The notification for a settled run of `automation`, or `None` when the rules say to stay quiet.
#[must_use]
pub fn notice(prefs: &NotifyPrefs, automation: &Automation, run: &AutomationRun) -> Option<Notice> {
    if !prefs.enabled || !is_decided(run) || run.quiet {
        return None;
    }
    let name = name_of(automation);
    let line = run
        .outcome
        .as_deref()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let (title, body, tone) = match run.status {
        // A run the CLI reported as a success but refused tool calls did not do its work: that
        // is worth knowing whatever the automation's own success setting says.
        AutomationRunStatus::Completed if run_warning(run).is_some() => (
            format!("{name} was blocked"),
            run_warning(run).unwrap_or_default(),
            NoticeTone::Warning,
        ),
        AutomationRunStatus::Completed => {
            let wanted = prefs.scope == NotifyScope::EveryRun || automation.draft.notify_on_success;
            if !wanted {
                return None;
            }
            (
                format!("{name} finished"),
                line.unwrap_or("The run completed.").to_owned(),
                NoticeTone::Success,
            )
        }
        AutomationRunStatus::Failed => (
            format!("{name} failed"),
            line.unwrap_or("The run failed.").to_owned(),
            NoticeTone::Failure,
        ),
        AutomationRunStatus::Interrupted => (
            format!("{name} was interrupted"),
            line.unwrap_or("The daemon stopped while it was running.")
                .to_owned(),
            NoticeTone::Failure,
        ),
        AutomationRunStatus::UsageLimited => (
            format!("{name} hit a usage limit"),
            run.held_reason
                .as_deref()
                .or(line)
                .unwrap_or("It was not resumed.")
                .to_owned(),
            NoticeTone::Warning,
        ),
        AutomationRunStatus::Cancelled
        | AutomationRunStatus::Skipped
        | AutomationRunStatus::Queued
        | AutomationRunStatus::Running
        | AutomationRunStatus::Waiting => return None,
    };
    Some(Notice {
        id: run.id.to_string(),
        title,
        body: shorten(&body),
        chat_id: run.chat_id,
        tone,
    })
}

/// The notification for a question a run of `automation` asks, or `None` when notifications are off.
#[must_use]
pub fn question_notice(
    prefs: &NotifyPrefs,
    automation: &Automation,
    asked: &CommandQuestion,
) -> Option<Notice> {
    let question = &asked.question;
    prefs.enabled.then(|| Notice {
        // Not its name, which may hold anything.
        id: format!("{}-question-{}", question.run_id, asked.asked_at.0),
        title: format!("{} needs an answer", name_of(automation)),
        body: shorten(&format!(
            "{} ({})",
            question.title,
            question.choices.join(" / ")
        )),
        chat_id: None,
        tone: NoticeTone::Warning,
    })
}

fn name_of(automation: &Automation) -> &str {
    match automation.draft.name.trim() {
        "" => "Automation run",
        name => name,
    }
}

/// `text` on one line, cut at [`MAX_BODY_CHARS`] with an ellipsis.
fn shorten(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= MAX_BODY_CHARS {
        return one_line;
    }
    let mut cut: String = one_line.chars().take(MAX_BODY_CHARS - 1).collect();
    cut.push('…');
    cut
}

/// Read the setting in `dir`. A missing, unreadable or older-version file is the default.
#[must_use]
pub fn load(dir: &Path) -> NotifyPrefs {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<NotifyPrefs>(&bytes).ok())
        .filter(|prefs| prefs.version == VERSION)
        .unwrap_or_default()
}

/// Write the setting to `dir` (created if missing), atomically.
pub fn save(dir: &Path, prefs: &NotifyPrefs) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&temp, serde_json::to_vec(prefs).map_err(io::Error::other)?)?;
    std::fs::rename(&temp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use ot_client::domain::AutomationId;

    use super::*;
    use crate::automations::tests::{NOW, item};

    fn automation(name: &str, notify_on_success: bool) -> Automation {
        let mut automation = item(name, NOW, true).automation;
        automation.draft.notify_on_success = notify_on_success;
        automation
    }

    fn run(status: AutomationRunStatus) -> AutomationRun {
        crate::automations::tests::run(AutomationId::new_v7(), status, None)
    }

    fn every_run() -> NotifyPrefs {
        NotifyPrefs {
            scope: NotifyScope::EveryRun,
            ..NotifyPrefs::default()
        }
    }

    #[test]
    fn a_quiet_run_sends_nothing_even_with_every_run() {
        let mut quiet = run(AutomationRunStatus::Completed);
        quiet.quiet = true;
        let mut loud = automation("Nightly", true);
        loud.draft.notify_on_success = true;
        assert!(notice(&every_run(), &loud, &quiet).is_none());
        assert!(notice(&every_run(), &loud, &run(AutomationRunStatus::Completed)).is_some());
    }

    #[test]
    fn the_default_is_on_for_failures_only() {
        let prefs = NotifyPrefs::default();
        assert!(prefs.enabled);
        assert_eq!(prefs.scope, NotifyScope::Failures);
    }

    #[test]
    fn failures_notify_with_the_outcome_line() {
        let automation = automation("Nightly report", false);
        let mut failed = run(AutomationRunStatus::Failed);
        failed.outcome = Some("timed out after 15 minutes".to_owned());
        let notice = notice(&NotifyPrefs::default(), &automation, &failed).expect("notifies");
        assert_eq!(notice.title, "Nightly report failed");
        assert_eq!(notice.body, "timed out after 15 minutes");
        assert_eq!(notice.chat_id, failed.chat_id);
        assert_eq!(notice.id, failed.id.to_string());
    }

    #[test]
    fn a_failure_without_a_line_still_says_something() {
        let automation = automation("Nightly report", false);
        let notice = notice(
            &NotifyPrefs::default(),
            &automation,
            &run(AutomationRunStatus::Failed),
        )
        .expect("notifies");
        assert_eq!(notice.body, "The run failed.");
        let interrupted = super::notice(
            &NotifyPrefs::default(),
            &automation,
            &run(AutomationRunStatus::Interrupted),
        )
        .expect("notifies");
        assert_eq!(interrupted.title, "Nightly report was interrupted");
    }

    #[test]
    fn success_notifies_only_when_the_automation_or_the_setting_asks() {
        let quiet = automation("Nightly report", false);
        let loud = automation("Nightly report", true);
        let done = run(AutomationRunStatus::Completed);
        assert_eq!(notice(&NotifyPrefs::default(), &quiet, &done), None);
        let opted_in =
            notice(&NotifyPrefs::default(), &loud, &done).expect("per-automation opt-in");
        assert_eq!(opted_in.title, "Nightly report finished");
        assert_eq!(opted_in.body, "The run completed.");
        assert!(notice(&every_run(), &quiet, &done).is_some());
    }

    #[test]
    fn a_blocked_success_notifies_whatever_the_success_setting_says() {
        let quiet = automation("Nightly report", false);
        let mut done = run(AutomationRunStatus::Completed);
        done.permission_denials = 2;
        let notice = notice(&NotifyPrefs::default(), &quiet, &done).expect("blocked runs notify");
        assert_eq!(notice.title, "Nightly report was blocked");
        assert!(notice.body.contains("2 tool calls"), "{}", notice.body);
        // Notifications off in Settings still silences it.
        let off = NotifyPrefs {
            enabled: false,
            ..NotifyPrefs::default()
        };
        assert_eq!(super::notice(&off, &quiet, &done), None);
    }

    #[test]
    fn a_usage_limit_notifies_only_when_it_was_held() {
        let automation = automation("Nightly report", false);
        let mut limited = run(AutomationRunStatus::UsageLimited);
        // Undecided, or resumed by the daemon: stay quiet.
        assert_eq!(notice(&NotifyPrefs::default(), &automation, &limited), None);
        limited.held_reason = Some("the reset is more than a day away".to_owned());
        let notice = notice(&NotifyPrefs::default(), &automation, &limited).expect("held");
        assert_eq!(notice.title, "Nightly report hit a usage limit");
        assert_eq!(notice.body, "the reset is more than a day away");
    }

    #[test]
    fn cancelled_skipped_and_open_runs_never_notify() {
        let automation = automation("Nightly report", true);
        for status in [
            AutomationRunStatus::Cancelled,
            AutomationRunStatus::Skipped,
            AutomationRunStatus::Queued,
            AutomationRunStatus::Running,
        ] {
            assert_eq!(notice(&every_run(), &automation, &run(status)), None);
        }
    }

    #[test]
    fn nothing_notifies_while_the_setting_is_off() {
        let automation = automation("Nightly report", true);
        let off = NotifyPrefs {
            enabled: false,
            ..every_run()
        };
        assert_eq!(
            notice(&off, &automation, &run(AutomationRunStatus::Failed)),
            None
        );
    }

    #[test]
    fn a_long_outcome_is_cut_to_one_short_line() {
        let automation = automation("Nightly report", false);
        let mut failed = run(AutomationRunStatus::Failed);
        failed.outcome = Some(format!("line one\n{}", "word ".repeat(100)));
        let notice = notice(&NotifyPrefs::default(), &automation, &failed).expect("notifies");
        assert!(!notice.body.contains('\n'));
        assert_eq!(notice.body.chars().count(), MAX_BODY_CHARS);
        assert!(notice.body.ends_with('…'));
    }

    #[test]
    fn the_setting_round_trips_and_an_unknown_version_is_the_default() -> anyhow::Result<()> {
        let dir = std::env::temp_dir().join(format!("ot-notify-{}", uuid::Uuid::now_v7()));
        assert_eq!(load(&dir), NotifyPrefs::default());
        let prefs = NotifyPrefs {
            enabled: false,
            scope: NotifyScope::EveryRun,
            ..NotifyPrefs::default()
        };
        save(&dir, &prefs)?;
        assert_eq!(load(&dir), prefs);
        std::fs::write(
            dir.join(FILE),
            br#"{"version":99,"enabled":false,"scope":"EveryRun"}"#,
        )?;
        assert_eq!(load(&dir), NotifyPrefs::default());
        std::fs::remove_dir_all(&dir)?;
        Ok(())
    }
}
