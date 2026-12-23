//! GitLab's CI jobs for a merge request (plan 01a2a1b0): the newest pipeline's jobs by stage, the
//! tail of one job's log and a retry, over `glab api` so the JSON is the REST API's.

use ot_store::domain::{CiJob, CiJobLog, CiJobStatus, CiPipeline, CiStage};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::GlabTracker;
use super::cli::parse_json;
use crate::IssueError;

/// How much of a log's end is read.
pub const LOG_TAIL_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
struct RawPipeline {
    id: u64,
    #[serde(default)]
    web_url: Option<String>,
}

#[derive(Deserialize)]
struct RawJob {
    id: u64,
    name: String,
    #[serde(default)]
    stage: String,
    status: String,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    web_url: Option<String>,
}

fn status(raw: &str) -> CiJobStatus {
    match raw {
        "success" => CiJobStatus::Passed,
        "failed" => CiJobStatus::Failed,
        "canceled" | "canceling" => CiJobStatus::Cancelled,
        "skipped" => CiJobStatus::Skipped,
        "manual" => CiJobStatus::Manual,
        "running" => CiJobStatus::Running,
        // created, pending, preparing, waiting_for_resource, scheduled
        _ => CiJobStatus::Pending,
    }
}

fn job(raw: RawJob) -> CiJob {
    CiJob {
        id: raw.id.to_string(),
        name: raw.name,
        status: status(&raw.status),
        duration_secs: raw
            .duration
            .filter(|secs| secs.is_finite() && *secs >= 0.0)
            // Whole seconds are all a list shows.
            .map(|secs| secs.round() as u64),
        url: raw.web_url,
    }
}

/// The stages of `jobs`, in the order their first job was created, each with its jobs in
/// creation order.
fn stages(mut jobs: Vec<RawJob>) -> Vec<CiStage> {
    jobs.sort_by_key(|raw| raw.id);
    let mut out: Vec<CiStage> = Vec::new();
    for raw in jobs {
        let stage = raw.stage.clone();
        let job = job(raw);
        match out.iter_mut().find(|s| s.name == stage) {
            Some(existing) => existing.jobs.push(job),
            None => out.push(CiStage {
                name: stage,
                jobs: vec![job],
            }),
        }
    }
    out
}

/// A job id is a number; anything else never reaches an endpoint.
fn job_id(id: &str) -> Result<u64, IssueError> {
    id.trim()
        .parse()
        .map_err(|_| IssueError::Invalid(format!("`{id}` is not a CI job id")))
}

/// A job's log as readable text: terminal escapes and the runner's collapsible-section markers
/// removed, carriage returns read as line ends.
pub(crate) fn clean_log(raw: &str) -> String {
    let mut plain = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            // A control sequence ends at its first byte in @..~.
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        }
    }
    let mut out = String::with_capacity(plain.len());
    for line in plain.split(['\n', '\r']) {
        if line.is_empty() && out.ends_with('\n') {
            continue;
        }
        if line.starts_with("section_start:") || line.starts_with("section_end:") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().to_owned()
}

impl GlabTracker {
    /// The newest pipeline of merge request `number`, or `None` when it has not had one.
    pub(super) async fn ci_pipeline_of(
        &self,
        number: u64,
        cancel: &CancellationToken,
    ) -> Result<Option<CiPipeline>, IssueError> {
        let pipelines = self
            .get_json(
                &format!("projects/:fullpath/merge_requests/{number}/pipelines?per_page=1"),
                cancel,
            )
            .await?;
        let pipelines: Vec<RawPipeline> = parse_json("glab", &pipelines)?;
        // The API lists the newest first.
        let Some(newest) = pipelines.into_iter().next() else {
            return Ok(None);
        };
        let jobs = self
            .get_json(
                &format!(
                    "projects/:fullpath/pipelines/{}/jobs?per_page=100",
                    newest.id
                ),
                cancel,
            )
            .await?;
        let jobs: Vec<RawJob> = parse_json("glab", &jobs)?;
        Ok(Some(CiPipeline {
            url: newest.web_url,
            stages: stages(jobs),
        }))
    }

    /// The last `tail_bytes` of job `id`'s log. The request names a byte range from the end, so a
    /// forge that honours it sends only the tail; one that does not is cut here, and either way
    /// the cut's first, partial line is dropped.
    pub(super) async fn ci_log_of(
        &self,
        id: &str,
        tail_bytes: usize,
        cancel: &CancellationToken,
    ) -> Result<CiJobLog, IssueError> {
        let id = job_id(id)?;
        let state = self
            .get_json(&format!("projects/:fullpath/jobs/{id}"), cancel)
            .await?;
        let state: RawJob = parse_json("glab", &state)?;
        let range = format!("Range: bytes=-{tail_bytes}");
        let body = self
            .glab_range(
                &format!("projects/:fullpath/jobs/{id}/trace"),
                &range,
                cancel,
            )
            .await?;
        let bytes = body.as_bytes();
        let truncated = bytes.len() >= tail_bytes;
        let mut text = if bytes.len() > tail_bytes {
            String::from_utf8_lossy(&bytes[bytes.len() - tail_bytes..]).into_owned()
        } else {
            body
        };
        if truncated && let Some(newline) = text.find('\n') {
            text.drain(..=newline);
        }
        Ok(CiJobLog {
            job_id: id.to_string(),
            text: clean_log(&text),
            truncated,
            active: status(&state.status).is_active(),
        })
    }

    /// Restart job `id`; the job the forge made of it.
    pub(super) async fn ci_retry_of(
        &self,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<CiJob, IssueError> {
        let id = job_id(id)?;
        let made = self
            .send_json(
                "POST",
                &format!("projects/:fullpath/jobs/{id}/retry"),
                &serde_json::json!({}),
                cancel,
            )
            .await?;
        Ok(job(parse_json("glab", &made)?))
    }
}

#[cfg(test)]
mod tests {
    use super::super::cli::stub::Bin;
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PIPELINES: &str = include_str!("pull_fixtures/gitlab_pipelines.json");
    const JOBS: &str = include_str!("pull_fixtures/gitlab_jobs.json");

    fn tracker(bin: &Bin, script: &str) -> Result<GlabTracker, Box<dyn std::error::Error>> {
        let mut tracker = GlabTracker::new(bin.path().to_path_buf(), None);
        tracker.glab = bin.stub("glab", script)?.into_os_string();
        Ok(tracker)
    }

    #[tokio::test]
    async fn a_recorded_pipeline_lists_its_jobs_by_stage() -> TestResult {
        let bin = Bin::new()?;
        let script = format!(
            "case \"$*\" in\n*'/pipelines?'*) cat <<'EOF'\n{PIPELINES}\nEOF\n;;\n*) cat <<'EOF'\n{JOBS}\nEOF\n;;\nesac"
        );
        let tracker = tracker(&bin, &script)?;
        let pipeline = tracker
            .ci_pipeline_of(7, &CancellationToken::new())
            .await?
            .ok_or("no pipeline")?;
        type Job<'a> = (&'a str, CiJobStatus, Option<u64>);
        let stages: Vec<(&str, Vec<Job<'_>>)> = pipeline
            .stages
            .iter()
            .map(|s| {
                (
                    s.name.as_str(),
                    s.jobs
                        .iter()
                        .map(|j| (j.name.as_str(), j.status, j.duration_secs))
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            stages,
            vec![
                ("build", vec![("compile", CiJobStatus::Passed, Some(94))]),
                (
                    "test",
                    vec![
                        ("unit", CiJobStatus::Failed, Some(41)),
                        ("lint", CiJobStatus::Passed, Some(12)),
                    ]
                ),
                ("deploy", vec![("review-app", CiJobStatus::Manual, None)]),
            ]
        );
        assert_eq!(
            pipeline.url.as_deref(),
            Some("https://gitlab.com/acme/app/-/pipelines/501")
        );
        let calls = bin.calls("glab");
        assert_eq!(
            calls[1][3],
            "projects/:fullpath/pipelines/501/jobs?per_page=100"
        );
        Ok(())
    }

    #[tokio::test]
    async fn no_pipeline_is_none() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(&bin, "echo '[]'")?;
        assert!(
            tracker
                .ci_pipeline_of(7, &CancellationToken::new())
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_long_log_is_read_from_its_end_and_cleaned() -> TestResult {
        let bin = Bin::new()?;
        // 10 000 lines; a forge that ignores the range sends it all, and only the tail is kept.
        let script = "case \"$*\" in\n*'/trace'*) i=1; while [ $i -le 10000 ]; do printf '\\033[32;1mline %s\\033[0m\\r\\n' $i; i=$((i+1)); done;;\n*) echo '{\"id\":9,\"name\":\"unit\",\"stage\":\"test\",\"status\":\"running\"}';;\nesac";
        let tracker = tracker(&bin, script)?;
        let log = tracker
            .ci_log_of("9", 2000, &CancellationToken::new())
            .await?;
        assert!(log.truncated && log.active);
        assert!(log.text.len() < 2000, "{}", log.text.len());
        assert!(log.text.ends_with("line 10000"));
        assert!(log.text.starts_with("line "));
        assert!(!log.text.contains('\u{1b}'));
        let calls = bin.calls("glab");
        assert!(
            calls[1].contains(&"Range: bytes=-2000".to_owned()),
            "{calls:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_short_log_is_whole() -> TestResult {
        let bin = Bin::new()?;
        let script = "case \"$*\" in\n*'/trace'*) printf 'section_start:1:prep\\r\\033[0Ksetting up\\nok\\n';;\n*) echo '{\"id\":9,\"name\":\"unit\",\"stage\":\"test\",\"status\":\"failed\"}';;\nesac";
        let tracker = tracker(&bin, script)?;
        let log = tracker
            .ci_log_of("9", LOG_TAIL_BYTES, &CancellationToken::new())
            .await?;
        assert_eq!(log.text, "setting up\nok");
        assert!(!log.truncated && !log.active);
        Ok(())
    }

    #[tokio::test]
    async fn retry_posts_to_the_job_and_returns_the_new_one() -> TestResult {
        let bin = Bin::new()?;
        let tracker = tracker(
            &bin,
            "echo '{\"id\":77,\"name\":\"unit\",\"stage\":\"test\",\"status\":\"pending\"}'",
        )?;
        let made = tracker.ci_retry_of("9", &CancellationToken::new()).await?;
        assert_eq!(
            (made.id.as_str(), made.status),
            ("77", CiJobStatus::Pending)
        );
        let calls = bin.calls("glab");
        assert_eq!(calls[0][3], "projects/:fullpath/jobs/9/retry");
        assert!(
            tracker
                .ci_retry_of("9; rm", &CancellationToken::new())
                .await
                .is_err()
        );
        Ok(())
    }
}
