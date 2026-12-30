//! A project's picture from its repository (plan 01a2bf50): a project with exactly one repository
//! and no uploaded avatar shows the image that repository's `.openthrottle/project.json` names as
//! its `icon`. It goes out as an avatar does (`avatarVersion`, `project.avatar`), so no client
//! needs to know where it came from.
//!
//! The store knows nothing of it: whatever answers with a [`ProjectSummary`] passes it through
//! [`Service::with_icon`] or [`Service::with_icons`]. Nothing is watched, so a changed icon is
//! seen the next time a client lists the projects.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ot_api::domain::{CheckoutKind, ProjectId, RepositoryId};
use ot_api::{ApiError, Base64Bytes, ProjectAvatar, ProjectSummary, RpcResult};

use crate::Service;
use crate::rpc::store_error;

/// The repository whose icon the project shows, if it is one that shows any.
fn icon_repository(summary: &ProjectSummary) -> Option<RepositoryId> {
    match summary.repository_ids.as_slice() {
        [only] if summary.project.avatar_version.is_none() => Some(*only),
        _ => None,
    }
}

impl Service {
    /// `summary` as clients get it: with its repository's icon where that applies.
    pub(crate) async fn with_icon(&self, summary: ProjectSummary) -> RpcResult<ProjectSummary> {
        let mut summaries = self.with_icons(vec![summary]).await?;
        summaries
            .pop()
            .ok_or_else(|| ApiError::Internal("no project came back".to_owned()).into())
    }

    /// As [`Service::with_icon`], for a list.
    pub(crate) async fn with_icons(
        &self,
        mut summaries: Vec<ProjectSummary>,
    ) -> RpcResult<Vec<ProjectSummary>> {
        let only = match summaries.as_slice() {
            [one] => icon_repository(one),
            _ => None,
        };
        if summaries.iter().all(|s| icon_repository(s).is_none()) {
            return Ok(summaries);
        }
        let primaries: HashMap<RepositoryId, PathBuf> = self
            .store
            .list_checkouts(only)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|checkout| checkout.kind == CheckoutKind::Primary)
            .map(|checkout| (checkout.repository_id, PathBuf::from(checkout.path)))
            .collect();
        let icons = Arc::clone(&self.project_icons);
        tokio::task::spawn_blocking(move || {
            for summary in &mut summaries {
                if let Some(primary) = icon_repository(summary).and_then(|id| primaries.get(&id)) {
                    summary.project.avatar_version = icons.version(primary);
                }
            }
            summaries
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()).into())
    }

    /// The image `project.avatar` answers with: the uploaded one, else the repository's icon.
    pub(crate) async fn project_avatar_impl(
        &self,
        id: ProjectId,
    ) -> RpcResult<Option<ProjectAvatar>> {
        if let Some(uploaded) = self.store.get_avatar(id).await.map_err(store_error)? {
            return Ok(Some(ProjectAvatar {
                mime: uploaded.mime,
                data: Base64Bytes(uploaded.bytes),
                version: uploaded.version,
            }));
        }
        let summary = self.store.get_project(id).await.map_err(store_error)?;
        let Some(repository) = summary.as_ref().and_then(icon_repository) else {
            return Ok(None);
        };
        let Some(primary) = self.primary_folder(repository).await? else {
            return Ok(None);
        };
        let icons = Arc::clone(&self.project_icons);
        let icon = tokio::task::spawn_blocking(move || icons.read(&primary))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?;
        Ok(icon.map(|icon| ProjectAvatar {
            mime: icon.mime,
            data: Base64Bytes(icon.bytes),
            version: icon.version,
        }))
    }
}
