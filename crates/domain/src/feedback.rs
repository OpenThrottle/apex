//! Feedback on apex itself: a bug report or a feature request filed from the app.

use serde::{Deserialize, Serialize};

/// Where feedback is filed, as `(owner, name)`. Defined once; never chosen by a client.
pub const FEEDBACK_REPO: (&str, &str) = ("OpenThrottle", "apex");

/// What sort of feedback it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FeedbackKind {
    Bug,
    Feature,
}

impl FeedbackKind {
    /// The label the issue carries on GitHub.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Feature => "enhancement",
        }
    }
}

/// Feedback to file (`feedback.file`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewFeedback {
    pub kind: FeedbackKind,
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Append the app version, OS and build commit to the body.
    #[serde(default)]
    pub include_diagnostics: bool,
}

/// The issue feedback became.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiledFeedback {
    pub number: u64,
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_carry_their_github_label() {
        assert_eq!(FeedbackKind::Bug.label(), "bug");
        assert_eq!(FeedbackKind::Feature.label(), "enhancement");
        assert_eq!(FEEDBACK_REPO, ("OpenThrottle", "apex"));
    }
}
