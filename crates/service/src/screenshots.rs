//! `screenshot` artifacts (plan 01a26736): a task that must be checked in the running app records
//! one with `ledger.recordArtifact`. otd copies the image to `<data dir>/runs/<run-id>/`, since the
//! run's worktree is deleted when its pull request opens, and records the copy's path. The app
//! reads it back with `ledger.screenshot`.
//!
//! The copy and its checks are `ot_loop::screenshots::copy_image`, which the loop runner also
//! uses for the images a task leaves in its screenshot folder (plan 01a26879): only an image is
//! copied (PNG, JPEG, GIF or WebP by its bytes, at most 10 MiB), since the path comes from an
//! agent and otd must not copy any file it is pointed at into its own folder.

use std::path::PathBuf;

use ot_api::domain::{
    ArtifactId, ArtifactKind, AttachmentMime, NewArtifact, PlanId, RepositoryId, TaskId,
    WorkArtifact,
};
use ot_api::{ApiError, Base64Bytes, RpcResult, ScreenshotData};
use ot_loop::screenshots::{CopyError, RUNS_FOLDER, copy_image, copy_target};

use crate::Service;
use crate::rpc::store_error;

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
        let name = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (folder, target) = copy_target(&self.runs_folder(), run.id, task_id, &name);
        let copy = target.clone();
        tokio::task::spawn_blocking(move || copy_image(&source, &folder, &copy))
            .await
            .map_err(|err| ApiError::Internal(format!("the copy did not finish: {err}")))?
            .map_err(|err| match err {
                CopyError::Rejected(why) => ApiError::Invalid(why),
                CopyError::Failed(why) => ApiError::Internal(why),
            })?;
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
