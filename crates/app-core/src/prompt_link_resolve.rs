//! A new thread's prompt link matched against what OT knows (plan 01a29e9e, "Matching
//! parameters" and "`pr`"): [`resolve`] turns the link's raw `repo`, `provider`, `model` and
//! `pr` into what the draft starts with, and names every value it could not use. A link never
//! fails over a parameter: one that matches nothing keeps the default and is listed in the
//! draft's notice ([`ResolvedDraft::notice_lines`]).
//!
//! A link may set only the prompt, the repository, the driver, the model and the pull request.
//! [`ResolvedDraft`] has no field for the access level, the permission mode, the Browser switch,
//! attachments or MCP toolsets, so nothing here can set them: they start at the user's defaults.

use ot_client::domain::{DriverCapabilities, Repository, RepositoryId, normalize_remote_url};

use crate::link_router::{PromptLink, PromptTarget};

/// The quiet notice every draft opened from a link shows first.
pub const OPENED_FROM_LINK: &str = "Opened from a link: check it before sending";

/// What a prompt link is matched against.
#[derive(Clone, Copy, Debug)]
pub struct PromptLinkCatalog<'a> {
    /// The registered repositories, with their normalized remotes. Archived ones never match.
    pub repositories: &'a [Repository],
    /// The drivers and their models, Settings › Models' added and renamed ones included (what
    /// `chat.capabilities` lists).
    pub drivers: &'a [DriverCapabilities],
    /// The driver a new thread starts on when the link names none.
    pub default_driver: &'a str,
}

/// The repository a link's draft starts in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoChoice {
    /// The link named none, or none that matched: the draft's usual default target.
    Default,
    /// One repository matched: the draft starts on its default target.
    One(RepositoryId),
    /// Several matched: the draft opens with the target picker open, offering these.
    Ambiguous(Vec<RepositoryId>),
}

/// A pull request the draft names: its branch is looked up by the draft, and its worktree made
/// when the user sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingPullRequest {
    pub repository_id: RepositoryId,
    pub number: u64,
}

/// A link parameter that was not used, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IgnoredParam {
    /// `repo` matched no registered repository.
    UnknownRepo(String),
    /// `provider` is no driver's id.
    UnknownProvider(String),
    /// `model` is no model of any driver.
    UnknownModel(String),
    /// `model` is a model of another driver (named `driver`) than the draft's.
    ModelOfOtherDriver { model: String, driver: String },
    /// `pr` came without a `repo` that matched one repository.
    PrNeedsRepo(String),
    /// `pr` is not a pull request number.
    PrNotANumber(String),
}

impl IgnoredParam {
    /// The notice's line for it: "Ignored model `x`: not known".
    #[must_use]
    pub fn notice(&self) -> String {
        match self {
            Self::UnknownRepo(value) => format!("Ignored repo `{value}`: not known"),
            Self::UnknownProvider(value) => format!("Ignored provider `{value}`: not known"),
            Self::UnknownModel(value) => format!("Ignored model `{value}`: not known"),
            Self::ModelOfOtherDriver { model, driver } => {
                format!("Ignored model `{model}`: it is a {driver} model")
            }
            Self::PrNeedsRepo(value) => format!("Ignored pr `{value}`: needs repo"),
            Self::PrNotANumber(value) => format!("Ignored pr `{value}`: not a number"),
        }
    }
}

/// What a new thread's draft starts with. Each `None` or [`RepoChoice::Default`] is the user's
/// usual default; there is deliberately no field for access, mode, browser, attachments or
/// toolsets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedDraft {
    pub prompt: String,
    /// How many hidden characters were removed from the prompt.
    pub stripped: usize,
    pub repo: RepoChoice,
    /// The driver id the link picked.
    pub driver: Option<String>,
    /// The model id the link picked, a known one of the draft's driver.
    pub model: Option<String>,
    pub pull_request: Option<PendingPullRequest>,
    /// The parameters not used, in the link's parameter order: repo, provider, model, pr.
    pub ignored: Vec<IgnoredParam>,
}

impl ResolvedDraft {
    /// The draft's notice: [`OPENED_FROM_LINK`], then "Removed N hidden characters" when some
    /// were, then one line per ignored parameter.
    #[must_use]
    pub fn notice_lines(&self) -> Vec<String> {
        let mut lines = notice_head(self.stripped);
        lines.extend(self.ignored.iter().map(IgnoredParam::notice));
        lines
    }
}

/// The notice's first lines, a thread link's whole notice: [`OPENED_FROM_LINK`], then
/// "Removed N hidden characters" when `stripped` is not zero.
#[must_use]
pub fn notice_head(stripped: usize) -> Vec<String> {
    let mut lines = vec![OPENED_FROM_LINK.to_owned()];
    match stripped {
        0 => {}
        1 => lines.push("Removed 1 hidden character".to_owned()),
        n => lines.push(format!("Removed {n} hidden characters")),
    }
    lines
}

/// What a new thread's prompt link starts its draft with; `None` for a thread's prompt link,
/// whose draft is that thread's.
#[must_use]
pub fn resolve(link: &PromptLink, catalog: &PromptLinkCatalog<'_>) -> Option<ResolvedDraft> {
    let PromptTarget::New {
        repo,
        provider,
        model,
        pr,
    } = &link.target
    else {
        return None;
    };
    let mut ignored = Vec::new();

    let repo_choice = match repo {
        None => RepoChoice::Default,
        Some(value) => match matching_repositories(value, catalog.repositories).as_slice() {
            [] => {
                ignored.push(IgnoredParam::UnknownRepo(value.clone()));
                RepoChoice::Default
            }
            [one] => RepoChoice::One(*one),
            several => RepoChoice::Ambiguous(several.to_vec()),
        },
    };

    let driver = provider.as_ref().and_then(|value| {
        let found = catalog
            .drivers
            .iter()
            .find(|driver| driver.id.eq_ignore_ascii_case(value));
        if found.is_none() {
            ignored.push(IgnoredParam::UnknownProvider(value.clone()));
        }
        found
    });
    let draft_driver = driver.or_else(|| {
        catalog
            .drivers
            .iter()
            .find(|driver| driver.id == catalog.default_driver)
    });

    let model = model.as_ref().and_then(|value| {
        if let Some(id) = draft_driver.and_then(|driver| model_of(driver, value)) {
            return Some(id);
        }
        let owner = catalog
            .drivers
            .iter()
            .filter(|other| draft_driver.is_none_or(|draft| draft.id != other.id))
            .find(|other| model_of(other, value).is_some());
        ignored.push(match owner {
            Some(owner) => IgnoredParam::ModelOfOtherDriver {
                model: value.clone(),
                driver: owner.name.clone(),
            },
            None => IgnoredParam::UnknownModel(value.clone()),
        });
        None
    });

    let pull_request = pr.as_ref().and_then(|value| {
        let Some(number) = pr_number(value) else {
            ignored.push(IgnoredParam::PrNotANumber(value.clone()));
            return None;
        };
        if let RepoChoice::One(repository_id) = repo_choice {
            Some(PendingPullRequest {
                repository_id,
                number,
            })
        } else {
            ignored.push(IgnoredParam::PrNeedsRepo(value.clone()));
            None
        }
    });

    Some(ResolvedDraft {
        prompt: link.prompt.clone(),
        stripped: link.stripped,
        repo: repo_choice,
        driver: driver.map(|driver| driver.id.clone()),
        model,
        pull_request,
        ignored,
    })
}

/// The active repositories `value` names: by remote `owner/name` (the remote's path, or its last
/// segments, so a GitLab subgroup's `group/sub/project` and `sub/project` both count) or the
/// whole remote URL; failing that, by name. Both case-insensitive.
fn matching_repositories(value: &str, repositories: &[Repository]) -> Vec<RepositoryId> {
    let active = || {
        repositories
            .iter()
            .filter(|repo| repo.archived_at.is_none())
    };
    let wanted = value.trim().trim_matches('/');
    let wanted = wanted.strip_suffix(".git").unwrap_or(wanted);
    let as_url = normalize_remote_url(value);
    let by_remote: Vec<RepositoryId> = active()
        .filter(|repo| {
            let Some(remote) = repo.remote_url.as_deref() else {
                return false;
            };
            if as_url
                .as_deref()
                .is_some_and(|url| url.eq_ignore_ascii_case(remote))
            {
                return true;
            }
            wanted.contains('/') && remote_path_ends_with(remote, wanted)
        })
        .map(|repo| repo.id)
        .collect();
    if !by_remote.is_empty() {
        return by_remote;
    }
    active()
        .filter(|repo| repo.name.trim().eq_ignore_ascii_case(wanted))
        .map(|repo| repo.id)
        .collect()
}

/// Whether the path of the normalized `remote` (`https://host/a/b/c`) ends with the whole
/// segments `wanted` (`b/c`), case-insensitively.
fn remote_path_ends_with(remote: &str, wanted: &str) -> bool {
    let Some(path) = remote
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map(|(_, path)| path)
    else {
        return false;
    };
    let path = path.to_lowercase();
    let wanted = wanted.to_lowercase();
    path == wanted || path.ends_with(&format!("/{wanted}"))
}

/// The id of `driver`'s model that `value` names: its id (exactly, else case-insensitively) or
/// its name as shown, a Settings › Models custom name included. A removed model never matches.
fn model_of(driver: &DriverCapabilities, value: &str) -> Option<String> {
    let offered = || driver.models.iter().filter(|model| !model.removed);
    offered()
        .find(|model| model.id == value)
        .or_else(|| offered().find(|model| model.id.eq_ignore_ascii_case(value)))
        .or_else(|| offered().find(|model| model.name.trim().eq_ignore_ascii_case(value)))
        .map(|model| model.id.clone())
}

/// `value` as a pull request number: digits only (a leading `#` allowed), above zero.
fn pr_number(value: &str) -> Option<u64> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

#[cfg(test)]
mod tests;
