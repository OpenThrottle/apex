//! A stack of pull requests (plan 01a2a1b0): each one's base branch is the head branch of the one
//! under it. The stack is read from the forge's own listing, so it is the same for a stack the
//! loop made and for one made by hand: nothing here knows who opened a layer.

use serde::{Deserialize, Serialize};

use crate::{
    PullRequestChecksState, PullRequestVerdict, RepositoryPullRequest, RepositoryPullRequestState,
};

/// One layer of a stack.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackLayer {
    pub number: u64,
    pub title: String,
    /// The branch the layer asks to merge.
    pub branch: String,
    /// The branch it asks to merge into: the layer under it, or the stack's base.
    pub base: String,
    pub url: String,
    #[serde(default)]
    pub draft: Option<bool>,
    #[serde(default)]
    pub checks: Option<PullRequestChecksState>,
    #[serde(default)]
    pub review: Option<PullRequestVerdict>,
}

/// The stack a pull request belongs to: bottom layer first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStack {
    pub layers: Vec<StackLayer>,
    /// The number of the pull request the stack was read for.
    pub current: u64,
}

impl PullRequestStack {
    /// The stack `number` belongs to among `pulls`, or `None` when it stands alone. Only open
    /// pull requests whose branch is on the repository's own remote count. Where a branch has two
    /// pull requests stacked on it, the lowest number is followed.
    #[must_use]
    pub fn build(pulls: &[RepositoryPullRequest], number: u64) -> Option<Self> {
        let open = |pull: &&RepositoryPullRequest| {
            pull.state == RepositoryPullRequestState::Open && pull.from_fork != Some(true)
        };
        let own = pulls.iter().find(|p| p.number == number).filter(open)?;
        let mut layers = vec![own];
        // Down: the open pull request whose head is this one's base.
        while let Some(first) = layers.first().copied() {
            let Some(base) = first.base.as_deref() else {
                break;
            };
            let below = pulls
                .iter()
                .filter(open)
                .filter(|p| p.branch == base && p.base.as_deref() != Some(&first.branch))
                .filter(|p| !layers.iter().any(|l| l.number == p.number))
                .min_by_key(|p| p.number);
            match below {
                Some(below) => layers.insert(0, below),
                None => break,
            }
        }
        // Up: the open pull requests that ask to merge into this one's head.
        while let Some(last) = layers.last().copied() {
            let above = pulls
                .iter()
                .filter(open)
                .filter(|p| p.base.as_deref() == Some(last.branch.as_str()))
                .filter(|p| !layers.iter().any(|l| l.number == p.number))
                .min_by_key(|p| p.number);
            match above {
                Some(above) => layers.push(above),
                None => break,
            }
        }
        if layers.len() < 2 {
            return None;
        }
        Some(Self {
            layers: layers
                .into_iter()
                .map(|p| StackLayer {
                    number: p.number,
                    title: p.title.clone(),
                    branch: p.branch.clone(),
                    base: p.base.clone().unwrap_or_default(),
                    url: p.url.clone(),
                    draft: p.draft,
                    checks: p.checks,
                    review: p.review,
                })
                .collect(),
            current: number,
        })
    }

    /// The branch the bottom layer merges into: where each layer lands as the ones under it merge.
    #[must_use]
    pub fn base(&self) -> &str {
        self.layers.first().map_or("", |l| l.base.as_str())
    }
}

/// How one layer came out of a stack action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StackLayerStatus {
    /// Merged.
    Merged,
    /// Rebased and pushed.
    Rebased,
    /// Rebase: already on its base, nothing pushed.
    UpToDate,
    /// Rebase: the layer conflicts with its base; it and every layer above were left as they were.
    Conflict,
    /// The forge or git refused it; it and every layer above were left as they were.
    Failed,
    /// Not tried, because a layer under it stopped the action.
    NotAttempted,
}

/// One layer's part of a stack action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackLayerResult {
    pub number: u64,
    pub status: StackLayerStatus,
    /// Why, for a layer that did not go through; for one that did, what happened to it.
    #[serde(default)]
    pub detail: Option<String>,
    /// The files that conflicted, for a conflict.
    #[serde(default)]
    pub files: Vec<String>,
}

/// What a Merge stack or Rebase stack did, layer by layer, bottom first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StackActionResult {
    pub layers: Vec<StackLayerResult>,
    /// The first layer that stopped the action, if one did.
    #[serde(default)]
    pub stopped_at: Option<u64>,
}

impl StackActionResult {
    /// One line for the whole action.
    #[must_use]
    pub fn summary(&self, verb: &str) -> String {
        let done = self
            .layers
            .iter()
            .filter(|l| {
                matches!(
                    l.status,
                    StackLayerStatus::Merged
                        | StackLayerStatus::Rebased
                        | StackLayerStatus::UpToDate
                )
            })
            .count();
        match self.stopped_at {
            Some(number) => format!(
                "{verb} stopped at #{number}: {done} of {} layers went through",
                self.layers.len()
            ),
            None => format!("{verb}: all {} layers went through", self.layers.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(number: u64, branch: &str, base: &str) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number,
            title: format!("Layer {number}"),
            branch: branch.to_owned(),
            base: Some(base.to_owned()),
            ..RepositoryPullRequest::default()
        }
    }

    #[test]
    fn a_stack_is_found_from_any_layer() {
        let pulls = vec![
            pull(3, "c", "b"),
            pull(1, "a", "main"),
            pull(2, "b", "a"),
            pull(9, "other", "main"),
        ];
        for from in [1, 2, 3] {
            let stack = PullRequestStack::build(&pulls, from).expect("a stack");
            let numbers: Vec<u64> = stack.layers.iter().map(|l| l.number).collect();
            assert_eq!(numbers, [1, 2, 3], "from #{from}");
            assert_eq!(stack.current, from);
            assert_eq!(stack.base(), "main");
        }
        assert_eq!(PullRequestStack::build(&pulls, 9), None);
    }

    #[test]
    fn merged_closed_and_fork_pull_requests_are_not_layers() {
        let mut merged = pull(1, "a", "main");
        merged.state = RepositoryPullRequestState::Merged;
        let mut fork = pull(3, "c", "b");
        fork.from_fork = Some(true);
        let pulls = vec![merged, pull(2, "b", "a"), fork];
        assert_eq!(PullRequestStack::build(&pulls, 2), None);
    }

    #[test]
    fn a_loop_of_bases_ends() {
        let pulls = vec![pull(1, "a", "b"), pull(2, "b", "a")];
        let stack = PullRequestStack::build(&pulls, 1).expect("a stack");
        assert_eq!(stack.layers.len(), 2);
    }
}
