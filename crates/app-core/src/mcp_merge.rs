//! "Merge N duplicate servers" (OT plan 01a29ee7): the action on a repository's Agent setup and on
//! Settings › MCP servers that folds copies left by earlier imports (`datadog`, `datadog-2`,
//! `datadog-3`) into one.
//!
//! The daemon decides what is a copy (`mcp.findDuplicates`); this model only asks, once the
//! servers have loaded and after every change, and shows the action while there is something to
//! merge. Opening it lists what is kept and what is removed, and what is left alone because the
//! copies differ; "Merge" sends `mcp.mergeDuplicates`. Nothing merges by itself.

use ot_client::McpDuplicates;

use crate::client::ClientFailure;
use crate::effect::Effect;

/// One set of copies, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpMergeSetView {
    /// "datadog": the server that stays.
    pub kept: String,
    /// "Removes datadog-2 and datadog-3".
    pub removes: String,
    /// "Turned on for 1 repository" when a removed copy carries a setting over; else `None`.
    pub carries: Option<String>,
}

/// The merge action and its confirmation, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpMergeView {
    /// There is something to merge: draw the action. Otherwise draw nothing.
    pub available: bool,
    /// "Merge 2 duplicate servers".
    pub action_label: String,
    /// The list of what will happen is open.
    pub open: bool,
    /// "These servers are copies of one another. Each set keeps the first and removes the rest."
    pub hint: String,
    pub sets: Vec<McpMergeSetView>,
    /// "Left alone: github and github-work differ in secrets."
    pub differing: Vec<String>,
    /// "Merge 2 servers", on the open list's button.
    pub confirm_label: String,
    pub cancel_label: String,
    pub merging: bool,
    pub error: Option<String>,
    /// "Merged 2 duplicate servers."
    pub notice: Option<String>,
}

/// What the user can do. Sent as `McpInput::Merge`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpMergeInput {
    /// The action: list what a merge would do.
    Open,
    Close,
    /// "Merge N servers".
    Confirm,
}

/// What can happen to the merge action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpMergeEvent {
    Found { found: McpDuplicates },
    FindFailed { failure: ClientFailure },
    Merged { merged: McpDuplicates },
    MergeFailed { failure: ClientFailure },
}

#[derive(Debug, Default)]
pub struct McpMerge {
    found: McpDuplicates,
    finding: bool,
    open: bool,
    merging: bool,
    error: Option<String>,
    notice: Option<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

impl McpMerge {
    /// The servers loaded or changed: ask again, one question at a time.
    pub(crate) fn find(&mut self) -> Vec<Effect> {
        if self.finding || self.merging {
            return Vec::new();
        }
        self.finding = true;
        vec![Effect::FindMcpDuplicates]
    }

    /// Nothing can be asked offline: forget what was found.
    pub(crate) fn offline(&mut self) {
        self.finding = false;
        self.merging = false;
        self.open = false;
    }

    pub(crate) fn input(&mut self, input: McpMergeInput, blocked: bool) -> Vec<Effect> {
        match input {
            McpMergeInput::Open => {
                self.open = !self.found.sets.is_empty();
                self.error = None;
                self.notice = None;
                Vec::new()
            }
            McpMergeInput::Close => {
                self.open = false;
                self.error = None;
                Vec::new()
            }
            McpMergeInput::Confirm => {
                if blocked || self.merging || self.found.sets.is_empty() {
                    return Vec::new();
                }
                self.merging = true;
                self.error = None;
                vec![Effect::MergeMcpDuplicates]
            }
        }
    }

    pub(crate) fn update(&mut self, event: McpMergeEvent) -> Vec<Effect> {
        match event {
            McpMergeEvent::Found { found } => {
                self.finding = false;
                if found.sets.is_empty() {
                    self.open = false;
                }
                self.found = found;
            }
            McpMergeEvent::FindFailed { .. } => {
                // Not worth a banner: the action just stays as it was.
                self.finding = false;
            }
            McpMergeEvent::Merged { merged } => {
                self.merging = false;
                self.open = false;
                self.found = McpDuplicates::default();
                self.notice = Some(format!(
                    "Merged {}.",
                    plural(merged.removable(), "duplicate server", "duplicate servers")
                ));
                // The change event reads the list again, which asks again.
            }
            McpMergeEvent::MergeFailed { failure } => {
                self.merging = false;
                self.error = Some(
                    failure
                        .display()
                        .unwrap_or_else(|| "The servers could not be merged.".to_owned()),
                );
            }
        }
        Vec::new()
    }

    #[must_use]
    pub fn view(&self, blocked: bool) -> McpMergeView {
        let removable = self.found.removable();
        let sets = self
            .found
            .sets
            .iter()
            .map(|set| {
                let removed: Vec<String> = set
                    .removed
                    .iter()
                    .map(|copy| copy.name.as_str().to_owned())
                    .collect();
                let carried = set
                    .removed
                    .iter()
                    .flat_map(|copy| copy.enabled_for.iter())
                    .filter(|repo| !set.kept.enabled_for.contains(repo))
                    .collect::<std::collections::BTreeSet<_>>()
                    .len();
                let global = set.removed.iter().any(|copy| copy.enabled_globally)
                    && !set.kept.enabled_globally;
                let carries = match (carried, global) {
                    (0, false) => None,
                    (0, true) => Some("Stays on everywhere".to_owned()),
                    (n, false) => Some(format!(
                        "Stays on for {}",
                        plural(n, "repository", "repositories")
                    )),
                    (n, true) => Some(format!(
                        "Stays on everywhere and for {}",
                        plural(n, "more repository", "more repositories")
                    )),
                };
                McpMergeSetView {
                    kept: set.kept.name.as_str().to_owned(),
                    removes: format!("Removes {}", list(&removed)),
                    carries,
                }
            })
            .collect();
        let differing = self
            .found
            .differing
            .iter()
            .map(|set| {
                let names: Vec<String> = set.names.iter().map(|n| n.as_str().to_owned()).collect();
                format!(
                    "Left alone: {} differ in {}.",
                    list(&names),
                    list(&set.differs_in)
                )
            })
            .collect();
        McpMergeView {
            available: removable > 0 && !blocked,
            action_label: format!(
                "Merge {}",
                plural(removable, "duplicate server", "duplicate servers")
            ),
            open: self.open && removable > 0,
            hint: "These servers run the same thing with the same settings. Each set keeps the \
                   first server and removes the rest, and it stays on wherever a copy was on."
                .to_owned(),
            sets,
            differing,
            confirm_label: if self.merging {
                "Merging\u{2026}".to_owned()
            } else {
                format!("Merge {}", plural(removable, "server", "servers"))
            },
            cancel_label: "Cancel".to_owned(),
            merging: self.merging,
            error: self.error.clone(),
            notice: self.notice.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{McpInstanceId, McpName, RepositoryId};
    use ot_client::{McpCopy, McpDifferingSet, McpDuplicateSet};

    use super::*;

    fn copy(name: &str, enabled_for: Vec<RepositoryId>) -> McpCopy {
        McpCopy {
            id: McpInstanceId::new_v7(),
            name: name.parse::<McpName>().unwrap_or_else(|_| unreachable!()),
            enabled_for,
            enabled_globally: false,
        }
    }

    fn found() -> McpDuplicates {
        McpDuplicates {
            sets: vec![McpDuplicateSet {
                kept: copy("datadog", Vec::new()),
                removed: vec![
                    copy("datadog-2", vec![RepositoryId::new_v7()]),
                    copy("datadog-3", Vec::new()),
                ],
            }],
            differing: vec![McpDifferingSet {
                names: vec![
                    "github"
                        .parse::<McpName>()
                        .unwrap_or_else(|_| unreachable!()),
                    "github-work"
                        .parse::<McpName>()
                        .unwrap_or_else(|_| unreachable!()),
                ],
                differs_in: vec!["secrets".to_owned()],
            }],
        }
    }

    #[test]
    fn nothing_to_merge_draws_no_action() {
        let model = McpMerge::default();
        assert!(!model.view(false).available);
    }

    #[test]
    fn the_action_counts_the_servers_it_removes_and_lists_them_before_it_runs() {
        let mut model = McpMerge::default();
        model.update(McpMergeEvent::Found { found: found() });
        let view = model.view(false);
        assert!(view.available);
        assert_eq!(view.action_label, "Merge 2 duplicate servers");
        assert!(!view.open, "listing waits for the click");
        assert_eq!(model.input(McpMergeInput::Open, false), []);
        let view = model.view(false);
        assert!(view.open);
        assert_eq!(view.sets[0].kept, "datadog");
        assert_eq!(view.sets[0].removes, "Removes datadog-2 and datadog-3");
        assert_eq!(
            view.sets[0].carries.as_deref(),
            Some("Stays on for 1 repository")
        );
        assert_eq!(
            view.differing,
            ["Left alone: github and github-work differ in secrets."]
        );
    }

    #[test]
    fn confirming_sends_one_merge_and_a_second_click_is_ignored() {
        let mut model = McpMerge::default();
        model.update(McpMergeEvent::Found { found: found() });
        model.input(McpMergeInput::Open, false);
        assert_eq!(
            model.input(McpMergeInput::Confirm, false),
            [Effect::MergeMcpDuplicates]
        );
        assert!(model.input(McpMergeInput::Confirm, false).is_empty());
        model.update(McpMergeEvent::Merged { merged: found() });
        let view = model.view(false);
        assert!(!view.available && !view.open);
        assert_eq!(view.notice.as_deref(), Some("Merged 2 duplicate servers."));
    }

    #[test]
    fn a_blocked_app_neither_offers_nor_sends_a_merge() {
        let mut model = McpMerge::default();
        model.update(McpMergeEvent::Found { found: found() });
        assert!(!model.view(true).available);
        assert!(model.input(McpMergeInput::Confirm, true).is_empty());
    }

    #[test]
    fn a_failed_merge_says_so_and_keeps_the_list() {
        let mut model = McpMerge::default();
        model.update(McpMergeEvent::Found { found: found() });
        model.input(McpMergeInput::Open, false);
        model.input(McpMergeInput::Confirm, false);
        model.update(McpMergeEvent::MergeFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "disk full"),
        });
        let view = model.view(false);
        assert!(view.open && !view.merging);
        assert!(view.error.is_some());
    }

    #[test]
    fn asking_is_one_question_at_a_time() {
        let mut model = McpMerge::default();
        assert_eq!(model.find(), [Effect::FindMcpDuplicates]);
        assert!(model.find().is_empty());
        model.update(McpMergeEvent::FindFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "x"),
        });
        assert_eq!(model.find(), [Effect::FindMcpDuplicates]);
    }
}
