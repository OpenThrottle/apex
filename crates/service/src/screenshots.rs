//! `screenshot` artifacts (plan 01a26736): a task that must be checked in the running app records
//! one with `ledger.recordArtifact`. otd copies the image to `<data dir>/runs/<run-id>/`, since the
//! run's worktree is deleted when its pull request opens, and records the copy's path. The app
//! reads it back with `ledger.screenshot`.
//!
//! Only an image is copied (PNG, JPEG, GIF or WebP by its bytes, at most
//! [`MAX_ATTACHMENT_BYTES`]): the path comes from an agent, so otd must not copy any file it is
//! pointed at into its own folder.

use std::io::Read as _;
use std::path::{Path, PathBuf};

use ot_api::domain::{
    ArtifactId, ArtifactKind, AttachmentMime, MAX_ATTACHMENT_BYTES, NewArtifact, PlanId,
    RepositoryId, TaskId, WorkArtifact, attachment_name,
};
use ot_api::{ApiError, Base64Bytes, RpcResult, ScreenshotData};

use crate::Service;
use crate::attachments::write_file;
use crate::rpc::store_error;

/// The folder a run's screenshots are copied to: `runs/` beside the database.
pub(crate) const RUNS_FOLDER: &str = "runs";

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

impl Service {
    /// Where the screenshots of every run go: `<data dir>/runs`, `~/.openthrottle/apex/runs` for
    /// the default database.
    pub(crate) fn runs_folder(&self) -> PathBuf {
        self.db_path.with_file_name(RUNS_FOLDER)
    }

    /// Copy the screenshot at `source` into the plan's running run's folder and record it on the
    /// task.
    pub(crate) async fn record_screenshot(
        &self,
        plan_id: PlanId,
        task_id: Option<TaskId>,
        repository_id: RepositoryId,
        source: Option<String>,
    ) -> RpcResult<WorkArtifact> {
        let Some(task_id) = task_id else {
            return invalid("a screenshot needs the task it was taken for");
        };
        let Some(source) = source.map(PathBuf::from) else {
            return invalid("a screenshot needs a path");
        };
        if !source.is_absolute() {
            return invalid(format!("{} is not an absolute path", source.display()));
        }
        let task = self
            .store
            .get_task(task_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("task".to_owned()))?;
        if task.plan_id != plan_id {
            return invalid("the task belongs to another plan");
        }
        let run = self
            .store
            .list_runs(plan_id)
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|run| run.settled_at.is_none())
            .ok_or_else(|| {
                ApiError::Invalid(
                    "a screenshot is recorded during a run of its plan, and none is running"
                        .to_owned(),
                )
            })?;
        let name = attachment_name(
            &source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        let folder = self.runs_folder().join(run.id.to_string());
        let target = folder.join(format!("{task_id}-{name}"));
        let copy = target.clone();
        tokio::task::spawn_blocking(move || copy_image(&source, &folder, &copy))
            .await
            .map_err(|err| ApiError::Internal(format!("the copy did not finish: {err}")))??;
        self.store
            .record_artifact(NewArtifact {
                plan_id,
                task_id: Some(task_id),
                run_id: Some(run.id),
                kind: ArtifactKind::Screenshot,
                repository_id,
                sha: None,
                pr_number: None,
                path: Some(target.display().to_string()),
            })
            .await
            .map_err(store_error)
    }

    pub(crate) async fn screenshot_now(&self, id: ArtifactId) -> RpcResult<ScreenshotData> {
        let artifact = self
            .store
            .screenshot_artifact(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("screenshot".to_owned()))?;
        let path = artifact.path.clone().unwrap_or_default();
        let data = match tokio::fs::read(&path).await {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiError::NotFound("screenshot file".to_owned()).into());
            }
            Err(err) => {
                return Err(ApiError::Internal(format!("could not read {path}: {err}")).into());
            }
        };
        let mime = AttachmentMime::sniff(&data)
            .ok_or_else(|| ApiError::Internal(format!("{path} is no longer an image")))?;
        Ok(ScreenshotData {
            artifact,
            mime,
            data: Base64Bytes(data),
        })
    }
}

/// Read `source`, check it is an image of at most [`MAX_ATTACHMENT_BYTES`], and write it to
/// `target` in `folder` (owner-only, created when missing).
fn copy_image(source: &Path, folder: &Path, target: &Path) -> RpcResult<()> {
    let shown = source.display();
    let file = std::fs::File::open(source).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => ApiError::Invalid(format!("{shown} does not exist")),
        _ => ApiError::Invalid(format!("could not open {shown}: {err}")),
    })?;
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_ATTACHMENT_BYTES).unwrap_or(u64::MAX) + 1;
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| ApiError::Invalid(format!("could not read {shown}: {err}")))?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return invalid(format!(
            "{shown} is larger than {} MiB",
            MAX_ATTACHMENT_BYTES / (1024 * 1024)
        ));
    }
    if AttachmentMime::sniff(&bytes).is_none() {
        return invalid(format!("{shown} is not a PNG, JPEG, GIF or WebP image"));
    }
    write_file(folder, target, &bytes)
        .map_err(|err| ApiError::Internal(format!("could not copy {shown}: {err}")).into())
}
