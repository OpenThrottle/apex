//! The commit message the app proposes when a pull request is merged (plan 01a2a1b0).
//!
//! The agent's own commits may carry credits to a tool or a model: a `Co-authored-by:` naming it,
//! a "Generated with …" line. The proposed message leaves those out and keeps everything else: the
//! `Plan-Id:` and `Task-Id:` footers and a human's `Co-authored-by:`. The line rules follow
//! `skills/github-pull-request/scripts/attribution-patterns.sh` (line-anchored, case-insensitive:
//! `co-authored-by:`, `made-with:`, `generated with `, `made with `, 🤖), except that a
//! `Co-authored-by:` is dropped only when it names an agent, since a human co-author is credit
//! that is wanted. Only the message the app sends changes; the branch's history never does.

use crate::pull_request::PullRequestCommit;
use crate::pull_request_write::MergeMethod;

/// Words that, as a whole word in a `Co-authored-by:` line, name a tool or a model.
const AGENT_WORDS: [&str; 18] = [
    "claude",
    "anthropic",
    "copilot",
    "cursor",
    "codex",
    "openai",
    "chatgpt",
    "gpt",
    "gemini",
    "aider",
    "devin",
    "cline",
    "windsurf",
    "opencode",
    "bot",
    "assistant",
    "agent",
    "openthrottle",
];

fn is_co_author(lower: &str) -> bool {
    lower.starts_with("co-authored-by:")
}

/// Whether a `Co-authored-by:` line (lower-cased) names an agent.
fn names_agent(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| AGENT_WORDS.contains(&word))
}

/// Whether `line` credits a tool or a model.
#[must_use]
pub fn is_agent_credit(line: &str) -> bool {
    let lower = line.trim_start().to_lowercase();
    if is_co_author(&lower) {
        return names_agent(&lower);
    }
    ["made-with:", "generated with ", "made with ", "🤖"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// `message` without the lines that credit a tool or a model, and without the blank lines that
/// leaves behind at the end or in a row.
#[must_use]
pub fn strip_agent_credits(message: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in message.lines().filter(|l| !is_agent_credit(l)) {
        if line.trim().is_empty() && out.last().is_none_or(|last| last.trim().is_empty()) {
            continue;
        }
        out.push(line.trim_end());
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// A footer line: `Token: value` with a token of letters and hyphens.
fn is_trailer(line: &str) -> bool {
    line.split_once(": ").is_some_and(|(token, value)| {
        !value.trim().is_empty()
            && !token.is_empty()
            && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// The message proposed for a merge: its title and body.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProposedMerge {
    pub title: String,
    pub body: String,
}

/// What the app proposes for merging pull request `number` with `method`.
///
/// A squash is titled like the pull request and lists its commits, then the footers the commits
/// carried, once each. A merge commit says which branch it merges. A rebase makes no commit of its
/// own, so it proposes nothing. With `strip`, credits to an agent are left out of all of it.
#[must_use]
pub fn propose_merge_message(
    method: MergeMethod,
    number: u64,
    title: &str,
    head: Option<&str>,
    commits: &[PullRequestCommit],
    strip: bool,
) -> ProposedMerge {
    let keep = |text: String| {
        if strip {
            strip_agent_credits(&text)
        } else {
            text
        }
    };
    match method {
        MergeMethod::Rebase => ProposedMerge::default(),
        MergeMethod::Merge => ProposedMerge {
            title: head.map_or_else(
                || format!("Merge pull request #{number}"),
                |head| format!("Merge pull request #{number} from {head}"),
            ),
            body: keep(title.to_owned()),
        },
        MergeMethod::Squash => {
            let mut bullets = Vec::new();
            let mut footers: Vec<String> = Vec::new();
            for commit in commits {
                let mut prose = Vec::new();
                let commit_body = keep(commit.body.clone());
                for line in commit_body.lines() {
                    if is_trailer(line) {
                        let line = line.trim().to_owned();
                        if !footers.contains(&line) {
                            footers.push(line);
                        }
                    } else {
                        prose.push(line.trim_end());
                    }
                }
                let prose = prose.join("\n").trim().to_owned();
                let headline = keep(commit.headline.clone());
                if headline.is_empty() {
                    continue;
                }
                let mut bullet = format!("* {headline}");
                if !prose.is_empty() {
                    for line in prose.lines() {
                        bullet.push_str("\n  ");
                        bullet.push_str(line);
                    }
                }
                bullets.push(bullet);
            }
            let mut body = bullets.join("\n");
            if !footers.is_empty() {
                if !body.is_empty() {
                    body.push_str("\n\n");
                }
                body.push_str(&footers.join("\n"));
            }
            ProposedMerge {
                title: format!("{title} (#{number})"),
                body,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(headline: &str, body: &str) -> PullRequestCommit {
        PullRequestCommit {
            sha: "a".repeat(40),
            headline: headline.to_owned(),
            body: body.to_owned(),
            author: None,
        }
    }

    const BODY: &str = "More detail.\n\nCo-authored-by: Claude <noreply@anthropic.com>\n\
        Co-authored-by: Ada Lovelace <ada@example.com>\n\
        🤖 Generated with Claude Code\nPlan-Id: 11111111-1111-1111-1111-111111111111\n\
        Task-Id: 22222222-2222-2222-2222-222222222222";

    #[test]
    fn agent_credits_go_and_human_ones_stay() {
        let out = strip_agent_credits(&format!("feat: thing\n\n{BODY}"));
        assert!(!out.to_lowercase().contains("claude"));
        assert!(!out.to_lowercase().contains("generated with"));
        assert!(out.contains("Co-authored-by: Ada Lovelace <ada@example.com>"));
        assert!(out.contains("Plan-Id: 11111111-1111-1111-1111-111111111111"));
        assert!(out.contains("Task-Id: 22222222-2222-2222-2222-222222222222"));
    }

    #[test]
    fn a_human_whose_name_contains_a_marker_is_kept() {
        let line = "Co-authored-by: Ron Abbott <abbott@example.com>";
        assert_eq!(strip_agent_credits(line), line);
        assert!(is_agent_credit("Co-Authored-By: dependabot[bot] <x@y.z>"));
        assert!(is_agent_credit("  Generated with Cursor"));
    }

    #[test]
    fn a_squash_message_lists_commits_and_keeps_footers_once() {
        let commits = [
            commit("feat: one", BODY),
            commit(
                "fix: two",
                &format!("{BODY}\nCo-authored-by: Claude <noreply@anthropic.com>"),
            ),
        ];
        let proposed = propose_merge_message(
            MergeMethod::Squash,
            7,
            "Add the thing",
            Some("feature"),
            &commits,
            true,
        );
        assert_eq!(proposed.title, "Add the thing (#7)");
        assert!(proposed.body.starts_with("* feat: one\n  More detail."));
        assert!(proposed.body.contains("* fix: two"));
        let lower = proposed.body.to_lowercase();
        assert!(!lower.contains("claude") && !lower.contains("generated with"));
        assert!(!proposed.body.contains('🤖'));
        assert_eq!(proposed.body.matches("Plan-Id:").count(), 1);
        assert_eq!(proposed.body.matches("Task-Id:").count(), 1);
        assert_eq!(proposed.body.matches("Ada Lovelace").count(), 1);
    }

    #[test]
    fn with_stripping_off_the_credits_stay() {
        let commits = [commit("feat: one", BODY)];
        let proposed = propose_merge_message(MergeMethod::Squash, 7, "Add", None, &commits, false);
        assert!(proposed.body.contains("Claude <noreply@anthropic.com>"));
    }

    #[test]
    fn a_merge_commit_names_its_branch_and_a_rebase_proposes_nothing() {
        let merged =
            propose_merge_message(MergeMethod::Merge, 7, "Add", Some("feature"), &[], true);
        assert_eq!(merged.title, "Merge pull request #7 from feature");
        assert_eq!(merged.body, "Add");
        let rebased = propose_merge_message(MergeMethod::Rebase, 7, "Add", None, &[], true);
        assert_eq!(rebased, ProposedMerge::default());
    }
}
