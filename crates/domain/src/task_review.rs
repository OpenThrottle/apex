//! Reviewing a task's work (plan 01a263bd): the rounds of review, the reviewer's line comments on
//! its commits, and the message that sends them to the agent.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{MessageId, StatusParseError, TaskId, TaskReviewCommentId, TaskReviewId, UnixMillis};

/// Where a round of review stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskReviewState {
    /// At the gate: the task's work waits for the reviewer.
    Awaiting,
    /// The reviewer sent comments and the agent has not answered them yet.
    ChangesRequested,
    /// The agent answered the comments.
    Addressed,
    /// The reviewer let the work through.
    Approved,
}

impl TaskReviewState {
    pub const ALL: [Self; 4] = [
        Self::Awaiting,
        Self::ChangesRequested,
        Self::Addressed,
        Self::Approved,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Awaiting => "AWAITING",
            Self::ChangesRequested => "CHANGES_REQUESTED",
            Self::Addressed => "ADDRESSED",
            Self::Approved => "APPROVED",
        }
    }
}

impl FromStr for TaskReviewState {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|state| state.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

/// A task's unresolved round: `Awaiting` or `ChangesRequested`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenTaskReview {
    pub state: TaskReviewState,
    pub round_id: TaskReviewId,
}

/// One round of a task's review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReviewRound {
    pub id: TaskReviewId,
    pub task_id: TaskId,
    pub state: TaskReviewState,
    /// The plan message that carried its comments to the agent.
    #[serde(default)]
    pub message_id: Option<MessageId>,
    /// What the agent answered.
    #[serde(default)]
    pub reply: Option<String>,
    pub created_at: UnixMillis,
    #[serde(default)]
    pub resolved_at: Option<UnixMillis>,
}

/// Which file a comment's line number counts in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewSide {
    /// The file before the commit: a removed line.
    Old,
    /// The file after the commit: an added or unchanged line.
    New,
}

impl ReviewSide {
    pub const ALL: [Self; 2] = [Self::Old, Self::New];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Old => "OLD",
            Self::New => "NEW",
        }
    }
}

impl FromStr for ReviewSide {
    type Err = StatusParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|side| side.as_str() == s)
            .ok_or_else(|| StatusParseError::new(s.to_owned()))
    }
}

impl fmt::Display for ReviewSide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The most a review comment's text may hold, in bytes once trimmed. A longer one is refused, and
/// the quoted line is cut to it.
pub const MAX_TASK_REVIEW_COMMENT_BYTES: usize = 16 * 1024;

/// A comment to write on one line of one of a task's commits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTaskReviewComment {
    /// The full sha of the commit it is about.
    pub commit_sha: String,
    /// The file, relative to the repository root.
    pub path: String,
    pub side: ReviewSide,
    /// 1-based, in the file `side` names.
    pub line: u32,
    /// The line's text, to quote.
    pub line_text: String,
    pub body: String,
}

/// A comment on one line of one of a task's commits. A commit never changes, so the line never
/// moves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReviewComment {
    pub id: TaskReviewCommentId,
    pub task_id: TaskId,
    /// The review round it was sent in. None for a draft, which can still be edited or deleted.
    #[serde(default)]
    pub round_id: Option<TaskReviewId>,
    pub commit_sha: String,
    pub path: String,
    pub side: ReviewSide,
    pub line: u32,
    pub line_text: String,
    pub body: String,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// One comment as a review writes it: the place and the line quoted, then the comment.
///
/// ```text
/// > src/main.rs:13
/// >     log();
/// What does this log for?
/// ```
///
/// A removed line has the old file's number and "(removed line)" after it; with several repositories
/// the repository's name follows ("(in apex)"), since the same path can be in each.
#[must_use]
pub fn comment_block(
    path: &str,
    line: u32,
    removed: bool,
    repository: Option<&str>,
    line_text: &str,
    comment: &str,
) -> String {
    let mut place = format!("{path}:{line}");
    match (removed, repository) {
        (true, Some(name)) => place.push_str(&format!(" (removed line, in {name})")),
        (true, None) => place.push_str(" (removed line)"),
        (false, Some(name)) => place.push_str(&format!(" (in {name})")),
        (false, None) => {}
    }
    format!("> {place}\n> {line_text}\n{}", comment.trim())
}

/// The message that sends a task's comments to its agent: which commit they are on, then a
/// [`comment_block`] for each, in the order given. Comments on several commits are said to be, and
/// each commit's begin with its name.
#[must_use]
pub fn review_message(comments: &[TaskReviewComment]) -> String {
    let short = |sha: &str| sha.get(..12).unwrap_or(sha).to_owned();
    let mut commits: Vec<&str> = Vec::new();
    for comment in comments {
        if !commits.contains(&comment.commit_sha.as_str()) {
            commits.push(&comment.commit_sha);
        }
    }
    let names: Vec<String> = commits.iter().map(|sha| short(sha)).collect();
    let mut message = format!(
        "Review comments on your {} {} for this task. Address every one.",
        if names.len() > 1 { "commits" } else { "commit" },
        names.join(", ")
    );
    let mut on = None;
    for comment in comments {
        message.push_str("\n\n");
        if names.len() > 1 && on != Some(&comment.commit_sha) {
            on = Some(&comment.commit_sha);
            message.push_str(&format!("On commit {}:\n\n", short(&comment.commit_sha)));
        }
        message.push_str(&comment_block(
            &comment.path,
            comment.line,
            comment.side == ReviewSide::Old,
            None,
            &comment.line_text,
            &comment.body,
        ));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(sha: char, side: ReviewSide, line: u32, body: &str) -> TaskReviewComment {
        TaskReviewComment {
            id: TaskReviewCommentId::new_v7(),
            task_id: TaskId::new_v7(),
            round_id: None,
            commit_sha: sha.to_string().repeat(40),
            path: "src/a.rs".to_owned(),
            side,
            line,
            line_text: "let x = 1;".to_owned(),
            body: body.to_owned(),
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    #[test]
    fn a_batch_names_its_commit_then_quotes_each_line() {
        let batch = [
            comment('a', ReviewSide::New, 12, "Why? "),
            comment('a', ReviewSide::Old, 3, "Keep it."),
        ];
        assert_eq!(
            review_message(&batch),
            "Review comments on your commit aaaaaaaaaaaa for this task. Address every one.\n\n\
             > src/a.rs:12\n> let x = 1;\nWhy?\n\n\
             > src/a.rs:3 (removed line)\n> let x = 1;\nKeep it."
        );
    }

    #[test]
    fn a_batch_on_two_commits_says_which_each_is_on() {
        let batch = [
            comment('a', ReviewSide::New, 1, "One."),
            comment('b', ReviewSide::New, 2, "Two."),
        ];
        let message = review_message(&batch);
        assert!(message.starts_with("Review comments on your commits aaaaaaaaaaaa, bbbbbbbbbbbb "));
        assert!(message.contains("On commit bbbbbbbbbbbb:\n\n> src/a.rs:2\n"));
    }
}
