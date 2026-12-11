//! The demo daemon's repository skills: a few canned skills per source, with files (a script, an
//! image and a log that is too large to show), so the Skills tab and a skill's screen have
//! something to draw. The same data answers `repository.skills`, `repository.readSkill` and
//! `skills.catalog`.

use ot_client::domain::{
    RepositoryId, SkillName, SkillRepositoryOverride, SkillVisibility, UnixMillis,
};
use ot_client::{
    CatalogSkill, DiffHunk, DiffLine, DiffLineKind, DiscoveredSkill, RepositorySkills,
    SkillCatalog, SkillCopy, SkillCopyDifference, SkillDifferences, SkillFileBody,
    SkillFileComparison, SkillFileContent, SkillFileDifference, SkillFileEntry, SkillFolder,
    SkillFrontmatterField, SkillLineDifference, SkillSource,
};

use super::{MemoryDaemon, State, not_found};
use crate::client::Fallible;

/// The demo repository the repository skills belong to (apex).
pub(super) const APEX: u128 = 5_001;
/// The demo's second repository, whose skills fill the Skills screen.
pub(super) const MONOREPO: u128 = 5_002;

const CHECK_SCRIPT: &str = "#!/usr/bin/env bash
# Fail when a commit message, PR title or PR body carries tool or model attribution.
set -euo pipefail

file=\"${1:?usage: check-attribution.sh <file>}\"

patterns=(
  'Co-authored-by:.*(assistant|bot)'
  'Generated with '
  'noreply@'
)

status=0
for pattern in \"${patterns[@]}\"; do
  if grep -Eiq -- \"$pattern\" \"$file\"; then
    echo \"attribution found: $pattern\" >&2
    status=1
  fi
done

if [ \"$status\" -ne 0 ]; then
  echo \"remove the attribution lines and try again\" >&2
fi
exit \"$status\"
";

const PR_BODY: &str = "# Pull requests

## Before you start

- Work on a branch cut from the default branch. Never push to the default branch directly.
- Run the repository's local gate and see it pass before the push.

## Steps

1. Read every commit since the merge base and the full diff.
2. Write the title as a conventional commit: `type(scope): subject`.
3. Run `scripts/check.sh` on the title and body.
4. Open the pull request as a draft.

```
gh pr create --draft --title \"$TITLE\" --body-file \"$BODY\"
```
";

/// An older copy of [`PR_BODY`], which only lacks lines of it.
const OLD_PR_BODY: &str = "# Pull requests

## Steps

1. Read every commit since the merge base and the full diff.
2. Write the title as a conventional commit: `type(scope): subject`.
3. Run `scripts/check.sh` on the title and body.
4. Open the pull request as a draft.
";

struct Skill {
    source: SkillSource,
    /// The repository of a [`SkillSource::Repository`] skill.
    repository: u128,
    plugin: Option<&'static str>,
    folder: &'static str,
    name: &'static str,
    description: &'static str,
    body: &'static str,
    /// Extra files: (path, kind).
    files: &'static [(&'static str, Extra)],
}

#[derive(Clone, Copy)]
enum Extra {
    Text(&'static str),
    Binary(u64),
    Large(u64),
}

const SKILLS: &[Skill] = &[
    Skill {
        repository: APEX,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/apex/.claude/skills/github-pull-request",
        name: "github-pull-request",
        description: "Create or update a pull request from the branch commits and diff",
        body: PR_BODY,
        files: &[
            ("scripts/check.sh", Extra::Text(CHECK_SCRIPT)),
            ("assets/flow.png", Extra::Binary(48_200)),
            ("references/ci-history.log", Extra::Large(2_400_000)),
        ],
    },
    Skill {
        repository: APEX,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/apex/.claude/skills/ot-loop",
        name: "ot-loop",
        description: "Drive one OpenThrottle plan to a pull request, a task at a time",
        body: "# OT loop\n\nRun a plan task by task in an isolated worktree.\n\n- Read the plan.\n- Do the next task.\n- Open the pull request.\n",
        files: &[],
    },
    Skill {
        repository: APEX,
        source: SkillSource::Mac,
        plugin: None,
        folder: "/Users/demo/.claude/skills/graphify",
        name: "graphify",
        description: "Turn any input into a knowledge graph",
        body: "# Graphify\n\nTurn code, documents and papers into a knowledge graph.\n",
        files: &[],
    },
    Skill {
        repository: APEX,
        source: SkillSource::Mac,
        plugin: None,
        folder: "/Users/demo/.agents/skills/dataviz",
        name: "dataviz",
        description: "Chart and dashboard conventions for any output medium",
        body: "# Data visualisation\n\nRead this before drawing a chart.\n",
        files: &[],
    },
    Skill {
        repository: APEX,
        source: SkillSource::Plugin,
        plugin: Some("anthropic-skills"),
        folder: "/Users/demo/.claude/plugins/cache/anthropic-skills/skills/docx",
        name: "anthropic-skills:docx",
        description: "Create, read and edit Word documents",
        body: "# Word documents\n\nUse this for any .docx file.\n",
        files: &[],
    },
    Skill {
        repository: MONOREPO,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/openthrottle/.claude/skills/github-commit",
        name: "github-commit",
        description: "Stage changes and create a conventional commit from the diff",
        body: "# Commits\n\nWrite the subject as `type(scope): subject`.\n",
        files: &[],
    },
    Skill {
        repository: MONOREPO,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/openthrottle/.claude/skills/github-pull-request",
        name: "github-pull-request",
        description: "Create or update a pull request from the branch commits and diff",
        body: OLD_PR_BODY,
        files: &[],
    },
    Skill {
        repository: MONOREPO,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/openthrottle/.claude/skills/github-squash",
        name: "github-squash",
        description: "Squash a branch into one conventional commit",
        body: "# Squash\n\nKeep the footers.\n",
        files: &[],
    },
    Skill {
        repository: MONOREPO,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/openthrottle/.claude/skills/ot-loop-apex",
        name: "ot-loop-apex",
        description: "Drive one OpenThrottle plan in apex to a pull request",
        body: "# OT loop in apex\n\nRun the plan a task at a time.\n",
        files: &[],
    },
    Skill {
        repository: MONOREPO,
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/openthrottle/.claude/skills/ot-plans",
        name: "ot-plans",
        description: "OpenThrottle plans and tasks via the OT MCP server",
        body: "# Plans\n\nPlans live in OpenThrottle, never in files.\n",
        files: &[],
    },
];

fn applies(skill: &Skill, repository: RepositoryId) -> bool {
    skill.source != SkillSource::Repository
        || repository == RepositoryId::from(super::id(skill.repository))
}

/// What the demo's Settings and apex say about skills: one hidden in Settings, one hidden for
/// apex, and an override for a skill that is not on disk.
pub(super) fn seed(state: &mut State) {
    let apex = RepositoryId::from(super::id(APEX));
    let name = |text: &str| text.parse::<SkillName>().ok();
    let mut rows = Vec::new();
    if let Some(name) = name("dataviz") {
        rows.push(SkillVisibility {
            name,
            hidden_globally: true,
            repository_overrides: Vec::new(),
        });
    }
    for skill in ["ot-loop", "legacy-deploy"] {
        if let Some(name) = name(skill) {
            rows.push(SkillVisibility {
                name,
                hidden_globally: false,
                repository_overrides: vec![SkillRepositoryOverride {
                    repository_id: apex,
                    hidden: true,
                }],
            });
        }
    }
    state.mcp.seed_skills(rows);
}

fn frontmatter(skill: &Skill) -> Vec<SkillFrontmatterField> {
    let name = skill.name.rsplit(':').next().unwrap_or(skill.name);
    vec![
        SkillFrontmatterField {
            key: "name".to_owned(),
            value: name.to_owned(),
        },
        SkillFrontmatterField {
            key: "description".to_owned(),
            value: skill.description.to_owned(),
        },
    ]
}

fn skill_text(skill: &Skill) -> String {
    let name = skill.name.rsplit(':').next().unwrap_or(skill.name);
    format!(
        "---\nname: {name}\ndescription: {}\n---\n{}",
        skill.description, skill.body
    )
}

fn line_count(text: &str) -> u32 {
    u32::try_from(text.lines().count()).unwrap_or(u32::MAX)
}

fn entry(path: &str, text: Option<&str>, bytes: u64) -> SkillFileEntry {
    SkillFileEntry {
        path: path.to_owned(),
        bytes,
        lines: text.map(line_count),
    }
}

fn files(skill: &Skill) -> Vec<SkillFileEntry> {
    let text = skill_text(skill);
    let mut files = vec![entry("SKILL.md", Some(&text), text.len() as u64)];
    for (path, extra) in skill.files {
        files.push(match extra {
            Extra::Text(t) => entry(path, Some(t), t.len() as u64),
            Extra::Binary(bytes) | Extra::Large(bytes) => entry(path, None, *bytes),
        });
    }
    files
}

/// How the demo's copies of a skill differ: the first is the reference, and the others are older,
/// their `SKILL.md` only lacking lines of its.
fn differences(copies: &[&Skill]) -> Option<SkillDifferences> {
    let (reference, rest) = copies.split_first()?;
    if rest.iter().all(|copy| copy.body == reference.body) {
        return None;
    }
    let paths = |skill: &Skill| -> Vec<String> {
        skill.files.iter().map(|(p, _)| (*p).to_owned()).collect()
    };
    let only_in = |a: &Skill, b: &Skill| -> Vec<String> {
        let other = paths(b);
        paths(a)
            .into_iter()
            .filter(|p| !other.contains(p))
            .collect()
    };
    let lines = |skill: &Skill| line_count(&skill_text(skill));
    Some(SkillDifferences {
        reference: reference.folder.to_owned(),
        copies: rest
            .iter()
            .map(|copy| {
                let differs = copy.body != reference.body;
                let behind = lines(reference).saturating_sub(lines(copy));
                SkillCopyDifference {
                    path: copy.folder.to_owned(),
                    differing: differs.then(|| "SKILL.md".to_owned()).into_iter().collect(),
                    missing: only_in(reference, copy),
                    extra: only_in(copy, reference),
                    skill_file: differs.then_some(SkillLineDifference {
                        lines: behind,
                        only_in_reference: behind,
                        only_in_copy: 0,
                    }),
                    older: differs,
                }
            })
            .collect(),
    })
}

/// The lines of `to` against `from`'s, as one hunk: enough for the demo's copies, of which one
/// only lacks lines of the other.
fn line_difference(from: &str, to: &str) -> SkillFileDifference {
    let (old, new): (Vec<&str>, Vec<&str>) = (from.lines().collect(), to.lines().collect());
    let (mut at_old, mut at_new) = (0, 0);
    let mut lines = Vec::new();
    let (mut additions, mut deletions) = (0, 0);
    while at_old < old.len() || at_new < new.len() {
        let (kind, text) = match (old.get(at_old), new.get(at_new)) {
            (Some(a), Some(b)) if a == b => {
                at_old += 1;
                at_new += 1;
                (DiffLineKind::Context, *a)
            }
            (a, Some(b)) if a.is_none_or(|a| new[at_new..].contains(a)) => {
                at_new += 1;
                additions += 1;
                (DiffLineKind::Added, *b)
            }
            (Some(a), _) => {
                at_old += 1;
                deletions += 1;
                (DiffLineKind::Removed, *a)
            }
            (None, _) => break,
        };
        lines.push(DiffLine {
            kind,
            text: text.to_owned(),
            no_newline_at_eof: false,
        });
    }
    if additions + deletions == 0 {
        return SkillFileDifference::Same;
    }
    let (old_lines, new_lines) = (line_count(from), line_count(to));
    let (old_start, new_start) = (old_lines.min(1), new_lines.min(1));
    SkillFileDifference::Lines {
        additions,
        deletions,
        hunks: vec![DiffHunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            header: format!("@@ -{old_start},{old_lines} +{new_start},{new_lines} @@"),
            lines,
        }],
    }
}

/// The demo's `skills.compareCopies`.
pub(super) fn compare_copies(
    name: String,
    from: String,
    to: String,
    file: String,
) -> Fallible<SkillFileComparison> {
    let body = |folder: &str| -> Fallible<Option<SkillFileBody>> {
        let skill = SKILLS
            .iter()
            .find(|s| s.name == name && s.folder == folder)
            .ok_or_else(|| not_found("skill copy"))?;
        if file == "SKILL.md" {
            return Ok(Some(SkillFileBody::Text {
                text: skill_text(skill),
            }));
        }
        Ok(skill
            .files
            .iter()
            .find(|(path, _)| *path == file)
            .map(|(_, extra)| match extra {
                Extra::Text(text) => SkillFileBody::Text {
                    text: (*text).to_owned(),
                },
                Extra::Binary(_) => SkillFileBody::NotPreviewable,
                Extra::Large(_) => SkillFileBody::TooLarge,
            }))
    };
    let (old, new) = (body(&from)?, body(&to)?);
    let (in_from, in_to) = (old.is_some(), new.is_some());
    let text = |body: Option<SkillFileBody>| match body {
        None => Ok(String::new()),
        Some(SkillFileBody::Text { text }) => Ok(text),
        Some(SkillFileBody::TooLarge) => Err(SkillFileDifference::TooLarge),
        Some(SkillFileBody::NotPreviewable) => Err(SkillFileDifference::NotPreviewable),
    };
    let difference = match (text(old), text(new)) {
        _ if !in_from && !in_to => return Err(not_found("file")),
        (Ok(old), Ok(new)) => line_difference(&old, &new),
        (Err(difference), _) | (_, Err(difference)) => difference,
    };
    Ok(SkillFileComparison {
        name,
        file,
        from,
        to,
        in_from,
        in_to,
        difference,
    })
}

impl MemoryDaemon {
    /// The demo's `skills.catalog`: every canned skill, one entry per name.
    pub(super) fn skill_catalog_now(&self) -> SkillCatalog {
        let visibility = self.skills_now();
        let mut names: Vec<&str> = SKILLS.iter().map(|s| s.name).collect();
        names.sort_unstable();
        names.dedup();
        let skills = names
            .into_iter()
            .map(|name| {
                let found: Vec<&Skill> = SKILLS.iter().filter(|s| s.name == name).collect();
                let setting = visibility.iter().find(|v| v.name.as_str() == name);
                let repository = |s: &Skill| {
                    (s.source == SkillSource::Repository)
                        .then(|| RepositoryId::from(super::id(s.repository)))
                };
                let differences = differences(&found);
                CatalogSkill {
                    name: name.to_owned(),
                    valid_name: name.parse::<SkillName>().is_ok(),
                    description: found.first().map(|s| s.description.to_owned()),
                    copies: found
                        .iter()
                        .map(|s| SkillCopy {
                            source: s.source,
                            repository_id: repository(s),
                            plugin: s.plugin.map(str::to_owned),
                            path: s.folder.to_owned(),
                            files: files(s),
                            truncated: false,
                        })
                        .collect(),
                    repository_ids: found.iter().filter_map(|s| repository(s)).collect(),
                    differs: differences.is_some(),
                    differences,
                    hidden_globally: setting.is_some_and(|v| v.hidden_globally),
                    repository_overrides: setting
                        .map_or_else(Vec::new, |v| v.repository_overrides.clone()),
                }
            })
            .collect();
        SkillCatalog {
            skills,
            scanned_at: UnixMillis::now(),
        }
    }

    pub(super) fn repository_skills_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<RepositorySkills> {
        if !self
            .state()
            .repositories
            .iter()
            .any(|r| r.id == repository_id)
        {
            return Err(not_found("repository"));
        }
        let skills = SKILLS
            .iter()
            .filter(|s| applies(s, repository_id))
            .map(|s| DiscoveredSkill {
                name: s.name.to_owned(),
                valid_name: s.name.parse::<SkillName>().is_ok(),
                description: Some(s.description.to_owned()),
                source: s.source,
                path: s.folder.to_owned(),
                skill_file: format!("{}/SKILL.md", s.folder),
                plugin: s.plugin.map(str::to_owned),
            })
            .collect();
        Ok(RepositorySkills {
            skills,
            scanned_at: UnixMillis::now(),
        })
    }

    pub(super) fn read_skill_now(
        &self,
        repository_id: RepositoryId,
        skill_path: &str,
        file: Option<&str>,
    ) -> Fallible<SkillFolder> {
        let skill = SKILLS
            .iter()
            .find(|s| s.folder == skill_path && applies(s, repository_id))
            .ok_or_else(|| not_found("skill folder"))?;
        let text = skill_text(skill);
        let files = files(skill);
        let wanted = file.unwrap_or("SKILL.md");
        let content = if wanted == "SKILL.md" {
            SkillFileContent {
                path: wanted.to_owned(),
                bytes: text.len() as u64,
                lines: Some(line_count(&text)),
                body: SkillFileBody::Text { text },
            }
        } else {
            let (_, extra) = skill
                .files
                .iter()
                .find(|(path, _)| *path == wanted)
                .ok_or_else(|| not_found("file"))?;
            match extra {
                Extra::Text(t) => SkillFileContent {
                    path: wanted.to_owned(),
                    bytes: t.len() as u64,
                    lines: Some(line_count(t)),
                    body: SkillFileBody::Text {
                        text: (*t).to_owned(),
                    },
                },
                Extra::Binary(bytes) => SkillFileContent {
                    path: wanted.to_owned(),
                    bytes: *bytes,
                    lines: None,
                    body: SkillFileBody::NotPreviewable,
                },
                Extra::Large(bytes) => SkillFileContent {
                    path: wanted.to_owned(),
                    bytes: *bytes,
                    lines: None,
                    body: SkillFileBody::TooLarge,
                },
            }
        };
        Ok(SkillFolder {
            path: skill_path.to_owned(),
            files,
            truncated: false,
            frontmatter: frontmatter(skill),
            file: content,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_demo_has_a_differing_pair_whose_older_copy_only_lacks_lines() {
        let copies: Vec<&Skill> = SKILLS
            .iter()
            .filter(|s| s.name == "github-pull-request")
            .collect();
        let found = differences(&copies).expect("a differing pair");
        assert_eq!(found.reference, copies[0].folder);
        let [copy] = found.copies.as_slice() else {
            panic!("{found:?}");
        };
        assert_eq!(copy.differing, ["SKILL.md"]);
        assert_eq!(copy.missing.len(), 3);
        assert!(copy.skill_file.is_some_and(|l| l.lines > 0));
        let mut newer = PR_BODY.lines();
        assert!(OLD_PR_BODY.lines().all(|old| newer.any(|line| line == old)));
    }
}
