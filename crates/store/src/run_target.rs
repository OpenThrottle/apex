//! Which repository a plan runs in (ADR-25). The one rule; the API and the OT Loop both use it.

use ot_api::domain::{PlanId, ProjectId, Repository, RepositoryId};
use ot_api::{RunTarget, RunTargetSource};

use crate::{Refusal, Store, StoreError};

impl Store {
    /// The repository a run of the plan uses: the plan's own `repository_id`; otherwise, when
    /// the plan's project has exactly one non-archived repository, that one. Otherwise
    /// [`Refusal::RunTargetAmbiguous`] (several candidates, all listed) or
    /// [`Refusal::RunTargetNone`]. Archived repositories are never candidates; a plan's own
    /// explicit repository is honoured even if archived, because the user picked it. An unknown
    /// plan is `NotFound`.
    pub async fn resolve_run_target(&self, plan_id: PlanId) -> Result<RunTarget, StoreError> {
        let plan_text = plan_id.to_string();
        let plan = sqlx::query!(
            "SELECT repository_id, project_id FROM plans WHERE id = ?1",
            plan_text,
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(StoreError::NotFound("plan"))?;
        let project_id: Option<ProjectId> = plan
            .project_id
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(StoreError::corrupt)?;
        if let Some(repository_id) = plan.repository_id {
            let id: RepositoryId = repository_id.parse().map_err(StoreError::corrupt)?;
            let repository = self
                .get_repository(id)
                .await?
                .ok_or(StoreError::NotFound("repository"))?;
            return Ok(RunTarget {
                repository,
                source: RunTargetSource::Plan,
                project_id,
            });
        }
        let Some(project_id) = project_id else {
            return Err(Refusal::RunTargetNone {
                plan_id,
                project_id: None,
            }
            .into());
        };
        let mut candidates = self.active_project_repositories(project_id).await?;
        match candidates.len() {
            0 => Err(Refusal::RunTargetNone {
                plan_id,
                project_id: Some(project_id),
            }
            .into()),
            1 => Ok(RunTarget {
                repository: candidates.remove(0),
                source: RunTargetSource::Project,
                project_id: Some(project_id),
            }),
            _ => Err(Refusal::RunTargetAmbiguous {
                plan_id,
                project_id,
                candidates,
            }
            .into()),
        }
    }

    /// The project's linked repositories that are not archived, by name.
    async fn active_project_repositories(
        &self,
        project_id: ProjectId,
    ) -> Result<Vec<Repository>, StoreError> {
        let linked = self
            .get_project(project_id)
            .await?
            .ok_or(StoreError::NotFound("project"))?
            .repository_ids;
        let mut active: Vec<Repository> = self
            .list_repositories(false)
            .await?
            .into_iter()
            .filter(|repository| linked.contains(&repository.id))
            .collect();
        active.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        Ok(active)
    }
}
