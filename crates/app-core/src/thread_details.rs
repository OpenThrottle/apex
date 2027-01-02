//! Which rows and sections the thread details column shows ("Show in details" on its header,
//! OT plan 01a29ab9): a per-device checklist, saved in `chat_prefs` with the Threads page's Row
//! details and merged across windows the same way. [`crate::thread_chrome::properties`] applies
//! it, so the UI draws only what it is given. A row with nothing to show is left out whatever the
//! choice.

use serde::{Deserialize, Serialize};

/// One row or section of the details column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadDetail {
    Status,
    Project,
    Agent,
    Access,
    Context,
    Started,
    Branch,
    Plan,
    PullRequests,
    ChangedFiles,
    DevServers,
    Allowed,
    Secrets,
    Keys,
    Machine,
}

impl ThreadDetail {
    /// The menu's order, which is the column's.
    pub const ALL: [Self; 15] = [
        Self::Status,
        Self::Project,
        Self::Agent,
        Self::Access,
        Self::Context,
        Self::Started,
        Self::Branch,
        Self::Plan,
        Self::PullRequests,
        Self::ChangedFiles,
        Self::DevServers,
        Self::Allowed,
        Self::Secrets,
        Self::Keys,
        Self::Machine,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Project => "Project",
            Self::Agent => "Agent",
            Self::Access => "Access",
            Self::Context => "Context",
            Self::Started => "Started",
            Self::Branch => "Branch",
            Self::Plan => "Plan",
            Self::PullRequests => "Pull requests",
            Self::ChangedFiles => "Changed files",
            Self::DevServers => crate::dev_servers::DEV_SERVERS_TITLE,
            Self::Allowed => "Allowed in this thread",
            Self::Secrets => "Secrets in this thread",
            Self::Keys => "Keys",
            Self::Machine => "Machine",
        }
    }
}

/// Which rows and sections the column shows. The default shows all of them, as the column did
/// before the choice existed. A field a newer app adds is on when an older file lacks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThreadDetails {
    pub status: bool,
    pub project: bool,
    pub agent: bool,
    pub access: bool,
    pub context: bool,
    pub started: bool,
    pub branch: bool,
    pub plan: bool,
    pub pull_requests: bool,
    pub changed_files: bool,
    pub dev_servers: bool,
    pub allowed: bool,
    pub secrets: bool,
    pub keys: bool,
    pub machine: bool,
}

impl Default for ThreadDetails {
    fn default() -> Self {
        Self {
            status: true,
            project: true,
            agent: true,
            access: true,
            context: true,
            started: true,
            branch: true,
            plan: true,
            pull_requests: true,
            changed_files: true,
            dev_servers: true,
            allowed: true,
            secrets: true,
            keys: true,
            machine: true,
        }
    }
}

impl ThreadDetails {
    #[must_use]
    pub const fn get(&self, detail: ThreadDetail) -> bool {
        match detail {
            ThreadDetail::Status => self.status,
            ThreadDetail::Project => self.project,
            ThreadDetail::Agent => self.agent,
            ThreadDetail::Access => self.access,
            ThreadDetail::Context => self.context,
            ThreadDetail::Started => self.started,
            ThreadDetail::Branch => self.branch,
            ThreadDetail::Plan => self.plan,
            ThreadDetail::PullRequests => self.pull_requests,
            ThreadDetail::ChangedFiles => self.changed_files,
            ThreadDetail::DevServers => self.dev_servers,
            ThreadDetail::Allowed => self.allowed,
            ThreadDetail::Secrets => self.secrets,
            ThreadDetail::Keys => self.keys,
            ThreadDetail::Machine => self.machine,
        }
    }

    pub const fn set(&mut self, detail: ThreadDetail, on: bool) {
        match detail {
            ThreadDetail::Status => self.status = on,
            ThreadDetail::Project => self.project = on,
            ThreadDetail::Agent => self.agent = on,
            ThreadDetail::Access => self.access = on,
            ThreadDetail::Context => self.context = on,
            ThreadDetail::Started => self.started = on,
            ThreadDetail::Branch => self.branch = on,
            ThreadDetail::Plan => self.plan = on,
            ThreadDetail::PullRequests => self.pull_requests = on,
            ThreadDetail::ChangedFiles => self.changed_files = on,
            ThreadDetail::DevServers => self.dev_servers = on,
            ThreadDetail::Allowed => self.allowed = on,
            ThreadDetail::Secrets => self.secrets = on,
            ThreadDetail::Keys => self.keys = on,
            ThreadDetail::Machine => self.machine = on,
        }
    }

    /// The "Show in details" menu.
    #[must_use]
    pub fn menu(&self) -> ThreadDetailsMenuView {
        ThreadDetailsMenuView {
            options: ThreadDetail::ALL
                .iter()
                .map(|&detail| ThreadDetailOptionView {
                    detail,
                    label: detail.label().to_owned(),
                    on: self.get(detail),
                })
                .collect(),
            can_reset: *self != Self::default(),
        }
    }
}

/// One line of the "Show in details" menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadDetailOptionView {
    pub detail: ThreadDetail,
    pub label: String,
    pub on: bool,
}

/// The "Show in details" menu on the column's header: a check per row and section, then Reset to
/// default, enabled when anything is hidden.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadDetailsMenuView {
    pub options: Vec<ThreadDetailOptionView>,
    pub can_reset: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_detail_reads_back_what_was_set_and_the_menu_lists_them_in_order() {
        let mut details = ThreadDetails::default();
        for detail in ThreadDetail::ALL {
            assert!(details.get(detail));
            details.set(detail, false);
            assert!(!details.get(detail));
        }
        let menu = details.menu();
        assert_eq!(menu.options.len(), ThreadDetail::ALL.len());
        assert_eq!(menu.options[4].label, "Context");
        assert!(menu.can_reset && menu.options.iter().all(|o| !o.on));
        assert!(!ThreadDetails::default().menu().can_reset);
    }

    #[test]
    fn an_older_file_shows_everything_and_a_missing_field_is_on() -> anyhow::Result<()> {
        let old: crate::chat_prefs::ChatPrefs =
            serde_json::from_str(r#"{"version":1,"drivers":[]}"#)?;
        assert_eq!(old.thread_details(), ThreadDetails::default());
        let partial: ThreadDetails = serde_json::from_str(r#"{"context":false}"#)?;
        assert!(!partial.context && partial.started && partial.keys);
        Ok(())
    }
}
