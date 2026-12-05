//! Skills hidden from agents (OT plan 01a23a7f): a global list, and per-repository overrides that
//! hide a skill for one repository or show one the global list hides.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::RepositoryId;

/// The longest skill name: the Agent Skills specification's limit.
pub const SKILL_NAME_MAX: usize = 64;

/// A skill's name, as its `SKILL.md` frontmatter gives it: lower-case letters, digits and single
/// hyphens, starting with a letter or digit. A plugin's skill may be namespaced as
/// `plugin:skill`, so one `:` between two such names is accepted too.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SkillName(String);

impl SkillName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Why a string is not a [`SkillName`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is not a skill name: use 1 to 64 lower-case letters, digits and single hyphens (a plugin's skill may be `plugin:skill`)"
)]
pub struct SkillNameError(pub String);

fn valid_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('-')
        && !part.ends_with('-')
        && !part.contains("--")
        && part
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

impl FromStr for SkillName {
    type Err = SkillNameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let name = value.trim();
        let valid = name.len() <= SKILL_NAME_MAX
            && match name.split_once(':') {
                Some((plugin, skill)) => valid_part(plugin) && valid_part(skill),
                None => valid_part(name),
            };
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(SkillNameError(value.to_owned()))
        }
    }
}

impl TryFrom<String> for SkillName {
    type Error = SkillNameError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<SkillName> for String {
    fn from(value: SkillName) -> Self {
        value.0
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a skill's visibility is set: everywhere, or one repository (every checkout of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "camelCase")]
pub enum SkillScope {
    Global,
    Repository(RepositoryId),
}

/// One repository's override of a skill's global visibility.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillRepositoryOverride {
    pub repository_id: RepositoryId,
    /// Hidden in this repository (`true`), or shown though hidden globally (`false`).
    pub hidden: bool,
}

/// A skill someone set the visibility of: hidden globally or not, and the repositories that
/// override that. A skill no one has set has no entry, and is shown everywhere.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillVisibility {
    pub name: SkillName,
    pub hidden_globally: bool,
    pub repository_overrides: Vec<SkillRepositoryOverride>,
}

impl SkillVisibility {
    /// Where this skill's hiding for `repository_id` comes from, or `None` when it is shown there.
    /// `None` for the repository (a checkout no repository is registered for) uses the global
    /// setting alone.
    #[must_use]
    pub fn hidden_for(&self, repository_id: Option<RepositoryId>) -> Option<SkillScope> {
        let local = repository_id.and_then(|id| {
            self.repository_overrides
                .iter()
                .find(|o| o.repository_id == id)
                .map(|o| (id, o.hidden))
        });
        match local {
            Some((id, true)) => Some(SkillScope::Repository(id)),
            Some((_, false)) => None,
            None => self.hidden_globally.then_some(SkillScope::Global),
        }
    }
}

/// A skill a run hides, and the scope that hid it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HiddenSkill {
    pub name: SkillName,
    pub scope: SkillScope,
}

impl HiddenSkill {
    /// Where it was hidden, as a `run_skills` row's source: `global` or `repository`.
    #[must_use]
    pub const fn source(&self) -> &'static str {
        match self.scope {
            SkillScope::Global => "global",
            SkillScope::Repository(_) => "repository",
        }
    }

    /// Why the run left it out, as a `run_skills` row's skip reason.
    #[must_use]
    pub const fn skip_reason(&self) -> &'static str {
        match self.scope {
            SkillScope::Global => "hidden in Settings",
            SkillScope::Repository(_) => "hidden for this repository",
        }
    }
}

/// The skills a run in `repository_id` hides, by name, from every skill's visibility.
#[must_use]
pub fn hidden_skills(
    visibility: &[SkillVisibility],
    repository_id: Option<RepositoryId>,
) -> Vec<HiddenSkill> {
    let mut hidden: Vec<HiddenSkill> = visibility
        .iter()
        .filter_map(|skill| {
            skill.hidden_for(repository_id).map(|scope| HiddenSkill {
                name: skill.name.clone(),
                scope,
            })
        })
        .collect();
    hidden.sort_by(|a, b| a.name.cmp(&b.name));
    hidden
}

/// What a run on a driver that cannot hide skills says about the ones it was asked to hide.
#[must_use]
pub fn unhideable_skills_warning(driver: &str, hidden: &[HiddenSkill]) -> String {
    let names: Vec<&str> = hidden.iter().map(|skill| skill.name.as_str()).collect();
    format!(
        "{driver} cannot hide skills, so these hidden skills may still load: {}.",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_skill_spec() {
        for good in [
            "ot-loop",
            "a",
            "pdf",
            "github-pull-request",
            "plugin:skill-x",
        ] {
            assert!(good.parse::<SkillName>().is_ok(), "{good}");
        }
        for bad in [
            "",
            "Upper",
            "-lead",
            "trail-",
            "two--hyphens",
            "a b",
            "a:b:c",
            ":x",
            "x:",
        ] {
            assert!(bad.parse::<SkillName>().is_err(), "{bad}");
        }
        assert!("a".repeat(SKILL_NAME_MAX + 1).parse::<SkillName>().is_err());
    }

    #[test]
    fn a_repository_override_wins_over_the_global_setting() -> Result<(), SkillNameError> {
        let mine = RepositoryId::new_v7();
        let other = RepositoryId::new_v7();
        let skills = [
            SkillVisibility {
                name: "deploy".parse()?,
                hidden_globally: true,
                repository_overrides: vec![SkillRepositoryOverride {
                    repository_id: mine,
                    hidden: false,
                }],
            },
            SkillVisibility {
                name: "blog".parse()?,
                hidden_globally: false,
                repository_overrides: vec![SkillRepositoryOverride {
                    repository_id: mine,
                    hidden: true,
                }],
            },
        ];
        let names = |hidden: Vec<HiddenSkill>| -> Vec<(String, &'static str)> {
            hidden
                .into_iter()
                .map(|skill| (skill.name.to_string(), skill.source()))
                .collect()
        };
        assert_eq!(
            names(hidden_skills(&skills, Some(mine))),
            [("blog".to_owned(), "repository")]
        );
        assert_eq!(
            names(hidden_skills(&skills, Some(other))),
            [("deploy".to_owned(), "global")]
        );
        assert_eq!(
            names(hidden_skills(&skills, None)),
            [("deploy".to_owned(), "global")]
        );
        Ok(())
    }
}
