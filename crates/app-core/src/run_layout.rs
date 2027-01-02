//! The run screen's layout decisions (plan on the plans UX round): the toolbar (breadcrumb, the
//! status button with the run's facts behind it, Copy output, Open worktree, and a primary Resume or
//! Cancel by the run's state) and the stalled task's notice. Pure functions, so the screen only gathers the inputs and both UIs
//! draw the result.

use ot_client::domain::{PlanRun, RunMcpServer, RunStatus, UnixMillis};

use crate::automations::relative_time;
use crate::common::Tone;
use crate::plan_layout::primary_label;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarLinkView, ToolbarStatusDetailsView, ToolbarStatusView,
};
use crate::run_output::BlockNoticeView;
use crate::{Intent, Tab};

/// A heartbeat older than this on a live run reads as a warning.
const HEARTBEAT_WARN_MS: i64 = 60_000;

/// How many characters of a branch's end stay visible when its middle is cut: enough for the last
/// word and the id a loop's branch ends in.
const BRANCH_TAIL: usize = 16;

/// A value a button copies, split so that a narrow one is cut in its middle: `head` may be
/// shortened with an ellipsis, `tail` is always drawn whole. Together they are the text copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyFactView {
    pub head: String,
    pub tail: String,
    /// `Intent::CopyText` with the whole text.
    pub intent: Intent,
}

/// One fact about a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactView {
    pub label: String,
    pub value: String,
    /// More about the value, for a hint.
    pub detail: Option<String>,
    /// Drawn as muted text: a fact that is not there yet.
    pub muted: bool,
    /// Drawn in this tone when not neutral (a warning heartbeat).
    pub tone: Tone,
    /// Drawn in the monospace face (a branch).
    pub mono: bool,
    /// A link the value opens, when it has one.
    pub url: Option<String>,
    /// The value is a button that copies it (a branch).
    pub copy: Option<CopyFactView>,
}

impl FactView {
    fn new(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_owned(),
            value: value.into(),
            detail: None,
            muted: false,
            tone: Tone::Neutral,
            mono: false,
            url: None,
            copy: None,
        }
    }
}

/// `name` as its head and its tail, which together are `name`. The tail starts at a separator when
/// one leaves it at least half of its length, so a word is not cut.
fn split_branch(name: &str) -> (&str, &str) {
    let count = name.chars().count();
    let most = BRANCH_TAIL.min(count / 2);
    let from = count - most;
    let separator = name
        .chars()
        .enumerate()
        .skip(from)
        .take(most / 2 + 1)
        .find(|(_, c)| matches!(c, '-' | '/' | '_' | '.'))
        .map_or(from, |(n, _)| n);
    let at = name
        .char_indices()
        .nth(separator)
        .map_or(name.len(), |(at, _)| at);
    name.split_at(at)
}

/// "12s ago", "3 min ago", "2 h ago": a heartbeat's age. A clock behind the daemon's reads
/// "just now".
#[must_use]
pub fn heartbeat_age(now: i64, at: i64) -> String {
    let secs = now.saturating_sub(at).max(0) / 1000;
    if secs < 60 {
        format!("{secs}s ago")
    } else {
        relative_time(now, at)
    }
}

/// The heartbeat fact: its age, warned when a running run has gone quiet or lost contact, or its
/// heartbeat has never come. A queued run has nothing beating yet, so it is not warned about.
#[must_use]
pub fn heartbeat_fact(run: &PlanRun, now: i64) -> FactView {
    let live = run.status == RunStatus::InProgress;
    let mut fact = FactView::new("Heartbeat", "");
    match run.last_heartbeat_at {
        Some(UnixMillis(at)) => {
            fact.value = heartbeat_age(now, at);
            if run.status == RunStatus::Stale
                || (live && now.saturating_sub(at) > HEARTBEAT_WARN_MS)
            {
                fact.tone = Tone::Warning;
            }
        }
        None => {
            "None recorded".clone_into(&mut fact.value);
            if live || run.status == RunStatus::Stale {
                fact.tone = Tone::Warning;
            }
        }
    }
    fact
}

/// The facts of `run`: progress, agent and model, branch, pull request and heartbeat. `progress` is
/// "2 of 9 tasks".
#[must_use]
pub fn facts(progress: &str, run: Option<&PlanRun>, now: i64) -> Vec<FactView> {
    let mut out = vec![FactView::new("Progress", progress)];
    let Some(run) = run else {
        return out;
    };
    out.push(FactView::new("Agent", {
        let mut parts = vec![run.driver.clone()];
        parts.extend(run.model_label());
        parts.join(" · ")
    }));

    out.push(match &run.branch {
        Some(branch) => {
            let mut fact = FactView::new("Branch", branch.clone());
            fact.mono = true;
            let (head, tail) = split_branch(branch);
            fact.copy = Some(CopyFactView {
                head: head.to_owned(),
                tail: tail.to_owned(),
                intent: Intent::CopyText {
                    text: branch.clone(),
                    label: "branch name".to_owned(),
                },
            });
            fact
        }
        None => muted("Branch", "Not recorded"),
    });

    out.push(match (&run.pr_url, run.pr_number) {
        (Some(url), number) => {
            let mut fact = FactView::new(
                "Pull request",
                number.map_or_else(|| "Open pull request".to_owned(), |n| format!("#{n}")),
            );
            fact.url = Some(url.clone());
            fact
        }
        (None, Some(n)) => FactView::new("Pull request", format!("#{n}")),
        (None, None) => muted("Pull request", "Not opened yet"),
    });

    out.push(heartbeat_fact(run, now));
    out
}

/// The button's words when a running run's heartbeat is late or never came: "No heartbeat for
/// 3 min". `None` while it beats.
fn heartbeat_warning(run: &PlanRun, now: i64) -> Option<String> {
    if run.status != RunStatus::InProgress || heartbeat_fact(run, now).tone != Tone::Warning {
        return None;
    }
    Some(run.last_heartbeat_at.map_or_else(
        || "No heartbeat".to_owned(),
        |UnixMillis(at)| {
            let age = heartbeat_age(now, at);
            format!("No heartbeat for {}", age.trim_end_matches(" ago"))
        },
    ))
}

/// What the status button needs from the screen.
#[derive(Clone, Debug)]
pub struct StatusInput<'a> {
    /// The run's status in words ("Running"), and its tone.
    pub label: &'a str,
    pub tone: Tone,
    pub run: Option<&'a PlanRun>,
    /// The daemon answers. While it does not, the age of the last heartbeat seen says nothing about
    /// the run, so the button keeps the run's last known status.
    pub online: bool,
    pub facts: Vec<FactView>,
    pub now: i64,
}

/// The run's status button: its status, or the warning that its heartbeat is late, with the facts
/// behind it and the open pull request beside it.
#[must_use]
pub fn status_button(input: StatusInput<'_>) -> ToolbarStatusView {
    let late = input
        .run
        .filter(|_| input.online)
        .and_then(|run| heartbeat_warning(run, input.now));
    let (label, tone) = late.map_or_else(
        || (input.label.to_owned(), input.tone),
        |late| (late, Tone::Warning),
    );
    let link = input.run.and_then(|run| {
        let url = run.pr_url.clone()?;
        Some(ToolbarLinkView {
            label: run
                .pr_number
                .map_or_else(|| "Pull request".to_owned(), |n| format!("#{n}")),
            name: run.pr_number.map_or_else(
                || "Open pull request".to_owned(),
                |n| format!("Open pull request #{n}"),
            ),
            url,
        })
    });
    ToolbarStatusView {
        label,
        tone,
        details: Some(ToolbarStatusDetailsView {
            title: "Run details".to_owned(),
            facts: input.facts,
            link,
        }),
    }
}

/// Whether `run` had the signed-in browser, and for which sites, from the MCP servers it
/// recorded.
#[must_use]
pub fn browser_fact(run: &PlanRun, servers: &[RunMcpServer]) -> FactView {
    let browser = servers
        .iter()
        .find(|server| server.name == "browser" && server.included && !server.sites.is_empty());
    match browser {
        Some(browser) => {
            let mut fact = FactView::new(
                "Browser",
                format!("{}, signed in", browser.sites.join(", ")),
            );
            fact.detail = Some("Subdomains included".to_owned());
            fact
        }
        // A live run records its servers as it starts.
        None if servers.is_empty() && !run.status.is_settled() => muted("Browser", "Not recorded"),
        None => muted("Browser", "Not given to this run"),
    }
}

fn muted(label: &str, value: &str) -> FactView {
    let mut fact = FactView::new(label, value);
    fact.muted = true;
    fact
}

/// What the toolbar needs from the screen.
#[derive(Clone, Debug)]
pub struct ToolbarInput<'a> {
    /// The status button ([`status_button`]).
    pub status: ToolbarStatusView,
    pub plan_title: &'a str,
    /// A run has not settled: the primary action is Cancel run.
    pub live_run: bool,
    /// Set after a run that stopped short (`plan_layout::resume_position`).
    pub resume_from: Option<usize>,
    pub start_block: Option<&'a str>,
    pub cancel_block: Option<&'a str>,
    /// Why Copy output cannot be used (there is nothing to copy).
    pub copy_block: Option<&'a str>,
    /// Why Open worktree (a terminal in the run's checkout) cannot be used.
    pub worktree_block: Option<&'a str>,
    /// The run is open and no executor owns it: the more menu offers Close out run.
    pub close_out_offered: bool,
    /// Why Close out run cannot be used (offline, or a close-out in flight).
    pub close_out_block: Option<&'a str>,
    /// The run failed: the more menu offers Mark recovered.
    pub recover_offered: bool,
    /// Why Mark recovered cannot be used (offline, or a recover in flight).
    pub recover_block: Option<&'a str>,
    pub plan_id: &'a str,
}

/// The run screen's toolbar: Plans / the plan / Run, Copy output and Open worktree, and the
/// primary action: Cancel run while the run is live, else Run plan or Resume from task N.
#[must_use]
pub fn run_toolbar(input: &ToolbarInput<'_>) -> RouteToolbarView {
    let mut copy = ToolbarActionView::new("Copy output", Intent::CopyRunOutput);
    if let Some(reason) = input.copy_block {
        copy = copy.disabled(reason);
    }
    let mut secondary = vec![copy];
    let mut worktree = ToolbarActionView::new("Open worktree", Intent::OpenRunWorktree);
    if let Some(reason) = input.worktree_block {
        worktree = worktree.disabled(reason);
    }
    secondary.push(worktree);
    let primary = if input.live_run {
        let mut cancel = ToolbarActionView::new("Cancel run", Intent::CancelRun);
        if let Some(reason) = input.cancel_block {
            cancel = cancel.disabled(reason);
        }
        cancel
    } else {
        let mut start = ToolbarActionView::new(primary_label(input.resume_from), Intent::StartRun);
        if let Some(reason) = input.start_block {
            start = start.disabled(reason);
        }
        start
    };
    let mut more = Vec::new();
    if input.close_out_offered {
        let mut close_out = ToolbarActionView::new("Close out run", Intent::CloseOutRun);
        if let Some(reason) = input.close_out_block {
            close_out = close_out.disabled(reason);
        }
        more.push(close_out);
    }
    if input.recover_offered {
        let mut recover = ToolbarActionView::new("Mark recovered", Intent::MarkRunRecovered);
        if let Some(reason) = input.recover_block {
            recover = recover.disabled(reason);
        }
        more.push(recover);
    }
    RouteToolbarView {
        breadcrumb: Some(BreadcrumbView::new(
            vec![
                CrumbView::new("Plans", Intent::OpenTab { tab: Tab::Plans }),
                CrumbView::new(
                    input.plan_title,
                    Intent::OpenPlan {
                        plan_id: input.plan_id.to_owned(),
                    },
                ),
            ],
            "Run",
        )),
        secondary,
        more,
        primary: Some(PrimaryActionView::new(primary)),
        status: Some(input.status.clone()),
        ..RouteToolbarView::default()
    }
}

/// The notice in the stalled task's block: why contact was lost (the run's `settled_reason`, else
/// a plain explanation) and the Resume action.
#[must_use]
pub fn stalled_notice(
    reason: Option<&str>,
    resume_from: Option<usize>,
    start_block: Option<&str>,
) -> BlockNoticeView {
    let message = reason.map_or_else(
        || {
            "The agent stopped responding during this task. Tasks that finished are kept; \
             resuming starts it again on the same branch."
                .to_owned()
        },
        str::to_owned,
    );
    let mut resume = ToolbarActionView::new(primary_label(resume_from), Intent::StartRun);
    if let Some(block) = start_block {
        resume = resume.disabled(block);
    }
    BlockNoticeView {
        title: "Lost contact with the run here".to_owned(),
        message,
        tone: Tone::Warning,
        action: Some(resume),
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{PlanId, RunId};

    use super::*;
    use crate::testing::run;

    fn server(name: &str, sites: &[&str]) -> RunMcpServer {
        RunMcpServer {
            run_id: RunId::new_v7(),
            name: name.to_owned(),
            included: true,
            skip_reason: None,
            repository_transport: false,
            sites: sites.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn the_browser_fact_names_the_sites_or_says_the_run_had_none() {
        let mut run = run(PlanId::new_v7(), RunStatus::Completed);
        let with = browser_fact(
            &run,
            &[
                server("openthrottle", &[]),
                server("browser", &["claude.ai", "example.com"]),
            ],
        );
        assert_eq!(with.value, "claude.ai, example.com, signed in");
        assert!(!with.muted);

        let without = browser_fact(&run, &[server("openthrottle", &[])]);
        assert_eq!(without.value, "Not given to this run");
        assert!(without.muted);

        run.status = RunStatus::InProgress;
        assert_eq!(browser_fact(&run, &[]).value, "Not recorded");
    }

    const NOW: i64 = 1_000_000;

    #[test]
    fn heartbeat_reads_seconds_then_minutes() {
        assert_eq!(heartbeat_age(NOW, NOW - 12_000), "12s ago");
        assert_eq!(heartbeat_age(NOW, NOW), "0s ago");
        assert_eq!(heartbeat_age(NOW, NOW + 5_000), "0s ago");
        assert_eq!(heartbeat_age(NOW, NOW - 180_000), "3 min ago");
    }

    #[test]
    fn heartbeat_warns_when_a_live_run_goes_quiet_or_never_beat() {
        let mut r = run(PlanId::new_v7(), RunStatus::InProgress);
        r.last_heartbeat_at = Some(UnixMillis(NOW - 5_000));
        assert_eq!(heartbeat_fact(&r, NOW).tone, Tone::Neutral);
        r.last_heartbeat_at = Some(UnixMillis(NOW - 120_000));
        assert_eq!(heartbeat_fact(&r, NOW).tone, Tone::Warning);
        r.last_heartbeat_at = None;
        let none = heartbeat_fact(&r, NOW);
        assert_eq!(
            (none.value.as_str(), none.tone),
            ("None recorded", Tone::Warning)
        );
        r.status = RunStatus::Completed;
        assert_eq!(heartbeat_fact(&r, NOW).tone, Tone::Neutral);
    }

    #[test]
    fn facts_cover_progress_agent_branch_pull_request_and_heartbeat() {
        let mut r = run(PlanId::new_v7(), RunStatus::InProgress);
        r.last_heartbeat_at = Some(UnixMillis(NOW - 12_000));
        let strip = facts("2 of 9 tasks", Some(&r), NOW);
        let shown: Vec<(&str, &str)> = strip
            .iter()
            .map(|f| (f.label.as_str(), f.value.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                ("Progress", "2 of 9 tasks"),
                ("Agent", "claude · opus"),
                ("Branch", "ot/spikes"),
                ("Pull request", "Not opened yet"),
                ("Heartbeat", "12s ago"),
            ]
        );
        assert_eq!(strip[1].detail, None, "who pays is not shown here");
        assert!(strip[2].mono);
        assert_eq!(strip[3].url, None);

        r.pr_number = Some(41);
        r.pr_url = Some("https://example.com/pr/41".to_owned());
        let linked = facts("x", Some(&r), NOW);
        assert_eq!(linked[3].value, "#41");
        assert_eq!(linked[3].url.as_deref(), Some("https://example.com/pr/41"));
        // An older run settled with a number and no address: the number, unlinked.
        r.pr_url = None;
        let unlinked = facts("x", Some(&r), NOW);
        assert_eq!(unlinked[3].value, "#41");
        assert_eq!(unlinked[3].url, None);
    }

    #[test]
    fn with_no_run_only_progress_shows() {
        assert_eq!(facts("0 of 3 tasks", None, NOW).len(), 1);
    }

    fn button(run: &PlanRun, label: &str, online: bool) -> ToolbarStatusView {
        status_button(StatusInput {
            label,
            tone: Tone::of_run(run.status),
            run: Some(run),
            online,
            facts: facts("1 of 2 tasks", Some(run), NOW),
            now: NOW,
        })
    }

    #[test]
    fn the_status_button_says_the_status_or_that_the_heartbeat_is_late() {
        let mut r = run(PlanId::new_v7(), RunStatus::InProgress);
        r.last_heartbeat_at = Some(UnixMillis(NOW - 4_000));
        let shown = |r: &PlanRun, label: &str, online: bool| {
            let status = button(r, label, online);
            (status.label, status.tone)
        };
        assert_eq!(
            shown(&r, "Running", true),
            ("Running".to_owned(), Tone::Active)
        );

        r.last_heartbeat_at = Some(UnixMillis(NOW - 180_000));
        assert_eq!(
            shown(&r, "Running", true),
            ("No heartbeat for 3 min".to_owned(), Tone::Warning)
        );
        assert_eq!(
            shown(&r, "Running", false),
            ("Running".to_owned(), Tone::Active),
            "offline, the age is the app's own silence"
        );
        r.last_heartbeat_at = None;
        assert_eq!(
            shown(&r, "Running", true),
            ("No heartbeat".to_owned(), Tone::Warning)
        );

        // A queued run has no executor yet, and a settled one needs none.
        for (status, label) in [
            (RunStatus::Queued, "Queued"),
            (RunStatus::Completed, "Completed"),
            (RunStatus::Failed, "Failed"),
            (RunStatus::Stale, "Lost contact"),
        ] {
            r.status = status;
            assert_eq!(
                shown(&r, label, true),
                (label.to_owned(), Tone::of_run(status))
            );
        }
    }

    #[test]
    fn the_status_button_carries_the_facts_and_links_an_open_pull_request() {
        let mut r = run(PlanId::new_v7(), RunStatus::InProgress);
        let details = |r: &PlanRun| button(r, "Running", true).details.expect("details");
        let none = details(&r);
        assert_eq!(none.facts.len(), 5);
        assert_eq!(none.link, None);

        r.pr_number = Some(412);
        assert_eq!(details(&r).link, None, "a number with no address is text");

        r.pr_url = Some("https://example.com/pr/412".to_owned());
        let link = details(&r).link.expect("link");
        assert_eq!(
            (link.label.as_str(), link.url.as_str()),
            ("#412", "https://example.com/pr/412")
        );

        r.pr_number = None;
        assert_eq!(details(&r).link.expect("link").label, "Pull request");
    }

    #[test]
    fn a_branch_is_split_so_its_end_stays_and_copies_whole() {
        let long = "ot/finalize-scheduled-webhook-tasks-01a2aa8d";
        assert_eq!(
            split_branch(long),
            ("ot/finalize-scheduled-webhook", "-tasks-01a2aa8d")
        );
        assert_eq!(
            split_branch("feature/averyveryverylongword"),
            ("feature/averyve", "ryverylongword"),
            "no separator to start at"
        );
        assert_eq!(split_branch("main"), ("ma", "in"));
        assert_eq!(split_branch(""), ("", ""));
        assert_eq!(split_branch("éà/ü"), ("éà", "/ü"), "between characters");

        let mut r = run(PlanId::new_v7(), RunStatus::InProgress);
        r.branch = Some(long.to_owned());
        let copy = facts("x", Some(&r), NOW)[2].copy.clone().expect("copy");
        assert_eq!(format!("{}{}", copy.head, copy.tail), long);
        assert_eq!(
            copy.intent,
            Intent::CopyText {
                text: long.to_owned(),
                label: "branch name".to_owned(),
            }
        );

        r.branch = None;
        let missing = &facts("x", Some(&r), NOW)[2];
        assert_eq!(
            (missing.value.as_str(), &missing.copy),
            ("Not recorded", &None)
        );
    }

    fn input() -> ToolbarInput<'static> {
        ToolbarInput {
            status: ToolbarStatusView {
                label: "Running".to_owned(),
                tone: Tone::Active,
                details: None,
            },
            plan_title: "Rebuild",
            live_run: false,
            resume_from: None,
            start_block: None,
            cancel_block: Some("No run is active"),
            copy_block: None,
            worktree_block: None,
            close_out_offered: false,
            close_out_block: None,
            recover_offered: false,
            recover_block: None,
            plan_id: "p1",
        }
    }

    #[test]
    fn the_primary_is_run_resume_or_cancel_by_state() {
        let idle = run_toolbar(&input());
        let primary = idle.primary.expect("primary").action;
        assert_eq!(
            (primary.label.as_str(), &primary.intent),
            ("Start loop", &Intent::StartRun)
        );

        let resume = run_toolbar(&ToolbarInput {
            resume_from: Some(3),
            start_block: Some("Every task is already done"),
            ..input()
        });
        let primary = resume.primary.expect("primary").action;
        assert_eq!(primary.label, "Resume from task 3");
        assert_eq!(
            primary.disabled_reason.as_deref(),
            Some("Every task is already done")
        );

        let live = run_toolbar(&ToolbarInput {
            live_run: true,
            cancel_block: Some("Cancel already requested"),
            ..input()
        });
        let primary = live.primary.expect("primary").action;
        assert_eq!(
            (primary.label.as_str(), &primary.intent),
            ("Cancel run", &Intent::CancelRun)
        );
        assert_eq!(
            primary.disabled_reason.as_deref(),
            Some("Cancel already requested")
        );
    }

    #[test]
    fn the_breadcrumb_leads_back_to_the_plan_and_copy_and_worktree_carry_their_reasons() {
        let bar = run_toolbar(&ToolbarInput {
            copy_block: Some("No output to copy"),
            worktree_block: Some("This run has no worktree"),
            ..input()
        });
        assert_eq!(
            bar.breadcrumb.expect("crumbs").text(),
            "Plans / Rebuild / Run"
        );
        assert_eq!(bar.secondary[0].label, "Copy output");
        assert_eq!(
            bar.secondary[0].disabled_reason.as_deref(),
            Some("No output to copy")
        );
        assert_eq!(bar.secondary[1].label, "Open worktree");
        assert!(!bar.secondary[1].enabled());
        let open = run_toolbar(&input());
        assert_eq!(open.secondary[1].intent, Intent::OpenRunWorktree);
        assert!(open.secondary[1].enabled());
    }

    #[test]
    fn close_out_is_in_the_more_menu_only_when_offered() {
        assert!(run_toolbar(&input()).more.is_empty());
        let offered = run_toolbar(&ToolbarInput {
            close_out_offered: true,
            ..input()
        });
        assert_eq!(offered.more.len(), 1);
        assert_eq!(offered.more[0].label, "Close out run");
        assert_eq!(offered.more[0].intent, Intent::CloseOutRun);
        assert!(offered.more[0].enabled());
        let offline = run_toolbar(&ToolbarInput {
            close_out_offered: true,
            close_out_block: Some("Offline"),
            ..input()
        });
        assert_eq!(offline.more[0].disabled_reason.as_deref(), Some("Offline"));
    }

    #[test]
    fn the_stalled_notice_carries_the_reason_and_the_resume_action() {
        let notice = stalled_notice(Some("v1 run imported"), Some(3), None);
        assert_eq!(notice.message, "v1 run imported");
        let action = notice.action.expect("action");
        assert_eq!(action.label, "Resume from task 3");
        assert!(action.enabled());
        let fallback = stalled_notice(None, Some(3), Some("offline"));
        assert!(fallback.message.contains("stopped responding"));
        assert_eq!(
            fallback.action.expect("action").disabled_reason.as_deref(),
            Some("offline")
        );
    }
}
