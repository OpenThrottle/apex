//! Host health notices (OT plan 01a2a1c2): what `otd` warns about its machine, as a toast with
//! its way out, an OS notification while the window is elsewhere, the status item's line, and the
//! question before the heaviest agent is stopped.

use std::collections::BTreeSet;

use ot_client::{HostNotice, HostNoticeKind, HostNoticeRun};

use crate::app::Intent;
use crate::effect::Effect;
use crate::scheduled_worktrees::format_bytes;
use crate::settings::SettingsPage;
use crate::toasts::{Toast, ToastAction, ToastLink};

/// The question asked before an agent run is stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostStopConfirmView {
    pub title: String,
    pub body: String,
}

/// The key of a kind's toast: a new notice replaces the old one, and a cleared one is taken down.
pub(crate) const fn toast_key(kind: HostNoticeKind) -> &'static str {
    match kind {
        HostNoticeKind::Memory => "host-memory",
        HostNoticeKind::Disk => "host-disk",
        HostNoticeKind::Load => "host-load",
    }
}

#[derive(Debug, Default)]
pub(crate) struct HostNotices {
    notices: Vec<HostNotice>,
    /// The notices already shown, so a reconnect does not show them again.
    shown: BTreeSet<String>,
    confirm: Option<HostNoticeRun>,
}

impl HostNotices {
    /// The daemon's list changed: toasts and notifications for what is new, and the keys of the
    /// toasts whose notice ended.
    pub(crate) fn changed(&mut self, notices: Vec<HostNotice>) -> (Vec<Effect>, Vec<&'static str>) {
        let ended = self
            .notices
            .iter()
            .filter(|old| !notices.iter().any(|new| new.kind == old.kind))
            .map(|old| toast_key(old.kind))
            .collect();
        let mut effects = Vec::new();
        for notice in &notices {
            if !self.shown.insert(notice.id.clone()) {
                continue;
            }
            let body = notice.run.as_ref().map_or_else(
                || notice.text.clone(),
                |run| {
                    format!(
                        "{} {} is using {}.",
                        notice.text,
                        run.name,
                        format_bytes(run.memory_bytes)
                    )
                },
            );
            effects.push(Effect::Toast(toast(notice, &body)));
            effects.push(Effect::NotifyHost {
                id: format!("host-{}", notice.id),
                title: notice.title.clone(),
                body,
            });
        }
        self.notices = notices;
        (effects, ended)
    }

    /// The worst notice's title, for the status item.
    pub(crate) fn warning(&self) -> Option<String> {
        self.notices
            .iter()
            .min_by_key(|notice| notice.kind)
            .map(|notice| notice.title.clone())
    }

    /// Ask before stopping the run `pid`, as the memory notice names it.
    pub(crate) fn ask_stop(&mut self, pid: u32) {
        self.confirm = self
            .notices
            .iter()
            .filter_map(|notice| notice.run.as_ref())
            .find(|run| run.pid == pid)
            .cloned();
    }

    pub(crate) fn cancel_stop(&mut self) {
        self.confirm = None;
    }

    pub(crate) fn confirm_stop(&mut self) -> Vec<Effect> {
        self.confirm
            .take()
            .map(|run| Effect::StopHostRun {
                pid: run.pid,
                name: run.name,
            })
            .into_iter()
            .collect()
    }

    pub(crate) fn confirm_view(&self) -> Option<HostStopConfirmView> {
        self.confirm.as_ref().map(|run| HostStopConfirmView {
            title: format!("Stop {}?", run.name),
            body: format!(
                "It is using {} of memory. Its agent and every process it started are stopped, \
                 and what it has written so far is kept.",
                format_bytes(run.memory_bytes)
            ),
        })
    }
}

fn toast(notice: &HostNotice, body: &str) -> Toast {
    let toast = Toast::warning(notice.title.clone())
        .with_body(body)
        .with_key(toast_key(notice.kind))
        .with_duration(ot_toast::ToastDuration::Sticky);
    match notice.kind {
        HostNoticeKind::Memory => match &notice.run {
            Some(run) => toast.with_action(
                "Stop heaviest…",
                ToastAction::Send(Box::new(Intent::AskStopHeaviest { pid: run.pid })),
                // Saying no to the question leaves the notice up.
                false,
            ),
            None => toast,
        },
        HostNoticeKind::Disk => toast
            .with_action(
                "Reclaim",
                ToastAction::Send(Box::new(Intent::ReclaimFromNotice)),
                true,
            )
            .with_link("Open Storage", ToastLink::Settings(SettingsPage::Storage)),
        HostNoticeKind::Load => toast,
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;

    use super::*;

    fn notice(kind: HostNoticeKind, id: &str, run: Option<HostNoticeRun>) -> HostNotice {
        HostNotice {
            id: id.to_owned(),
            kind,
            title: format!("{kind:?}"),
            text: "Text.".to_owned(),
            raised_at: UnixMillis(0),
            run,
        }
    }

    #[test]
    fn a_new_notice_is_shown_once_and_an_ended_one_is_taken_down() {
        let mut model = HostNotices::default();
        let disk = notice(HostNoticeKind::Disk, "disk-1", None);
        let (effects, ended) = model.changed(vec![disk.clone()]);
        assert_eq!(effects.len(), 2);
        assert!(ended.is_empty());
        let Effect::Toast(toast) = &effects[0] else {
            panic!("a toast first");
        };
        assert!(toast.0.actions.iter().any(|action| action.action
            == ToastAction::Navigate(ToastLink::Settings(SettingsPage::Storage))));
        assert!(model.changed(vec![disk]).0.is_empty());
        assert_eq!(model.changed(Vec::new()).1, ["host-disk"]);
        assert_eq!(model.warning(), None);
    }

    #[test]
    fn stopping_is_asked_with_the_runs_name_and_memory_first() {
        let mut model = HostNotices::default();
        let run = HostNoticeRun {
            pid: 7,
            name: "Big build".to_owned(),
            memory_bytes: 3 * 1024 * 1024 * 1024,
        };
        model.changed(vec![
            notice(HostNoticeKind::Disk, "disk-1", None),
            notice(HostNoticeKind::Memory, "memory-1", Some(run)),
        ]);
        assert_eq!(model.warning().as_deref(), Some("Memory"));
        assert!(model.confirm_stop().is_empty(), "nothing was asked");
        model.ask_stop(7);
        let view = model.confirm_view().expect("asked");
        assert_eq!(view.title, "Stop Big build?");
        assert!(view.body.contains("3.0 GB"), "{}", view.body);
        assert_eq!(
            model.confirm_stop(),
            [Effect::StopHostRun {
                pid: 7,
                name: "Big build".to_owned()
            }]
        );
        assert_eq!(model.confirm_view(), None);
    }
}
