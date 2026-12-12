//! Repositories and owners on a forge: what listing, picking and creating a remote repository
//! (publish a folder, start a new project) speak, the same for all five forges.

use serde::{Deserialize, Serialize};

/// One repository on a forge, as every forge adapter reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRepository {
    /// The owner's id as [`RemoteOwner::id`] spells it (a user, an organization, a GitLab group
    /// path, a Bitbucket workspace, an Azure DevOps `organization/project`).
    pub owner: String,
    pub name: String,
    pub clone_url_ssh: String,
    pub clone_url_https: String,
    pub web_url: String,
    pub private: bool,
    pub default_branch: String,
}

/// Whether an owner is the signed-in account's own namespace or a shared one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerKind {
    Personal,
    Org,
}

/// Somewhere a repository can live: the signed-in account, an organization, a group, a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteOwner {
    /// What `owner` takes in a listing or a create. Azure DevOps writes it `organization/project`.
    pub id: String,
    /// What a person reads.
    pub display: String,
    pub kind: OwnerKind,
}

/// A repository to create on a forge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewRemoteRepository {
    /// Where to create it; `None` is the signed-in account's own namespace.
    #[serde(default)]
    pub owner: Option<String>,
    pub name: String,
    pub private: bool,
    #[serde(default)]
    pub description: String,
}

/// One step of publishing a local-only repository (`repository.publish`), in the order it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PublishStep {
    /// The forge created the empty repository.
    CreateRemote,
    /// `origin` was added to the primary checkout, pointing at it.
    AddOrigin,
    /// The default branch was pushed with its upstream set.
    Push,
    /// The repository's `remote_url` (and default branch) was recorded.
    Register,
}

impl PublishStep {
    /// What a person reads for the step, as a past-tense phrase.
    #[must_use]
    pub const fn done(self) -> &'static str {
        match self {
            Self::CreateRemote => "remote created",
            Self::AddOrigin => "origin added",
            Self::Push => "branch pushed",
            Self::Register => "repository registered",
        }
    }
}

/// What `repository.publish` did, when every step finished.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedRepository {
    /// The repository that now has the remote. It is the one asked about, unless another row
    /// already had that remote: then it is that row (`merged_from` is the one asked about).
    pub repository: crate::repository::Repository,
    /// `repository`'s primary checkout: the one that was published, unless the merge kept the
    /// surviving row's own (then the published folder is `demoted_checkout`).
    pub checkout: crate::repository::Checkout,
    /// The repository's page on the forge, when known.
    pub web_url: Option<String>,
    /// The URL `origin` points at after the push (SSH, or HTTPS after a fallback).
    pub remote_url: String,
    /// The branch that was pushed, and is now tracking `origin`.
    pub branch: String,
    /// The steps this call ran. A retry that found the remote created already omits
    /// [`PublishStep::CreateRemote`] (and [`PublishStep::AddOrigin`] when `origin` was set).
    pub steps: Vec<PublishStep>,
    /// The local-only repository that was folded into `repository` (its checkouts moved there,
    /// and it was archived with its history), when another row already had the remote.
    pub merged_from: Option<crate::RepositoryId>,
    /// The checkout the merge demoted to a clone, when it found a primary on both rows and kept
    /// one: a repository has exactly one primary checkout. It stays registered, folder untouched.
    #[serde(default)]
    pub demoted_checkout: Option<crate::repository::Checkout>,
}

/// Where `repository.create` publishes a new project: the forge and how the remote is made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewProjectRemote {
    pub kind: crate::ForgeKind,
    /// The host of a self-hosted forge.
    #[serde(default)]
    pub host: Option<String>,
    /// Where to create it; the account's personal namespace when unset.
    #[serde(default)]
    pub owner: Option<String>,
    /// Whether the remote is private; true when unset.
    #[serde(default)]
    pub private: Option<bool>,
}

/// What `repository.create` made: the new local project, registered, and its published remote
/// when one was asked for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedRepository {
    /// The registered repository (the one that now has the remote, after a publish).
    pub repository: crate::repository::Repository,
    /// Its primary checkout, the new folder.
    pub checkout: crate::repository::Checkout,
    /// The folder that was created.
    pub path: String,
    /// What publishing did, when a remote was asked for.
    #[serde(default)]
    pub published: Option<PublishedRepository>,
}
