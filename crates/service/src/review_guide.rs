//! Review guides (plan 01a2a1b0): the saved background-text agent reads a pull request and writes
//! an ordered tour of its hunks, kept with the head commit it was written for.
//!
//! ```text
//! pullRequests.generateGuide ── pullRequests.get ──▶ numbered diff ──▶ agent ──▶ JSON
//!                                                                            │ steps naming no
//!                                                                            ▼ real hunk dropped
//!                                         store (per repository, number, head sha) ◀── ReviewGuide
//! ```

use std::time::Duration;

use jsonrpsee::core::RpcResult;
use ot_api::ApiError;
use ot_api::domain::{PullRequestDetail, RepositoryId, ReviewGuide, ReviewGuideStep, UnixMillis};
use ot_textgen::{Prompt, TextKind, clean};
use serde::Deserialize;

use crate::Service;
use crate::rpc::store_error;

/// How long the agent may take: it reads a whole diff.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The most characters of the diff the agent is given; a larger one loses its last files.
const DIFF_MAX_CHARS: usize = 60_000;
/// The most characters of the description the agent is given.
const DESCRIPTION_MAX_CHARS: usize = 4_000;
/// The most steps a guide keeps.
const STEPS_MAX: usize = 60;
/// The longest line a step's text may have.
const LINE_MAX: usize = 300;

/// How many hunks a unified patch has.
fn hunk_count(patch: &str) -> u32 {
    u32::try_from(patch.lines().filter(|l| l.starts_with("@@")).count()).unwrap_or(u32::MAX)
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The message to the agent: the pull request and its diff, each file's hunks numbered from 1.
pub(crate) fn request(detail: &PullRequestDetail) -> String {
    let mut out = format!(
        "Write the review guide for pull request #{}.\n\n<material>\n",
        detail.number
    );
    out.push_str(&format!("Title: {}\n", detail.title.trim()));
    if let Some(description) = detail
        .description
        .as_deref()
        .filter(|d| !d.trim().is_empty())
    {
        out.push_str(&format!(
            "\nDescription:\n{}\n",
            cut(description.trim(), DESCRIPTION_MAX_CHARS)
        ));
    }
    let mut left = DIFF_MAX_CHARS;
    for file in &detail.files {
        let Some(patch) = file.patch.as_deref().filter(|p| !p.trim().is_empty()) else {
            out.push_str(&format!("\n### {} (no diff given)\n", file.path));
            continue;
        };
        if left == 0 {
            out.push_str(&format!(
                "\n### {} (left out: the diff is large)\n",
                file.path
            ));
            continue;
        }
        out.push_str(&format!("\n### {}\n", file.path));
        let mut hunk = 0;
        for line in patch.lines() {
            if line.starts_with("@@") {
                hunk += 1;
                out.push_str(&format!("[hunk {hunk}] "));
            }
            let line = cut(line, 400);
            left = left.saturating_sub(line.chars().count() + 1);
            out.push_str(&line);
            out.push('\n');
            if left == 0 {
                out.push_str("[the rest of this diff is left out]\n");
                break;
            }
        }
    }
    out.push_str("</material>");
    out
}

#[derive(Deserialize)]
struct RawGuide {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
struct RawStep {
    path: String,
    hunk: u32,
    #[serde(default)]
    why: String,
    #[serde(default, rename = "lookClosely", alias = "look_closely")]
    look_closely: Option<String>,
}

fn line(text: &str) -> String {
    cut(
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .as_str(),
        LINE_MAX,
    )
}

/// The agent's JSON as a guide's summary and steps. A step naming a file the pull request does not
/// change, or a hunk the file does not have, is dropped, and so is a repeat of a hunk.
///
/// # Errors
/// Why the answer is unusable: it is not the JSON asked for, or no step is left.
pub(crate) fn parse(
    raw: &str,
    detail: &PullRequestDetail,
) -> Result<(String, Vec<ReviewGuideStep>), String> {
    let guide: RawGuide = serde_json::from_str(raw)
        .map_err(|err| format!("the agent's guide was not the JSON asked for: {err}"))?;
    let mut steps: Vec<ReviewGuideStep> = Vec::new();
    for step in guide.steps {
        let hunks = detail
            .files
            .iter()
            .find(|f| f.path == step.path)
            .and_then(|f| f.patch.as_deref())
            .map_or(0, hunk_count);
        let seen = steps
            .iter()
            .any(|s| s.path == step.path && s.hunk == step.hunk);
        if step.hunk == 0 || step.hunk > hunks || seen {
            continue;
        }
        let look = step
            .look_closely
            .map(|text| line(&text))
            .filter(|text| !text.is_empty() && !text.eq_ignore_ascii_case("null"));
        steps.push(ReviewGuideStep {
            path: step.path,
            hunk: step.hunk,
            why: line(&step.why),
            look_closely: look,
        });
        if steps.len() == STEPS_MAX {
            break;
        }
    }
    if steps.is_empty() {
        return Err("the agent's guide named no hunk of this pull request".to_owned());
    }
    Ok((line(&guide.summary), steps))
}

impl Service {
    pub(crate) async fn pull_requests_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<Option<ReviewGuide>> {
        self.store
            .latest_pull_request_review_guide(repository_id, number)
            .await
            .map_err(store_error)
    }

    pub(crate) async fn pull_requests_generate_guide(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<ReviewGuide> {
        let invalid =
            |why: String| -> jsonrpsee::types::ErrorObjectOwned { ApiError::Invalid(why).into() };
        let detail = self.pull_requests_get(repository_id, number).await?;
        let head = detail
            .head
            .as_ref()
            .and_then(|head| head.sha.clone())
            .filter(|sha| !sha.trim().is_empty())
            .ok_or_else(|| {
                invalid("the forge did not say which commit the pull request is at".to_owned())
            })?;
        if detail.files.iter().all(|f| f.patch.is_none()) {
            return Err(invalid(
                "the forge gave no diff for this pull request to write a guide from".to_owned(),
            ));
        }
        let generator = self
            .saved_generator()
            .await
            .map_err(|why| invalid(format!("no guide written: {why}")))?;
        let kind = TextKind::ReviewGuide;
        let prompt = Prompt {
            kind,
            system: kind.instructions().to_owned(),
            user: request(&detail),
        };
        let answer = tokio::time::timeout(TIMEOUT, generator.complete(&prompt))
            .await
            .map_err(|_| {
                invalid(format!(
                    "{} took longer than {TIMEOUT:?}",
                    generator.label()
                ))
            })?
            .map_err(|err| invalid(err.to_string()))?;
        let json = clean(kind, &answer)
            .ok_or_else(|| invalid("the agent's answer held no guide".to_owned()))?;
        let (summary, steps) = parse(&json, &detail).map_err(invalid)?;
        let guide = ReviewGuide {
            repository_id,
            number,
            head_sha: head,
            generator: generator.label(),
            summary,
            steps,
            created_at: UnixMillis::now(),
        };
        self.store
            .save_pull_request_review_guide(&guide)
            .await
            .map_err(store_error)?;
        Ok(guide)
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::{PullRequestFile, PullRequestRef};

    use super::*;

    fn detail() -> PullRequestDetail {
        PullRequestDetail {
            awaiting_runs: None,
            number: 9,
            title: "Fix the crash".to_owned(),
            head: Some(PullRequestRef {
                name: "fix".to_owned(),
                sha: Some("abc".to_owned()),
            }),
            files: vec![PullRequestFile {
                path: "src/a.rs".to_owned(),
                patch: Some("@@ -1,1 +1,2 @@\n a\n+b\n@@ -9,1 +10,2 @@\n x\n+y\n".to_owned()),
                ..PullRequestFile::default()
            }],
            ..PullRequestDetail::default()
        }
    }

    #[test]
    fn the_request_numbers_each_files_hunks() {
        let text = request(&detail());
        assert!(text.contains("### src/a.rs"));
        assert!(text.contains("[hunk 1] @@ -1,1 +1,2 @@"));
        assert!(text.contains("[hunk 2] @@ -9,1 +10,2 @@"));
        assert!(text.ends_with("</material>"));
    }

    #[test]
    fn steps_for_hunks_that_do_not_exist_are_dropped() -> Result<(), String> {
        let raw = r#"{"summary":"  Fixes\nit ","steps":[
            {"path":"src/a.rs","hunk":2,"why":"the fix","lookClosely":"the index"},
            {"path":"src/a.rs","hunk":2,"why":"again","lookClosely":null},
            {"path":"src/a.rs","hunk":3,"why":"none"},
            {"path":"src/gone.rs","hunk":1,"why":"none"},
            {"path":"src/a.rs","hunk":1,"why":"setup","lookClosely":"null"}]}"#;
        let (summary, steps) = parse(raw, &detail())?;
        assert_eq!(summary, "Fixes it");
        let got: Vec<_> = steps
            .iter()
            .map(|s| (s.hunk, s.look_closely.as_deref()))
            .collect();
        assert_eq!(got, [(2, Some("the index")), (1, None)]);
        assert!(parse("{\"steps\":[]}", &detail()).is_err());
        assert!(parse("not json", &detail()).is_err());
        Ok(())
    }
}
