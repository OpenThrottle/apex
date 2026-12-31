//! The Default branch section of a repository's page (OT plan 01a2bf4f, decision 15): what the last
//! pull of its primary checkout did, whether otd pulls it by itself, and Pull now.
//!
//! Pull now returns at once; the daemon's `repository.changed` event says when it ended, and the
//! page reads the status again as it does for any other change.

use ot_client::domain::{Repository, RepositoryId};
use ot_client::{PullOutcome, RepositoryPullStatus};

use crate::automations::relative_time;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::toasts::Toast;

/// What can happen to the section.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The status, as read or as Pull now answered.
    Loaded { status: RepositoryPullStatus },
    /// Pull now was pressed.
    PullNow,
    /// The daemon refused Pull now, or could not be asked.
    PullFailed { failure: ClientFailure },
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryPullView {
    /// "Default branch".
    pub title: String,
    /// "Updated 4 commits, 10 min ago", "Skipped: local changes".
    pub result: String,
    pub tone: Tone,
    /// When it was, for a result that does not say, and when a failed one is tried again.
    pub note: Option<String>,
    /// "Pulled automatically" or "Automatic pull is off".
    pub automatic_label: String,
    /// "Pull now".
    pub pull_label: String,
    pub can_pull: bool,
    pub disabled_reason: Option<String>,
}

/// The section's model.
#[derive(Debug)]
pub(crate) struct RepositoryPull {
    repository_id: RepositoryId,
    status: Option<RepositoryPullStatus>,
    /// Pull now was pressed and not answered yet.
    asking: bool,
}

impl RepositoryPull {
    pub(crate) const fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            status: None,
            asking: false,
        }
    }

    pub(crate) fn load(&self) -> Effect {
        Effect::LoadRepositoryPull {
            repository_id: self.repository_id,
        }
    }

    pub(crate) fn set_offline(&mut self) {
        self.asking = false;
    }

    pub(crate) fn update(
        &mut self,
        event: Event,
        repository: Option<&Repository>,
        online: bool,
    ) -> Vec<Effect> {
        match event {
            Event::Loaded { status } => {
                if status.repository_id == self.repository_id {
                    self.asking = false;
                    self.status = Some(status);
                }
                Vec::new()
            }
            Event::PullNow => {
                if self.block(repository, online).is_some() {
                    return Vec::new();
                }
                self.asking = true;
                vec![Effect::PullRepositoryNow {
                    repository_id: self.repository_id,
                }]
            }
            Event::PullFailed { failure } => {
                self.asking = false;
                Toast::action_failed("Could not pull the default branch", &failure)
            }
        }
    }

    fn running(&self) -> bool {
        self.asking || self.status.as_ref().is_some_and(|status| status.running)
    }

    /// Why Pull now does nothing, if it does.
    fn block(&self, repository: Option<&Repository>, online: bool) -> Option<String> {
        if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.running() {
            Some("Pulling\u{2026}".to_owned())
        } else if repository.is_some_and(|r| r.archived_at.is_some()) {
            Some("An archived repository is not pulled".to_owned())
        } else {
            None
        }
    }

    /// `None` until the status arrived: an older daemon has none.
    pub(crate) fn view(
        &self,
        repository: Option<&Repository>,
        online: bool,
        now: i64,
    ) -> Option<RepositoryPullView> {
        let status = self.status.as_ref()?;
        let ago = |at: i64| relative_time(now, at.min(now - 1));
        let (result, tone, note) = match &status.last {
            _ if self.running() => ("Pulling\u{2026}".to_owned(), Tone::Neutral, None),
            None => ("Not pulled yet".to_owned(), Tone::Neutral, None),
            Some(last) => {
                let when = ago(last.at.0);
                let reason = last.reason.as_deref().unwrap_or("no reason given");
                match last.outcome {
                    PullOutcome::Updated => {
                        let noun = if last.commits == 1 {
                            "commit"
                        } else {
                            "commits"
                        };
                        (
                            format!("Updated {} {noun}, {when}", last.commits),
                            Tone::Success,
                            None,
                        )
                    }
                    PullOutcome::UpToDate => {
                        (format!("Up to date, checked {when}"), Tone::Neutral, None)
                    }
                    PullOutcome::Skipped => (
                        format!("Skipped: {reason}"),
                        Tone::Neutral,
                        Some(format!("Checked {when}")),
                    ),
                    PullOutcome::Failed => {
                        let again = status
                            .retry_at
                            .filter(|at| status.automatic && at.0 > now)
                            .map(|at| format!(", trying again {}", relative_time(now, at.0)));
                        (
                            format!("Could not pull: {reason}"),
                            Tone::Warning,
                            Some(format!("Tried {when}{}", again.unwrap_or_default())),
                        )
                    }
                }
            }
        };
        let disabled_reason = self.block(repository, online);
        Some(RepositoryPullView {
            title: "Default branch".to_owned(),
            result,
            tone,
            note,
            automatic_label: if status.automatic {
                "Pulled automatically"
            } else {
                "Automatic pull is off"
            }
            .to_owned(),
            pull_label: "Pull now".to_owned(),
            can_pull: disabled_reason.is_none(),
            disabled_reason,
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::PullResult;
    use ot_client::domain::UnixMillis;

    use super::*;
    use crate::client::FailureKind;

    const NOW: i64 = 100 * 60 * 60 * 1000;
    const MINUTE: i64 = 60 * 1000;

    fn status(id: RepositoryId, last: Option<(PullOutcome, u32, &str)>) -> RepositoryPullStatus {
        RepositoryPullStatus {
            repository_id: id,
            automatic: true,
            running: false,
            last: last.map(|(outcome, commits, reason)| PullResult {
                outcome,
                commits,
                reason: (!reason.is_empty()).then(|| reason.to_owned()),
                at: UnixMillis(NOW - 10 * MINUTE),
            }),
            retry_at: Some(UnixMillis(NOW + 20 * MINUTE)),
        }
    }

    fn shown(last: Option<(PullOutcome, u32, &str)>) -> RepositoryPullView {
        let id = RepositoryId::new_v7();
        let mut pull = RepositoryPull::new(id);
        assert!(
            pull.view(None, true, NOW).is_none(),
            "nothing before it loads"
        );
        let status = status(id, last);
        assert!(pull.update(Event::Loaded { status }, None, true).is_empty());
        pull.view(None, true, NOW).expect("loaded")
    }

    #[test]
    fn the_last_result_reads_as_a_sentence() {
        assert_eq!(shown(None).result, "Not pulled yet");
        assert_eq!(
            shown(Some((PullOutcome::Updated, 4, ""))).result,
            "Updated 4 commits, 10 min ago"
        );
        assert_eq!(
            shown(Some((PullOutcome::Updated, 1, ""))).result,
            "Updated 1 commit, 10 min ago"
        );
        assert_eq!(
            shown(Some((PullOutcome::UpToDate, 0, ""))).result,
            "Up to date, checked 10 min ago"
        );
        let skipped = shown(Some((PullOutcome::Skipped, 0, "local changes")));
        assert_eq!(skipped.result, "Skipped: local changes");
        assert_eq!(skipped.note.as_deref(), Some("Checked 10 min ago"));
        let failed = shown(Some((PullOutcome::Failed, 0, "no answer")));
        assert_eq!(failed.result, "Could not pull: no answer");
        assert_eq!(
            failed.note.as_deref(),
            Some("Tried 10 min ago, trying again in 20 min")
        );
        assert_eq!(failed.tone, Tone::Warning);
    }

    #[test]
    fn pull_now_asks_once_and_waits_for_the_result() {
        let id = RepositoryId::new_v7();
        let mut pull = RepositoryPull::new(id);
        let loaded = |running| Event::Loaded {
            status: RepositoryPullStatus {
                running,
                ..status(id, None)
            },
        };
        pull.update(loaded(false), None, true);
        assert!(
            pull.update(Event::PullNow, None, false).is_empty(),
            "offline"
        );
        assert_eq!(
            pull.update(Event::PullNow, None, true),
            [Effect::PullRepositoryNow { repository_id: id }]
        );
        assert!(pull.update(Event::PullNow, None, true).is_empty());
        pull.update(loaded(true), None, true);
        let view = pull.view(None, true, NOW).expect("loaded");
        assert_eq!(
            (view.result.as_str(), view.can_pull),
            ("Pulling\u{2026}", false)
        );
        pull.update(loaded(false), None, true);
        assert!(pull.view(None, true, NOW).expect("loaded").can_pull);

        pull.update(Event::PullNow, None, true);
        let failure = ClientFailure::new(FailureKind::Forbidden, "no");
        assert_eq!(
            pull.update(Event::PullFailed { failure }, None, true).len(),
            1
        );
        assert!(pull.view(None, true, NOW).expect("loaded").can_pull);
    }
}
