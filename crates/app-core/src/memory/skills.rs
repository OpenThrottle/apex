//! The demo daemon's repository skills: a few canned skills per source, with files (a script, an
//! image and a log that is too large to show), so the Skills tab and a skill's screen have
//! something to draw. The same data answers `repository.skills` and `repository.readSkill`.

use ot_client::domain::{
    RepositoryId, SkillName, SkillRepositoryOverride, SkillVisibility, UnixMillis,
};
use ot_client::{
    DiscoveredSkill, RepositorySkills, SkillFileBody, SkillFileContent, SkillFileEntry,
    SkillFolder, SkillFrontmatterField, SkillSource,
};

use super::{MemoryDaemon, State, not_found};
use crate::client::Fallible;

/// The demo repository the repository skills belong to (apex).
const APEX: u128 = 5_001;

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

struct Skill {
    source: SkillSource,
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
        source: SkillSource::Repository,
        plugin: None,
        folder: "/Users/demo/code/apex/.claude/skills/ot-loop",
        name: "ot-loop",
        description: "Drive one OpenThrottle plan to a pull request, a task at a time",
        body: "# OT loop\n\nRun a plan task by task in an isolated worktree.\n\n- Read the plan.\n- Do the next task.\n- Open the pull request.\n",
        files: &[],
    },
    Skill {
        source: SkillSource::Mac,
        plugin: None,
        folder: "/Users/demo/.claude/skills/graphify",
        name: "graphify",
        description: "Turn any input into a knowledge graph",
        body: "# Graphify\n\nTurn code, documents and papers into a knowledge graph.\n",
        files: &[],
    },
    Skill {
        source: SkillSource::Mac,
        plugin: None,
        folder: "/Users/demo/.agents/skills/dataviz",
        name: "dataviz",
        description: "Chart and dashboard conventions for any output medium",
        body: "# Data visualisation\n\nRead this before drawing a chart.\n",
        files: &[],
    },
    Skill {
        source: SkillSource::Plugin,
        plugin: Some("anthropic-skills"),
        folder: "/Users/demo/.claude/plugins/cache/anthropic-skills/skills/docx",
        name: "anthropic-skills:docx",
        description: "Create, read and edit Word documents",
        body: "# Word documents\n\nUse this for any .docx file.\n",
        files: &[],
    },
];

fn applies(skill: &Skill, repository: RepositoryId) -> bool {
    skill.source != SkillSource::Repository || repository == RepositoryId::from(super::id(APEX))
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

impl MemoryDaemon {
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
        let mut files = vec![entry("SKILL.md", Some(&text), text.len() as u64)];
        for (path, extra) in skill.files {
            files.push(match extra {
                Extra::Text(t) => entry(path, Some(t), t.len() as u64),
                Extra::Binary(bytes) | Extra::Large(bytes) => entry(path, None, *bytes),
            });
        }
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
