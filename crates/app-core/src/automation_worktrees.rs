//! The automation-run worktrees list on Settings → Worktrees (plan 9be2c046, D5 follow-up): every
//! per-run worktree an automation's runs left behind, grouped by automation, with its size, its run,
//! and whether it has uncommitted or unpushed work; "Remove clean" and "Prune branches".
//!
//! **The safety rule lives here and in the daemon.** Only [`AutomationWorktreeInput::Confirm`], sent
//! for the one row the user is being asked about, makes a removal `force`; "Remove clean" and a
//! plain "Remove" on a clean row never do, and the daemon refuses an unforced removal of dirty or
//! unpushed work whatever a client says. Opening the confirmation is not a change: it asks nothing
//! of the daemon.
//!
//! **Sizes** are measured by the daemon off its request thread, so the list shows at once and
//! each size fills in when it arrives.
//!
//! **Offline** the list is empty and every control is disabled with [`OFFLINE_REASON`].
//!
//! **Scoped to one automation** ([`AutomationWorktrees::for_automation`]) the same model backs that
//! automation's Worktrees tab: it keeps only that automation's rows, "Remove clean" removes only its
//! clean ones, and its effects carry the automation so the answers come back to the tab.

use std::collections::HashMap;

use ot_client::domain::{AutomationId, AutomationRunStatus, CheckoutId};
use ot_client::{
    AutomationWorktree, AutomationWorktreeSize, AutomationWorktreeState, PrunedBranch,
    WorktreeRemoval,
};

use crate::automations::run_status_label;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// What the user can do in the list. A UI sends these through `Intent::AutomationWorktrees`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationWorktreeInput {
    /// Read the list again.
    Refresh,
    /// "Remove clean": every clean worktree, never one with uncommitted or unpushed work.
    RemoveClean,
    /// "Remove" on a row: a clean one goes at once, one with work in it opens the confirmation.
    Remove {
        checkout_id: String,
    },
    /// "Remove anyway" on the row being confirmed: the only thing that forces.
    Confirm {
        checkout_id: String,
    },
    CancelConfirm,
    /// "Prune branches": delete merged or empty `automation/...` branches nothing uses.
    PruneBranches,
    DismissNotice,
}

/// What can happen to the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Settings → Worktrees was opened or refreshed.
    Opened,
    Input(AutomationWorktreeInput),
    Loaded {
        token: u64,
        rows: Vec<AutomationWorktree>,
    },
    LoadFailed {
        token: u64,
        failure: ClientFailure,
    },
    SizesLoaded {
        token: u64,
        sizes: Vec<AutomationWorktreeSize>,
    },
    Removed {
        token: u64,
        report: WorktreeRemoval,
    },
    Pruned {
        token: u64,
        branches: Vec<PrunedBranch>,
    },
    /// A removal or prune failed.
    ActionFailed {
        token: u64,
        failure: ClientFailure,
    },
}

/// One worktree, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWorktreeRowView {
    pub checkout_id: String,
    /// The branch, or the folder's name.
    pub title: String,
    pub path: String,
    pub repository: String,
    /// When the run happened, for the UI to format in its own way.
    pub run_at_ms: i64,
    /// "Completed", "Failed", ...
    pub run_status_label: String,
    pub run_tone: Tone,
    /// The run's chat, to open from the row.
    pub chat_id: Option<String>,
    /// "12.4 MB", "at least 1.2 GB", "Calculating…" or "-" when the folder is gone.
    pub size_label: String,
    /// "Clean", "Uncommitted changes", "Unpushed commits", "Folder missing", ...
    pub state_label: String,
    pub state_tone: Tone,
    pub dirty: bool,
    pub unpushed: bool,
    /// Removing it asks first.
    pub needs_confirm: bool,
    pub can_remove: bool,
    /// "Remove", or "Remove…" when it asks first.
    pub remove_label: String,
    /// Why it cannot be removed.
    pub remove_disabled_reason: Option<String>,
    /// The confirmation is open for this row.
    pub confirming: bool,
    /// What removing it would lose, while `confirming`.
    pub confirm_message: Option<String>,
    /// "Remove anyway".
    pub confirm_label: String,
}

/// One automation's worktrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWorktreeGroupView {
    pub automation_id: String,
    /// The automation's name, or "Deleted automation".
    pub title: String,
    /// "3 worktrees · 120 MB".
    pub subtitle: String,
    pub rows: Vec<AutomationWorktreeRowView>,
}

/// The list, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationWorktreesView {
    /// "Automations".
    pub title: String,
    /// What these are and what removing does.
    pub note: String,
    pub loaded: bool,
    pub loading: bool,
    /// A removal or prune is in flight.
    pub busy: bool,
    /// Every control follows this: online, loaded and idle.
    pub can_act: bool,
    pub disabled_reason: Option<String>,
    /// "No automation run has left a worktree." / offline / not loaded.
    pub empty_message: Option<String>,
    /// "5 worktrees, 240 MB. 1 has uncommitted changes, 1 has unpushed commits."
    pub summary: Option<String>,
    pub groups: Vec<AutomationWorktreeGroupView>,
    /// "Remove clean (3)".
    pub remove_clean_label: String,
    pub can_remove_clean: bool,
    /// "Prune branches".
    pub prune_label: String,
    pub can_prune: bool,
    /// What the last action did.
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// The model.
#[derive(Debug, Default)]
pub struct AutomationWorktrees {
    /// `Some`: one automation's Worktrees tab; `None`: Settings, every automation.
    scope: Option<AutomationId>,
    online: bool,
    loaded: bool,
    loading: bool,
    busy: bool,
    rows: Vec<AutomationWorktree>,
    sizes: HashMap<CheckoutId, AutomationWorktreeSize>,
    /// Sizes were asked for and have not arrived.
    sizing: bool,
    token: u64,
    confirming: Option<CheckoutId>,
    notice: Option<String>,
    error: Option<String>,
}

impl AutomationWorktrees {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The list of one automation's worktrees, for its Worktrees tab.
    #[must_use]
    pub fn for_automation(automation_id: AutomationId) -> Self {
        Self {
            scope: Some(automation_id),
            ..Self::default()
        }
    }

    /// The worktrees as the daemon reported them (only the scope's), newest first.
    pub(crate) fn rows(&self) -> &[AutomationWorktree] {
        &self.rows
    }

    pub(crate) const fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.busy = false;
            self.sizing = false;
            self.confirming = None;
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => self.load(),
            Event::Input(input) => self.input(input),
            Event::Loaded { token, rows } => {
                if token != self.token {
                    return Vec::new();
                }
                self.loading = false;
                self.loaded = true;
                self.error = None;
                let rows: Vec<AutomationWorktree> = match self.scope {
                    Some(scope) => rows
                        .into_iter()
                        .filter(|r| r.automation_id == scope)
                        .collect(),
                    None => rows,
                };
                let known: Vec<CheckoutId> = rows.iter().map(|r| r.checkout_id).collect();
                self.sizes.retain(|id, _| known.contains(id));
                if self.confirming.is_some_and(|id| !known.contains(&id)) {
                    self.confirming = None;
                }
                self.rows = rows;
                let missing: Vec<CheckoutId> = known
                    .into_iter()
                    .filter(|id| !self.sizes.contains_key(id))
                    .collect();
                if missing.is_empty() {
                    return Vec::new();
                }
                self.sizing = true;
                vec![Effect::LoadAutomationWorktreeSizes {
                    token,
                    ids: missing,
                    scope: self.scope,
                }]
            }
            Event::LoadFailed { token, failure } => {
                if token == self.token {
                    self.loading = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::SizesLoaded { token, sizes } => {
                if token == self.token {
                    self.sizing = false;
                    for size in sizes {
                        self.sizes.insert(size.checkout_id, size);
                    }
                }
                Vec::new()
            }
            Event::Removed { token, report } => {
                if token != self.token {
                    return Vec::new();
                }
                self.busy = false;
                self.confirming = None;
                self.error = None;
                self.notice = Some(removal_notice(&report));
                self.load()
            }
            Event::Pruned { token, branches } => {
                if token != self.token {
                    return Vec::new();
                }
                self.busy = false;
                self.error = None;
                self.notice = Some(prune_notice(&branches));
                Vec::new()
            }
            Event::ActionFailed { token, failure } => {
                if token == self.token {
                    self.busy = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
        }
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.token += 1;
        self.loading = true;
        self.sizing = false;
        vec![Effect::LoadAutomationWorktrees {
            token: self.token,
            scope: self.scope,
        }]
    }

    fn row(&self, id: &str) -> Option<&AutomationWorktree> {
        self.rows
            .iter()
            .find(|row| row.checkout_id.to_string() == id)
    }

    fn input(&mut self, input: AutomationWorktreeInput) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        match input {
            AutomationWorktreeInput::Refresh => self.load(),
            AutomationWorktreeInput::DismissNotice => {
                self.notice = None;
                Vec::new()
            }
            AutomationWorktreeInput::CancelConfirm => {
                self.confirming = None;
                Vec::new()
            }
            _ if self.busy => Vec::new(),
            AutomationWorktreeInput::RemoveClean => {
                self.token += 1;
                self.busy = true;
                self.notice = None;
                self.error = None;
                self.confirming = None;
                vec![Effect::RemoveCleanAutomationWorktrees {
                    token: self.token,
                    scope: self.scope,
                }]
            }
            AutomationWorktreeInput::PruneBranches => {
                self.token += 1;
                self.busy = true;
                self.notice = None;
                self.error = None;
                vec![Effect::PruneAutomationBranches { token: self.token }]
            }
            AutomationWorktreeInput::Remove { checkout_id } => {
                let Some(row) = self.row(&checkout_id) else {
                    return Vec::new();
                };
                if row.in_use {
                    return Vec::new();
                }
                let id = row.checkout_id;
                if row.state.needs_confirm() {
                    // Asking is not a change: nothing goes to the daemon yet.
                    self.confirming = Some(id);
                    return Vec::new();
                }
                self.remove(id, false)
            }
            AutomationWorktreeInput::Confirm { checkout_id } => {
                let Some(row) = self.row(&checkout_id) else {
                    return Vec::new();
                };
                let id = row.checkout_id;
                // Only the row the user was asked about, and still being asked about.
                if self.confirming != Some(id) || row.in_use {
                    return Vec::new();
                }
                self.remove(id, true)
            }
        }
    }

    fn remove(&mut self, id: CheckoutId, force: bool) -> Vec<Effect> {
        self.token += 1;
        self.busy = true;
        self.notice = None;
        self.error = None;
        self.confirming = None;
        vec![Effect::RemoveAutomationWorktrees {
            token: self.token,
            ids: vec![id],
            force,
            scope: self.scope,
        }]
    }

    // ----- view -----

    #[must_use]
    pub fn view(&self) -> AutomationWorktreesView {
        let can_act = self.online && self.loaded && !self.busy && !self.loading;
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            None
        };
        let clean = self
            .rows
            .iter()
            .filter(|row| !row.in_use && !row.state.needs_confirm())
            .count();
        let empty_message = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !self.loaded {
            Some("Reading the worktrees…".to_owned())
        } else if self.rows.is_empty() {
            Some("No automation run has left a worktree.".to_owned())
        } else {
            None
        };
        AutomationWorktreesView {
            title: "Automations".to_owned(),
            note: NOTE.to_owned(),
            loaded: self.loaded,
            loading: self.loading,
            busy: self.busy,
            can_act,
            disabled_reason,
            empty_message,
            summary: (self.loaded && !self.rows.is_empty()).then(|| self.summary()),
            groups: self.groups(can_act),
            remove_clean_label: if clean == 0 {
                "Remove clean".to_owned()
            } else {
                format!("Remove clean ({clean})")
            },
            can_remove_clean: can_act && clean > 0,
            prune_label: "Prune branches".to_owned(),
            can_prune: can_act,
            notice: self.notice.clone(),
            error: self.error.clone(),
        }
    }

    fn summary(&self) -> String {
        let total = self.rows.len();
        let dirty = self.rows.iter().filter(|row| row.dirty).count();
        let unpushed = self.rows.iter().filter(|row| row.unpushed).count();
        let mut text = format!(
            "{total} {}",
            if total == 1 { "worktree" } else { "worktrees" }
        );
        if let Some(size) = self.total_size(self.rows.iter().map(|row| row.checkout_id)) {
            text.push_str(", ");
            text.push_str(&size);
        }
        text.push('.');
        if dirty > 0 {
            text.push_str(&format!(
                " {dirty} {} uncommitted changes.",
                if dirty == 1 { "has" } else { "have" }
            ));
        }
        if unpushed > 0 {
            text.push_str(&format!(
                " {unpushed} {} unpushed commits.",
                if unpushed == 1 { "has" } else { "have" }
            ));
        }
        text
    }

    /// The sizes added up, once every one is known.
    pub(crate) fn total_size(&self, ids: impl Iterator<Item = CheckoutId>) -> Option<String> {
        let mut bytes = 0_u64;
        let mut capped = false;
        for id in ids {
            let size = self.sizes.get(&id)?;
            bytes = bytes.saturating_add(size.bytes.unwrap_or(0));
            capped |= size.capped;
        }
        Some(if capped {
            format!("at least {}", format_bytes(bytes))
        } else {
            format_bytes(bytes)
        })
    }

    fn groups(&self, can_act: bool) -> Vec<AutomationWorktreeGroupView> {
        let mut order: Vec<AutomationId> = Vec::new();
        for row in &self.rows {
            if !order.contains(&row.automation_id) {
                order.push(row.automation_id);
            }
        }
        order
            .into_iter()
            .map(|automation_id| {
                let rows: Vec<&AutomationWorktree> = self
                    .rows
                    .iter()
                    .filter(|row| row.automation_id == automation_id)
                    .collect();
                let title = rows
                    .iter()
                    .find_map(|row| row.automation_name.clone())
                    .unwrap_or_else(|| "Deleted automation".to_owned());
                let count = rows.len();
                let mut subtitle = format!(
                    "{count} {}",
                    if count == 1 { "worktree" } else { "worktrees" }
                );
                if let Some(size) = self.total_size(rows.iter().map(|row| row.checkout_id)) {
                    subtitle.push_str(" · ");
                    subtitle.push_str(&size);
                }
                AutomationWorktreeGroupView {
                    automation_id: automation_id.to_string(),
                    title,
                    subtitle,
                    rows: rows.iter().map(|row| self.row_view(row, can_act)).collect(),
                }
            })
            .collect()
    }

    pub(crate) fn row_view(
        &self,
        row: &AutomationWorktree,
        can_act: bool,
    ) -> AutomationWorktreeRowView {
        let needs_confirm = row.state.needs_confirm();
        let (state_label, state_tone) = state_label(row);
        let confirming = self.confirming == Some(row.checkout_id);
        AutomationWorktreeRowView {
            checkout_id: row.checkout_id.to_string(),
            title: row.branch.clone().unwrap_or_else(|| {
                row.path
                    .rsplit('/')
                    .next()
                    .unwrap_or(row.path.as_str())
                    .to_owned()
            }),
            path: row.path.clone(),
            repository: row.repository_name.clone(),
            run_at_ms: row.run_at.0,
            run_status_label: run_status_label(row.run_status).to_owned(),
            run_tone: match row.run_status {
                AutomationRunStatus::Completed => Tone::Success,
                AutomationRunStatus::Failed => Tone::Danger,
                AutomationRunStatus::Running
                | AutomationRunStatus::Queued
                | AutomationRunStatus::Waiting => Tone::Active,
                _ => Tone::Neutral,
            },
            chat_id: row.chat_id.map(|id| id.to_string()),
            size_label: self.size_label(row),
            state_label,
            state_tone,
            dirty: row.dirty,
            unpushed: row.unpushed,
            needs_confirm,
            can_remove: can_act && !row.in_use,
            remove_label: if needs_confirm { "Remove…" } else { "Remove" }.to_owned(),
            remove_disabled_reason: row
                .in_use
                .then(|| "A run is working in it.".to_owned())
                .or_else(|| (!self.online).then(|| OFFLINE_REASON.to_owned())),
            confirming,
            confirm_message: confirming.then(|| confirm_message(row)),
            confirm_label: "Remove anyway".to_owned(),
        }
    }

    fn size_label(&self, row: &AutomationWorktree) -> String {
        match self.sizes.get(&row.checkout_id) {
            Some(AutomationWorktreeSize {
                bytes: Some(bytes),
                capped,
                ..
            }) => {
                if *capped {
                    format!("at least {}", format_bytes(*bytes))
                } else {
                    format_bytes(*bytes)
                }
            }
            Some(_) => "-".to_owned(),
            None if row.state == AutomationWorktreeState::Missing => "-".to_owned(),
            None => "Calculating…".to_owned(),
        }
    }
}

const NOTE: &str = "Worktrees that automation runs created, newest first. Clean ones, with everything pushed or merged, are removed automatically beyond each automation's limit. One with uncommitted or unpushed work stays until you remove it here and confirm.";

fn state_label(row: &AutomationWorktree) -> (String, Tone) {
    match row.state {
        AutomationWorktreeState::Clean => ("Clean".to_owned(), Tone::Success),
        AutomationWorktreeState::Missing => ("Folder missing".to_owned(), Tone::Neutral),
        AutomationWorktreeState::Moved => ("On another branch".to_owned(), Tone::Warning),
        AutomationWorktreeState::Unknown => ("Could not be checked".to_owned(), Tone::Warning),
        AutomationWorktreeState::Dirty | AutomationWorktreeState::Unpushed => {
            let label = match (row.dirty, row.unpushed) {
                (true, true) => "Uncommitted changes, unpushed commits",
                (true, false) => "Uncommitted changes",
                _ => "Unpushed commits",
            };
            (label.to_owned(), Tone::Warning)
        }
    }
}

/// What removing a worktree with work in it would lose.
fn confirm_message(row: &AutomationWorktree) -> String {
    match row.state {
        AutomationWorktreeState::Moved => {
            "It is on a different branch than its run's, so git cannot say what would be lost. Removing it discards anything uncommitted."
                .to_owned()
        }
        AutomationWorktreeState::Unknown => {
            "Git could not check it, so anything in it may be lost. Removing it discards uncommitted changes."
                .to_owned()
        }
        _ => match (row.dirty, row.unpushed) {
            (true, true) => "It has uncommitted changes, which are discarded for good, and commits that are not pushed. Its branch stays, so those commits can be recovered.".to_owned(),
            (true, false) => "It has uncommitted changes, which are discarded for good.".to_owned(),
            _ => "It has commits that are not pushed. Its branch stays, so they can be recovered.".to_owned(),
        },
    }
}

fn removal_notice(report: &WorktreeRemoval) -> String {
    let removed = report.removed.len();
    let kept = report.kept.len();
    let branches = report.removed.iter().filter(|r| r.branch_deleted).count();
    let mut text = match removed {
        0 => "Nothing was removed.".to_owned(),
        1 => "Removed 1 worktree.".to_owned(),
        n => format!("Removed {n} worktrees."),
    };
    if branches > 0 {
        text.push_str(&format!(
            " Deleted {branches} merged {}.",
            if branches == 1 { "branch" } else { "branches" }
        ));
    }
    if kept > 0 {
        text.push_str(&format!(" Kept {kept}: "));
        let reasons: Vec<String> = report
            .kept
            .iter()
            .take(2)
            .map(|k| k.reason.clone())
            .collect();
        text.push_str(&reasons.join("; "));
        text.push('.');
    }
    text
}

fn prune_notice(branches: &[PrunedBranch]) -> String {
    let deleted = branches.iter().filter(|b| b.deleted).count();
    let kept = branches.len() - deleted;
    match (deleted, kept) {
        (0, 0) => "No leftover branches.".to_owned(),
        (0, kept) => {
            format!("Deleted none; kept {kept} with work that is not merged or not pushed.")
        }
        (deleted, 0) => format!(
            "Deleted {deleted} merged {}.",
            if deleted == 1 { "branch" } else { "branches" }
        ),
        (deleted, kept) => format!(
            "Deleted {deleted} merged {}; kept {kept} with work that is not merged or not pushed.",
            if deleted == 1 { "branch" } else { "branches" }
        ),
    }
}

/// "0 bytes", "1 byte", "512 KB", "12.4 MB", "1.2 GB".
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes == 1 {
        "1 byte".to_owned()
    } else if bytes < 1024 {
        format!("{bytes} bytes")
    } else if value < KB * KB {
        format!("{} KB", bytes.div_ceil(1024))
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{:.1} GB", value / (KB * KB * KB))
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{AutomationRunId, RepositoryId, UnixMillis};
    use ot_client::{KeptWorktree, RemovedAutomationWorktree};

    use super::*;

    fn worktree(
        n: u128,
        state: AutomationWorktreeState,
        dirty: bool,
        unpushed: bool,
    ) -> AutomationWorktree {
        AutomationWorktree {
            checkout_id: CheckoutId::from(uuid::Uuid::from_u128(n)),
            path: format!("/w/apex-{n}"),
            branch: Some(format!("automation/nightly/{n}")),
            repository_id: RepositoryId::from(uuid::Uuid::from_u128(900)),
            repository_name: "apex".to_owned(),
            automation_id: AutomationId::from(uuid::Uuid::from_u128(800)),
            automation_name: Some("Nightly".to_owned()),
            run_id: AutomationRunId::from(uuid::Uuid::from_u128(700 + n)),
            run_status: AutomationRunStatus::Completed,
            run_at: UnixMillis(1_000 * n as i64),
            chat_id: None,
            state,
            dirty,
            unpushed,
            in_use: false,
            thread_checkout_ids: Vec::new(),
        }
    }

    fn model(rows: Vec<AutomationWorktree>) -> AutomationWorktrees {
        let mut model = AutomationWorktrees::new();
        model.set_online(true);
        let effects = model.update(Event::Opened);
        assert_eq!(
            effects,
            [Effect::LoadAutomationWorktrees {
                token: 1,
                scope: None
            }]
        );
        model.update(Event::Loaded { token: 1, rows });
        model
    }

    fn mixed() -> AutomationWorktrees {
        model(vec![
            worktree(1, AutomationWorktreeState::Clean, false, false),
            worktree(2, AutomationWorktreeState::Dirty, true, false),
            worktree(3, AutomationWorktreeState::Unpushed, false, true),
        ])
    }

    fn id(n: u128) -> String {
        CheckoutId::from(uuid::Uuid::from_u128(n)).to_string()
    }

    #[test]
    fn opening_reads_the_list_then_the_sizes_and_groups_by_automation() {
        let mut model = AutomationWorktrees::new();
        assert!(
            model.update(Event::Opened).is_empty(),
            "offline reads nothing"
        );
        assert_eq!(model.view().empty_message.as_deref(), Some(OFFLINE_REASON));
        model.set_online(true);
        model.update(Event::Opened);
        let rows = vec![
            worktree(1, AutomationWorktreeState::Clean, false, false),
            worktree(2, AutomationWorktreeState::Dirty, true, false),
        ];
        let ids: Vec<CheckoutId> = rows.iter().map(|r| r.checkout_id).collect();
        let effects = model.update(Event::Loaded { token: 1, rows });
        assert_eq!(
            effects,
            [Effect::LoadAutomationWorktreeSizes {
                token: 1,
                ids: ids.clone(),
                scope: None,
            }]
        );
        let view = model.view();
        assert_eq!(view.groups.len(), 1);
        assert_eq!(view.groups[0].title, "Nightly");
        assert_eq!(view.groups[0].rows[0].size_label, "Calculating…");
        assert_eq!(
            view.summary.as_deref(),
            Some("2 worktrees. 1 has uncommitted changes.")
        );

        model.update(Event::SizesLoaded {
            token: 1,
            sizes: vec![
                AutomationWorktreeSize {
                    checkout_id: ids[0],
                    bytes: Some(12_900_000),
                    capped: false,
                },
                AutomationWorktreeSize {
                    checkout_id: ids[1],
                    bytes: Some(3_000_000_000),
                    capped: true,
                },
            ],
        });
        let view = model.view();
        assert_eq!(view.groups[0].rows[0].size_label, "12.3 MB");
        assert_eq!(view.groups[0].rows[1].size_label, "at least 2.8 GB");
        assert_eq!(view.groups[0].subtitle, "2 worktrees · at least 2.8 GB");
    }

    #[test]
    fn an_answer_to_an_older_read_is_ignored() {
        let mut model = model(vec![worktree(
            1,
            AutomationWorktreeState::Clean,
            false,
            false,
        )]);
        model.update(Event::Input(AutomationWorktreeInput::Refresh));
        let stale = model.update(Event::Loaded {
            token: 1,
            rows: Vec::new(),
        });
        assert!(stale.is_empty());
        assert_eq!(
            model.view().groups.len(),
            1,
            "the newer read has not answered"
        );
    }

    #[test]
    fn a_clean_row_goes_at_once_without_force() {
        let mut model = mixed();
        let effects = model.update(Event::Input(AutomationWorktreeInput::Remove {
            checkout_id: id(1),
        }));
        assert!(matches!(
            effects.as_slice(),
            [Effect::RemoveAutomationWorktrees { ids, force: false, .. }] if ids.len() == 1
        ));
        assert!(model.view().busy);
    }

    #[test]
    fn a_dirty_or_unpushed_row_asks_first_and_only_confirm_forces() {
        let mut model = mixed();
        for n in [2, 3] {
            let effects = model.update(Event::Input(AutomationWorktreeInput::Remove {
                checkout_id: id(n),
            }));
            assert!(effects.is_empty(), "asking sends nothing to the daemon");
            let view = model.view();
            let row = view.groups[0]
                .rows
                .iter()
                .find(|r| r.checkout_id == id(n))
                .expect("row");
            assert!(row.confirming && row.confirm_message.is_some());
            assert_eq!(row.remove_label, "Remove…");

            // Confirming a different row than the one being asked about does nothing.
            let other = model.update(Event::Input(AutomationWorktreeInput::Confirm {
                checkout_id: id(if n == 2 { 3 } else { 2 }),
            }));
            assert!(other.is_empty());

            let effects = model.update(Event::Input(AutomationWorktreeInput::Confirm {
                checkout_id: id(n),
            }));
            let token = model.token;
            assert!(matches!(
                effects.as_slice(),
                [Effect::RemoveAutomationWorktrees { ids, force: true, token: t, .. }]
                    if ids.len() == 1 && *t == token
            ));
            model.update(Event::Removed {
                token,
                report: WorktreeRemoval::default(),
            });
            // Back to the state before the next round.
            model.update(Event::Loaded {
                token: model.token,
                rows: vec![
                    worktree(1, AutomationWorktreeState::Clean, false, false),
                    worktree(2, AutomationWorktreeState::Dirty, true, false),
                    worktree(3, AutomationWorktreeState::Unpushed, false, true),
                ],
            });
        }
    }

    #[test]
    fn confirm_without_asking_does_nothing_and_cancel_closes_the_question() {
        let mut model = mixed();
        let effects = model.update(Event::Input(AutomationWorktreeInput::Confirm {
            checkout_id: id(2),
        }));
        assert!(effects.is_empty(), "a force needs the question first");
        model.update(Event::Input(AutomationWorktreeInput::Remove {
            checkout_id: id(2),
        }));
        model.update(Event::Input(AutomationWorktreeInput::CancelConfirm));
        assert!(model.view().groups[0].rows.iter().all(|r| !r.confirming));
        let effects = model.update(Event::Input(AutomationWorktreeInput::Confirm {
            checkout_id: id(2),
        }));
        assert!(effects.is_empty());
    }

    #[test]
    fn remove_clean_never_forces_and_counts_only_clean_rows() {
        let mut model = mixed();
        let view = model.view();
        assert_eq!(view.remove_clean_label, "Remove clean (1)");
        assert!(view.can_remove_clean);
        let effects = model.update(Event::Input(AutomationWorktreeInput::RemoveClean));
        assert!(matches!(
            effects.as_slice(),
            [Effect::RemoveCleanAutomationWorktrees { .. }]
        ));
        // Busy: a second tap is ignored.
        assert!(
            model
                .update(Event::Input(AutomationWorktreeInput::RemoveClean))
                .is_empty()
        );
        let token = model.token;
        let effects = model.update(Event::Removed {
            token,
            report: WorktreeRemoval {
                removed: vec![RemovedAutomationWorktree {
                    checkout_id: CheckoutId::from(uuid::Uuid::from_u128(1)),
                    path: "/w/apex-1".to_owned(),
                    branch: Some("automation/nightly/1".to_owned()),
                    branch_deleted: true,
                }],
                kept: vec![KeptWorktree {
                    checkout_id: CheckoutId::from(uuid::Uuid::from_u128(2)),
                    path: "/w/apex-2".to_owned(),
                    reason: "has uncommitted changes".to_owned(),
                }],
            },
        });
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadAutomationWorktrees { .. }]
        ));
        assert_eq!(
            model.view().notice.as_deref(),
            Some("Removed 1 worktree. Deleted 1 merged branch. Kept 1: has uncommitted changes.")
        );
    }

    #[test]
    fn a_worktree_a_run_is_using_cannot_be_removed() {
        let mut busy = worktree(1, AutomationWorktreeState::Clean, false, false);
        busy.in_use = true;
        let mut model = model(vec![busy]);
        let view = model.view();
        assert!(!view.groups[0].rows[0].can_remove);
        assert!(!view.can_remove_clean);
        assert!(
            model
                .update(Event::Input(AutomationWorktreeInput::Remove {
                    checkout_id: id(1)
                }))
                .is_empty()
        );
    }

    #[test]
    fn going_offline_disables_everything_and_a_failure_is_shown() {
        let mut model = mixed();
        model.update(Event::Input(AutomationWorktreeInput::RemoveClean));
        let token = model.token;
        model.update(Event::ActionFailed {
            token,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "git exploded"),
        });
        assert_eq!(model.view().error.as_deref(), Some("git exploded"));
        assert!(!model.view().busy);
        model.set_online(false);
        let view = model.view();
        assert!(!view.can_act && !view.can_remove_clean && !view.can_prune);
        assert!(
            model
                .update(Event::Input(AutomationWorktreeInput::RemoveClean))
                .is_empty()
        );
    }

    #[test]
    fn prune_reports_what_it_deleted_and_kept() {
        let mut model = mixed();
        let effects = model.update(Event::Input(AutomationWorktreeInput::PruneBranches));
        assert!(matches!(
            effects.as_slice(),
            [Effect::PruneAutomationBranches { .. }]
        ));
        let token = model.token;
        let branch = |deleted| PrunedBranch {
            repository_id: RepositoryId::from(uuid::Uuid::from_u128(900)),
            branch: "automation/x/1".to_owned(),
            deleted,
            reason: String::new(),
        };
        model.update(Event::Pruned {
            token,
            branches: vec![branch(true), branch(true), branch(false)],
        });
        assert_eq!(
            model.view().notice.as_deref(),
            Some("Deleted 2 merged branches; kept 1 with work that is not merged or not pushed.")
        );
    }

    #[test]
    fn sizes_read_as_people_say_them() {
        assert_eq!(format_bytes(0), "0 bytes");
        assert_eq!(format_bytes(1500), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn a_list_scoped_to_one_automation_keeps_only_its_rows_and_says_so_in_every_effect() {
        let nightly = AutomationId::from(uuid::Uuid::from_u128(800));
        let mut model = AutomationWorktrees::for_automation(nightly);
        model.set_online(true);
        assert_eq!(
            model.update(Event::Opened),
            [Effect::LoadAutomationWorktrees {
                token: 1,
                scope: Some(nightly)
            }]
        );
        let mut other = worktree(2, AutomationWorktreeState::Clean, false, false);
        other.automation_id = AutomationId::from(uuid::Uuid::from_u128(801));
        let mine = worktree(1, AutomationWorktreeState::Clean, false, false);
        let effects = model.update(Event::Loaded {
            token: 1,
            rows: vec![mine.clone(), other],
        });
        assert_eq!(
            effects,
            [Effect::LoadAutomationWorktreeSizes {
                token: 1,
                ids: vec![mine.checkout_id],
                scope: Some(nightly),
            }]
        );
        assert_eq!(model.rows(), [mine]);
        assert!(matches!(
            model.update(Event::Input(AutomationWorktreeInput::RemoveClean)).as_slice(),
            [Effect::RemoveCleanAutomationWorktrees { scope: Some(s), .. }] if *s == nightly
        ));
    }
}
