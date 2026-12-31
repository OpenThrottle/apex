//! What a thread row shows besides its title (Row details in the Threads toolbar, OT plan
//! 01a29439): a per-device checklist, saved in `chat_prefs`, applied by the app to every row it
//! draws with the shared cells (the Threads list, a project's and a repository's threads).

use ot_client::domain::DriverCapabilities;
use serde::{Deserialize, Serialize};

use super::{ChatRowState, ChatRowView};
use crate::common::Tone;

/// One detail a row can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowDetail {
    Project,
    Plan,
    Automation,
    Status,
    LastActivity,
    Branch,
    Agent,
    PullRequest,
    Activity,
}

impl RowDetail {
    /// The checklist's order.
    pub const ALL: [Self; 9] = [
        Self::Project,
        Self::Plan,
        Self::Automation,
        Self::Status,
        Self::LastActivity,
        Self::Branch,
        Self::Agent,
        Self::PullRequest,
        Self::Activity,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Project => "Project",
            Self::Plan => "Plan",
            Self::Automation => "Automation",
            Self::Status => "Status",
            Self::LastActivity => "Last activity",
            Self::Branch => "Branch",
            Self::Agent => "Agent and model",
            Self::PullRequest => "Pull request",
            Self::Activity => "Activity",
        }
    }
}

/// Which details a row shows. The default is what rows showed before the choice existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RowDetails {
    pub project: bool,
    pub plan: bool,
    #[serde(alias = "schedule")]
    pub automation: bool,
    pub status: bool,
    pub last_activity: bool,
    pub branch: bool,
    pub agent: bool,
    pub pull_request: bool,
    pub activity: bool,
}

impl Default for RowDetails {
    fn default() -> Self {
        Self {
            project: true,
            plan: true,
            automation: true,
            status: true,
            last_activity: true,
            branch: false,
            agent: false,
            pull_request: false,
            activity: false,
        }
    }
}

impl RowDetails {
    #[must_use]
    pub const fn get(&self, detail: RowDetail) -> bool {
        match detail {
            RowDetail::Project => self.project,
            RowDetail::Plan => self.plan,
            RowDetail::Automation => self.automation,
            RowDetail::Status => self.status,
            RowDetail::LastActivity => self.last_activity,
            RowDetail::Branch => self.branch,
            RowDetail::Agent => self.agent,
            RowDetail::PullRequest => self.pull_request,
            RowDetail::Activity => self.activity,
        }
    }

    pub const fn set(&mut self, detail: RowDetail, on: bool) {
        match detail {
            RowDetail::Project => self.project = on,
            RowDetail::Plan => self.plan = on,
            RowDetail::Automation => self.automation = on,
            RowDetail::Status => self.status = on,
            RowDetail::LastActivity => self.last_activity = on,
            RowDetail::Branch => self.branch = on,
            RowDetail::Agent => self.agent = on,
            RowDetail::PullRequest => self.pull_request = on,
            RowDetail::Activity => self.activity = on,
        }
    }

    /// The checklist the Row details menu draws.
    #[must_use]
    pub fn options(&self) -> Vec<RowDetailOptionView> {
        RowDetail::ALL
            .iter()
            .map(|&detail| RowDetailOptionView {
                detail,
                label: detail.label().to_owned(),
                on: self.get(detail),
            })
            .collect()
    }
}

/// One line of the Row details checklist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowDetailOptionView {
    pub detail: RowDetail,
    pub label: String,
    pub on: bool,
}

/// A thread's latest pull request, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestView {
    /// "PR #12 · merged" or "PR #12 · open".
    pub label: String,
    pub merged: bool,
    pub url: String,
}

/// The details a row carries ready to draw; every field is empty or on until
/// [`apply`] has run, so a row nobody applied looks as it did before the choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowDetailsView {
    pub branch: Option<String>,
    /// "Claude Code · Opus", the names the composer shows.
    pub agent: Option<String>,
    pub pull_request: Option<PullRequestView>,
    /// What the agent is doing now, the status line's lead and line in one.
    pub activity: Option<String>,
    /// The status beside the row's dot. Off only when the user turned it off and the thread is
    /// neither failed or lost nor waiting on the user.
    pub show_status: bool,
    pub show_time: bool,
}

impl Default for RowDetailsView {
    fn default() -> Self {
        Self {
            branch: None,
            agent: None,
            pull_request: None,
            activity: None,
            show_status: true,
            show_time: true,
        }
    }
}

/// Apply the choice to `row`: drop what is off, fill what is on.
pub(crate) fn apply(row: &mut ChatRowView, on: &RowDetails, capabilities: &[DriverCapabilities]) {
    if !on.project {
        row.project = None;
    }
    if !on.plan {
        row.plan_title = None;
    }
    if !on.automation {
        row.from_automation = false;
        row.automation_name = None;
    }
    row.imported_label = row.imported_driver.as_deref().map(|id| {
        let name = capabilities
            .iter()
            .find(|driver| driver.id == id)
            .map_or(id, |driver| driver.name.as_str());
        format!("Imported from {name}")
    });
    let agent = on.agent.then(|| agent_label(row, capabilities)).flatten();
    let activity = on
        .activity
        .then(|| activity_text(row))
        .filter(|text| !text.is_empty());
    row.details = RowDetailsView {
        branch: row.branch.clone().filter(|_| on.branch),
        agent,
        pull_request: row.pull_request.clone().filter(|_| on.pull_request),
        activity,
        show_status: on.status || row.state == ChatRowState::NeedsYou || row.tone == Tone::Danger,
        show_time: on.last_activity,
    };
}

fn activity_text(row: &ChatRowView) -> String {
    format!("{} {}", row.lead, row.line).trim().to_owned()
}

fn agent_label(row: &ChatRowView, capabilities: &[DriverCapabilities]) -> Option<String> {
    if row.driver.is_empty() {
        return None;
    }
    let driver = capabilities.iter().find(|c| c.id == row.driver);
    let agent = driver.map_or(row.driver.as_str(), |c| c.name.as_str());
    let model = row.model.as_deref().map(|id| {
        driver
            .and_then(|c| c.models.iter().find(|m| m.id == id))
            .map_or(id, |m| m.name.as_str())
    });
    Some(match model {
        Some(model) => format!("{agent} · {model}"),
        None => agent.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatPullRequest, RepositoryId, UnixMillis};

    use super::super::read_only_row;
    use super::super::tests::{NOW, item};
    use super::*;
    use jiff::tz::TimeZone;

    fn all_on() -> RowDetails {
        RowDetails {
            branch: true,
            agent: true,
            pull_request: true,
            activity: true,
            ..RowDetails::default()
        }
    }

    #[test]
    fn the_default_choice_adds_nothing_to_a_row() {
        let mut row = read_only_row(&item("one", NOW - 1000, false, false), NOW, &TimeZone::UTC);
        let before = row.clone();
        apply(&mut row, &RowDetails::default(), &[]);
        assert_eq!(row, before);
        assert!(row.details.show_status && row.details.show_time);
    }

    #[test]
    fn details_turned_on_fill_in_a_fixed_set() {
        let mut item = item("one", NOW - 1000, false, true);
        item.chat.model = Some("opus".to_owned());
        item.chat.pull_requests = vec![
            ChatPullRequest {
                repository_id: RepositoryId::new_v7(),
                url: "https://x/pull/3".to_owned(),
                number: Some(3),
                merged_at: Some(UnixMillis(1)),
            },
            ChatPullRequest {
                repository_id: RepositoryId::new_v7(),
                url: "https://x/pull/12".to_owned(),
                number: Some(12),
                merged_at: None,
            },
        ];
        let mut row = read_only_row(&item, NOW, &TimeZone::UTC);
        row.branch = Some("feat".to_owned());
        apply(&mut row, &all_on(), &[]);
        assert_eq!(row.details.branch.as_deref(), Some("feat"));
        assert_eq!(row.details.agent.as_deref(), Some("claude · opus"));
        let pr = row.details.pull_request.expect("a pull request");
        assert_eq!(pr.label, "PR #12 · open");
        assert!(!pr.merged);
    }

    #[test]
    fn a_choice_saved_before_schedules_became_automations_is_kept() {
        let read: RowDetails = serde_json::from_str(r#"{"schedule":false}"#).expect("reads");
        assert!(!read.automation && read.plan);
    }

    #[test]
    fn project_plan_and_automation_go_when_turned_off() {
        let mut row = read_only_row(&item("one", NOW - 1000, false, false), NOW, &TimeZone::UTC);
        row.project = Some("Apex".to_owned());
        row.plan_title = Some("A plan".to_owned());
        row.from_automation = true;
        let off = RowDetails {
            project: false,
            plan: false,
            automation: false,
            status: false,
            last_activity: false,
            ..RowDetails::default()
        };
        apply(&mut row, &off, &[]);
        assert!(row.project.is_none() && row.plan_title.is_none() && !row.from_automation);
        assert!(!row.details.show_status && !row.details.show_time);
    }

    #[test]
    fn a_failed_or_needs_you_status_shows_whatever_is_off() {
        let off = RowDetails {
            status: false,
            ..RowDetails::default()
        };
        let mut failed = read_only_row(&item("one", NOW - 1000, false, false), NOW, &TimeZone::UTC);
        failed.tone = Tone::Danger;
        failed.status = "Failed".to_owned();
        apply(&mut failed, &off, &[]);
        assert!(failed.details.show_status);
        let mut needs = read_only_row(&item("two", NOW - 1000, false, false), NOW, &TimeZone::UTC);
        needs.state = ChatRowState::NeedsYou;
        apply(&mut needs, &off, &[]);
        assert!(needs.details.show_status);
        let mut idle = read_only_row(
            &item("three", NOW - 1000, false, false),
            NOW,
            &TimeZone::UTC,
        );
        apply(&mut idle, &off, &[]);
        assert!(!idle.details.show_status);
    }

    #[test]
    fn the_choice_is_saved_and_the_default_is_stored_as_none() {
        let mut prefs = crate::chat_prefs::ChatPrefs::default();
        prefs.set_row_details(Some(all_on()));
        let json = serde_json::to_string(&prefs).expect("serialises");
        let back: crate::chat_prefs::ChatPrefs = serde_json::from_str(&json).expect("reads back");
        assert_eq!(back.row_details(), all_on());
        let old: crate::chat_prefs::ChatPrefs =
            serde_json::from_str(r#"{"version":1,"drivers":[]}"#).expect("an older file");
        assert_eq!(old.row_details(), RowDetails::default());
    }
}
