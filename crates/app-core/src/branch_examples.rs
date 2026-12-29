//! What the branch naming setting gives a new branch (plan 01a2bf4f, decision 11): the examples
//! Settings › Worktrees shows under it.

use ot_client::domain::{BranchNaming, SettingSource, WorktreeSettings};

/// One example, for a thread, a loop run or both.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeBranchExampleView {
    /// "Example thread", "Example loop run", or "Example" when they are named alike.
    pub label: String,
    /// `fix/flaky-login-01a2bf4f`.
    pub name: String,
    /// What the example cannot say; empty for most.
    pub note: String,
}

/// The start of a made-up id, as a branch ends in its thread's or plan's.
const ID: &str = "01a2bf4f";

/// Examples for the work "Fix the flaky login test". `prefix_source` says whether anyone set the
/// branch prefix, which a thread uses only then.
pub(crate) fn branch_examples(
    settings: &WorktreeSettings,
    prefix_source: SettingSource,
) -> Vec<WorktreeBranchExampleView> {
    let thread = settings.thread_branch_prefix(prefix_source);
    let run = &settings.branch_prefix;
    let (thread, run) = if settings.asks_for_branch_name() {
        match settings.branch_naming {
            BranchNaming::Semantic => {
                let name = format!("fix/flaky-login-{ID}");
                (name.clone(), name)
            }
            BranchNaming::Custom => {
                return vec![WorktreeBranchExampleView {
                    label: "Example".to_owned(),
                    name: "ms/login/fix-redirect".to_owned(),
                    note: "The real name follows your instructions.".to_owned(),
                }];
            }
            BranchNaming::Generated | BranchNaming::StaticPrefix => (
                format!("{thread}fix-flaky-login-{ID}"),
                format!("{run}fix-flaky-login-{ID}"),
            ),
        }
    } else {
        let thread = if thread.is_empty() { "chat-" } else { thread };
        (
            format!("{thread}{ID}"),
            format!("{run}fix-the-flaky-login-test-{ID}"),
        )
    };
    let example = |label: &str, name: String| WorktreeBranchExampleView {
        label: label.to_owned(),
        name,
        note: String::new(),
    };
    if thread == run {
        vec![example("Example", run)]
    } else {
        vec![
            example("Example thread", thread),
            example("Example loop run", run),
        ]
    }
}

/// What the branch prefix does under a naming mode.
pub(crate) const fn prefix_description(naming: BranchNaming) -> &'static str {
    match naming {
        BranchNaming::Generated | BranchNaming::StaticPrefix => {
            "For example, team or team/ produces team/add-search. Until you set one, threads use chat/ and loop runs ot/. Leave empty for no prefix."
        }
        BranchNaming::Semantic | BranchNaming::Custom => {
            "Used only when a name falls back to the static one. Until you set one, threads use chat/ and loop runs ot/."
        }
    }
}
