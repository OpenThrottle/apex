//! `feedback.file`: a bug report or feature request filed against apex's own repository.

use ot_api::domain::{FEEDBACK_REPO, FiledFeedback, NewFeedback, NewIssue};
use ot_api::{ApiError, RpcResult};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::issues::issue_error;

/// The build's commit, when whatever built it set `OT_BUILD_COMMIT`.
const BUILD_COMMIT: Option<&str> = option_env!("OT_BUILD_COMMIT");

/// The fenced block a body gains with diagnostics: the app version, the OS and the commit. No
/// paths, repository names or content.
fn diagnostics_block(version: &str, os: &str, commit: Option<&str>) -> String {
    let mut block = format!("```\nOpenThrottle: {version}\nOS: {os}\n");
    if let Some(commit) = commit.map(str::trim).filter(|commit| !commit.is_empty()) {
        block.push_str(&format!("Commit: {commit}\n"));
    }
    block.push_str("```");
    block
}

/// The body to file: the user's text, then the diagnostics block when asked.
fn feedback_body(body: &str, diagnostics: Option<&str>) -> String {
    match (body.trim(), diagnostics) {
        ("", Some(block)) => block.to_owned(),
        (text, Some(block)) => format!("{text}\n\n{block}"),
        (text, None) => text.to_owned(),
    }
}

/// The OS and its version, for example `macOS 15.1 (aarch64)`.
async fn os_description() -> String {
    let arch = std::env::consts::ARCH;
    let version = match std::env::consts::OS {
        "macos" => tokio::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .await
            .ok()
            .filter(|out| out.status.success())
            .map(|out| format!("macOS {}", String::from_utf8_lossy(&out.stdout).trim())),
        "linux" => tokio::fs::read_to_string("/etc/os-release")
            .await
            .ok()
            .and_then(|text| {
                text.lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))
                    .map(|name| name.trim_matches('"').to_owned())
            }),
        _ => None,
    };
    format!(
        "{} ({arch})",
        version.unwrap_or_else(|| std::env::consts::OS.to_owned())
    )
}

impl Service {
    pub(crate) async fn feedback_file(&self, feedback: NewFeedback) -> RpcResult<FiledFeedback> {
        self.local_only("file feedback")?;
        let title = feedback.title.trim();
        if title.is_empty() {
            return Err(ApiError::Invalid("feedback needs a title".to_owned()).into());
        }
        let block = if feedback.include_diagnostics {
            Some(diagnostics_block(
                ot_api::version::version_str(),
                &os_description().await,
                BUILD_COMMIT,
            ))
        } else {
            None
        };
        let issue = NewIssue {
            title: title.to_owned(),
            body: feedback_body(&feedback.body, block.as_deref()),
            labels: vec![feedback.kind.label().to_owned()],
            assignees: Vec::new(),
        };
        let (owner, name) = FEEDBACK_REPO;
        let tracker = self.issues.github_tracker_for(&format!("{owner}/{name}"));
        let filed = ot_issues::file_feedback(tracker.as_ref(), &issue, &CancellationToken::new())
            .await
            .map_err(issue_error)?;
        let number = filed
            .key
            .trim_start_matches('#')
            .parse()
            .unwrap_or_default();
        Ok(FiledFeedback {
            number,
            url: filed.url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_hold_only_version_os_and_commit() {
        let block = diagnostics_block("1.2.3", "macOS 15.1 (aarch64)", Some("abc123"));
        assert_eq!(
            block,
            "```\nOpenThrottle: 1.2.3\nOS: macOS 15.1 (aarch64)\nCommit: abc123\n```"
        );
        assert!(!diagnostics_block("1", "x", None).contains("Commit"));
        assert_eq!(feedback_body("It broke. ", None), "It broke.");
        assert_eq!(
            feedback_body("It broke.", Some("```\nd\n```")),
            "It broke.\n\n```\nd\n```"
        );
    }
}
