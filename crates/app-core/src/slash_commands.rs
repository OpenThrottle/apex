//! The composer's `/` menu (plan b8f7f54e, board 4 B of plan 01a26c40): which `/word` the caret
//! is in, what picking an entry writes, and the entries a query offers: the chat's session
//! commands ([`crate::session_commands`]), the skills its agent can run (`skills.available`) and
//! the project actions of the thread's repository ([`crate::actions`]), ranked by slug and
//! description with `ot-commander`, each kind under its own heading.
//!
//! A `/` opens the menu at any word start (the start of the draft or after whitespace), and its
//! query runs from the `/` to the caret with no whitespace and no further `/` in it, so a path
//! (`src/main.rs`, `/usr/bin`) or a URL (`https://…`) opens nothing. A skill is sent as the
//! literal text `/slug args`; the agent CLI runs it. An action runs when picked.

use ot_client::SkillEntry;
use ot_client::domain::{AgentCommand, ProjectActionId};

use crate::commander::HighlightRange;
use crate::session_commands::SessionCommand;

/// The most entries the `/` menu shows.
pub const SLASH_LIMIT: usize = 50;

/// The `/word` the caret is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashToken {
    /// The UTF-16 offset of the `/` (always a word start).
    pub anchor: u32,
    /// What follows the `/` up to the caret.
    pub query: String,
    /// The UTF-16 offset of the caret (what a pick replaces up to).
    pub caret: u32,
}

/// The `/` command the caret (UTF-16) is in, if any: the `/` starts a word (it is the draft's first
/// character or follows whitespace), the caret is after it, and nothing between them is whitespace
/// or another `/`. `hi /x` is one, as is `hi\n/x`; `src/x`, `/usr/bin` and `https://x` are none.
#[must_use]
pub fn detect(draft: &str, caret: u32) -> Option<SlashToken> {
    let caret_byte = byte_offset(draft, caret);
    let before = &draft[..caret_byte];
    let word_start = before.rfind(char::is_whitespace).map_or(0, |at| {
        at + before[at..].chars().next().map_or(1, char::len_utf8)
    });
    let query = before[word_start..].strip_prefix('/')?;
    if query.contains('/') {
        return None;
    }
    Some(SlashToken {
        anchor: utf16_len(&draft[..word_start]),
        query: query.to_owned(),
        caret: utf16_len(before),
    })
}

/// `draft` with the token's `/query` taken out, and the caret (UTF-16) where it was: what picking
/// an action leaves, the rest of the message kept. One space next to it goes too, so no double
/// space is left.
#[must_use]
pub fn remove(draft: &str, token: &SlashToken) -> (String, u32) {
    let mut start = byte_offset(draft, token.anchor);
    let mut end = byte_offset(draft, token.caret).max(start);
    if draft[end..].starts_with(' ') {
        end += 1;
    } else if draft[..start].ends_with(' ') {
        start -= 1;
    }
    let mut out = String::with_capacity(draft.len());
    out.push_str(&draft[..start]);
    let caret = utf16_len(&out);
    out.push_str(&draft[end..]);
    (out, caret)
}

/// `draft` with the token's `/query` replaced by `/<slug> `, and the caret (UTF-16) just after the
/// space (v1's `insertSlashCommand`). Text after the caret stays; a space already there is used
/// instead of a second one.
#[must_use]
pub fn insert(draft: &str, token: &SlashToken, slug: &str) -> (String, u32) {
    let start = byte_offset(draft, token.anchor);
    let end = byte_offset(draft, token.caret).max(start);
    let rest = &draft[end..];
    let rest = rest.strip_prefix(' ').unwrap_or(rest);
    let inserted = format!("/{slug} ");
    let mut out = String::with_capacity(draft.len() + inserted.len());
    out.push_str(&draft[..start]);
    out.push_str(&inserted);
    let caret = utf16_len(&out);
    out.push_str(rest);
    (out, caret)
}

/// The `/word` a draft is, when it is nothing else (spaces around allowed): where session
/// commands are offered, and what picking one clears.
#[must_use]
pub fn whole_draft_word(draft: &str) -> Option<&str> {
    let word = draft.trim().strip_prefix('/')?;
    (!word.contains(char::is_whitespace)).then_some(word)
}

/// What kind of entry it is; the menu ranks commands and skills together, under one heading, and
/// the actions after them under their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SlashSection {
    /// The chat's session commands: only while the draft is nothing but the `/word`.
    Commands,
    Skills,
    /// The agent CLI's own commands, built in and custom, under the agent's name.
    Agent,
    /// The project actions of the thread's repository.
    Actions,
}

impl SlashSection {
    /// The group it is ranked and headed in.
    #[must_use]
    pub const fn group(self) -> Self {
        match self {
            Self::Commands | Self::Skills => Self::Skills,
            Self::Agent => Self::Agent,
            Self::Actions => Self::Actions,
        }
    }
}

/// One entry the `/` menu can offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashEntry {
    /// What follows the `/`: `clear`, `review`, `plugin:skill`, `git-status`.
    pub slug: String,
    pub description: String,
    /// A session command runs when picked.
    pub command: Option<SessionCommand>,
    /// A project action runs when picked. With no command and no action it is a skill, inserted
    /// as `/slug `.
    pub action: Option<ProjectActionId>,
    pub section: SlashSection,
    /// Half-open `char` ranges of `slug` the query matched.
    pub highlights: Vec<HighlightRange>,
}

impl SlashEntry {
    #[must_use]
    pub fn session(command: SessionCommand) -> Self {
        Self {
            slug: command.slash_name().to_owned(),
            description: command.description().to_owned(),
            command: Some(command),
            action: None,
            section: SlashSection::Commands,
            highlights: Vec::new(),
        }
    }

    #[must_use]
    pub fn skill(skill: &SkillEntry) -> Self {
        Self {
            slug: skill.slug.clone(),
            description: skill.description.clone().unwrap_or_default(),
            command: None,
            action: None,
            section: SlashSection::Skills,
            highlights: Vec::new(),
        }
    }

    /// `/goal` (plan 01a29437): it takes words after it, so picking it writes `/goal `.
    #[must_use]
    pub fn goal() -> Self {
        Self {
            slug: "goal".to_owned(),
            description: "Keep working until your criteria are met".to_owned(),
            command: None,
            action: None,
            section: SlashSection::Commands,
            highlights: Vec::new(),
        }
    }

    /// `/secret` (plan 01a2c5bb): picking it opens the sheet that adds one, and writes nothing.
    #[must_use]
    pub fn secret() -> Self {
        Self {
            slug: "secret".to_owned(),
            description: "Give the agent a key or password in a private file".to_owned(),
            command: None,
            action: None,
            section: SlashSection::Commands,
            highlights: Vec::new(),
        }
    }

    /// `/usage-limits` (plan 01a2d21c): picking it opens a card above the composer, and sends nothing.
    #[must_use]
    pub fn usage_limits() -> Self {
        Self {
            slug: "usage-limits".to_owned(),
            description: "Show what is left of this agent\u{2019}s subscription limits".to_owned(),
            command: None,
            action: None,
            section: SlashSection::Commands,
            highlights: Vec::new(),
        }
    }

    /// `/side` or `/btw` (plan 01a29ab9): they take words after them, so picking one writes
    /// `/side `, as `/goal` does.
    #[must_use]
    pub fn side(name: &str) -> Self {
        Self {
            slug: name.to_owned(),
            description: crate::side_chat::description(name).to_owned(),
            command: None,
            action: None,
            section: SlashSection::Commands,
            highlights: Vec::new(),
        }
    }

    /// One of the agent CLI's own commands: picked, it is written as `/name ` like a skill.
    #[must_use]
    pub fn agent(command: &AgentCommand) -> Self {
        Self {
            slug: command.name.clone(),
            description: command.description.clone(),
            command: None,
            action: None,
            section: SlashSection::Agent,
            highlights: Vec::new(),
        }
    }

    /// A project action: its name as a slug (`Git status` is `git-status`), and what it runs.
    #[must_use]
    pub fn action(id: ProjectActionId, name: &str, command: &str, shared: bool) -> Self {
        let which = if shared { "Shared: run" } else { "Run" };
        Self {
            slug: action_slug(name),
            description: format!("{which} “{command}” in the terminal"),
            command: None,
            action: Some(id),
            section: SlashSection::Actions,
            highlights: Vec::new(),
        }
    }
}

/// An action's name as a `/` word: lower case, every run of other characters one `-`.
#[must_use]
pub fn action_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_alphanumeric() {
            slug.extend(c.to_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "action".to_owned()
    } else {
        slug.to_owned()
    }
}

/// The entries `query` offers among `candidates`, section by section (commands and skills, the
/// agent's own, actions),
/// best first and at most [`SLASH_LIMIT`] per section. An empty query offers every one in order.
/// Otherwise a slug that starts with the query comes first, then other slug matches (fuzzy), then
/// entries whose description holds the query, each by `ot-commander`'s score. A skill with a
/// session command's slug is left out: the command wins.
#[must_use]
pub fn rank(query: &str, candidates: Vec<SlashEntry>) -> Vec<SlashEntry> {
    let mut seen = std::collections::HashSet::new();
    let candidates = candidates
        .into_iter()
        .filter(|entry| seen.insert((entry.section.group(), entry.slug.to_lowercase())));
    let query = query.trim();
    let lower = query.to_lowercase();
    let mut scored: Vec<(SlashSection, u8, u32, usize, SlashEntry)> = candidates
        .enumerate()
        .filter_map(|(order, mut entry)| {
            if query.is_empty() {
                return Some((entry.section.group(), 0, 0, order, entry));
            }
            let (tier, score) =
                if let Some((score, spans)) = ot_commander::score(query, &entry.slug) {
                    entry.highlights = spans.into_iter().map(HighlightRange::from).collect();
                    (
                        u8::from(!entry.slug.to_lowercase().starts_with(&lower)),
                        score,
                    )
                } else {
                    // A scattered subsequence of a long description is noise: it must hold the query.
                    if !entry.description.to_lowercase().contains(&lower) {
                        return None;
                    }
                    let (score, _) = ot_commander::score(query, &entry.description)?;
                    (2, score)
                };
            Some((entry.section.group(), tier, score, order, entry))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(b.2.cmp(&a.2))
            .then(a.3.cmp(&b.3))
    });
    let mut per_section = std::collections::HashMap::<SlashSection, usize>::new();
    scored
        .into_iter()
        .filter(|(section, ..)| {
            let count = per_section.entry(*section).or_default();
            *count += 1;
            *count <= SLASH_LIMIT
        })
        .map(|(.., entry)| entry)
        .collect()
}

/// One entry of the composer's `/` menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommandView {
    /// The session command it runs, or `None` for a skill (picking it writes `/slug ` into the
    /// draft, sent as text) and an action.
    pub command: Option<SessionCommand>,
    /// The project action it runs, for an action.
    pub action_id: Option<String>,
    /// The heading to draw above it, on the first entry of each section: "Skills", "Actions ·
    /// owner/repo".
    pub heading: Option<String>,
    /// `/clear`, `/review`.
    pub name: String,
    /// One line; may be empty for a skill with no description.
    pub description: String,
    /// Half-open `char` ranges of `name` the query matched (they count its `/`).
    pub highlights: Vec<HighlightRange>,
    /// The highlighted entry: Enter or Tab picks it.
    pub selected: bool,
    /// Why it cannot run now, shown in place of the description.
    pub disabled_reason: Option<String>,
}

impl SlashCommandView {
    /// The entry's view; `heading` is the section's, given only to a section's first entry.
    #[must_use]
    pub fn of(entry: &SlashEntry, selected: bool, heading: Option<String>) -> Self {
        Self {
            command: entry.command,
            action_id: entry.action.map(|id| id.to_string()),
            heading,
            name: format!("/{}", entry.slug),
            description: entry.description.clone(),
            highlights: entry
                .highlights
                .iter()
                .map(|h| HighlightRange {
                    start: h.start + 1,
                    end: h.end + 1,
                })
                .collect(),
            selected,
            disabled_reason: None,
        }
    }
}

fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// The byte offset of the `utf16`th code unit, clamped to the text and to a char boundary.
fn byte_offset(text: &str, utf16: u32) -> usize {
    let mut units = 0u32;
    for (byte, c) in text.char_indices() {
        let next = units + u32::try_from(c.len_utf16()).unwrap_or(1);
        if next > utf16 {
            return byte;
        }
        units = next;
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use ot_client::SkillSource;

    use super::*;

    fn skill(slug: &str, description: &str) -> SlashEntry {
        SlashEntry::skill(&SkillEntry {
            slug: slug.to_owned(),
            description: (!description.is_empty()).then(|| description.to_owned()),
            source: SkillSource::Repository,
            hidden: false,
        })
    }

    fn token(anchor: u32, query: &str, caret: u32) -> Option<SlashToken> {
        Some(SlashToken {
            anchor,
            query: query.to_owned(),
            caret,
        })
    }

    #[test]
    fn a_command_opens_at_any_word_start_and_ends_at_whitespace() {
        assert_eq!(detect("/gra", 4), token(0, "gra", 4));
        assert_eq!(detect("/", 1), token(0, "", 1));
        assert_eq!(detect("/gra", 2), token(0, "g", 2));
        assert_eq!(detect("/gra", 0), None, "the caret is before the slash");
        assert_eq!(detect("foo\n/gr", 7), token(4, "gr", 7));
        assert_eq!(detect("", 0), None);
        assert_eq!(detect("/review now", 11), None, "arguments are being typed");
        assert_eq!(detect("/review now", 4), token(0, "rev", 4));
    }

    #[test]
    fn a_command_opens_mid_draft_after_other_text() {
        assert_eq!(detect("hi /x", 5), token(3, "x", 5));
        assert_eq!(detect(" /x", 3), token(1, "x", 3));
        assert_eq!(detect("run it\tthen /", 13), token(12, "", 13));
        let draft = "The gate is green. Now /gith and then push";
        assert_eq!(detect(draft, 28), token(23, "gith", 28));
        assert_eq!(detect(draft, 33), None, "the caret has left the word");
    }

    #[test]
    fn a_slash_inside_a_path_or_url_opens_nothing() {
        for draft in [
            "see src/main.rs",
            "src/",
            "./run.sh",
            "~/notes",
            "open /usr/bin",
            "/usr/",
            "https://example.com/a",
            "https:/",
            "file:///tmp",
            "a//b",
            "//",
        ] {
            let caret = utf16_len(draft);
            assert_eq!(detect(draft, caret), None, "{draft:?}");
        }
        // Still a command once a path ends and a new word starts.
        assert_eq!(detect("src/a.rs /re", 12), token(9, "re", 12));
        // The caret in the first segment of a path still counts: the path is not typed yet.
        assert_eq!(detect("/usr/bin", 4), token(0, "usr", 4));
    }

    #[test]
    fn offsets_count_utf16_units() {
        // "é" and "😀" are one and two UTF-16 units.
        let draft = "é😀\n/ré";
        assert_eq!(detect(draft, 7), token(4, "ré", 7));
        let (out, caret) = insert(
            draft,
            &detect(draft, 7).unwrap_or_else(|| unreachable!()),
            "review",
        );
        assert_eq!(out, "é😀\n/review ");
        assert_eq!(caret, 12);
    }

    #[test]
    fn inserting_replaces_the_query_and_keeps_what_follows_the_caret() {
        let draft = "/rev\nmore";
        let found = detect(draft, 4).unwrap_or_else(|| unreachable!());
        assert_eq!(
            insert(draft, &found, "review"),
            ("/review \nmore".to_owned(), 8)
        );
        let draft = "/revxyz";
        let found = detect(draft, 4).unwrap_or_else(|| unreachable!());
        assert_eq!(
            insert(draft, &found, "plugin:review"),
            ("/plugin:review xyz".to_owned(), 15)
        );
    }

    #[test]
    fn inserting_mid_draft_keeps_the_text_around_it() {
        let draft = "Now /gith and then push";
        let found = detect(draft, 9).unwrap_or_else(|| unreachable!());
        assert_eq!(
            insert(draft, &found, "github-squash"),
            ("Now /github-squash and then push".to_owned(), 19)
        );
        let draft = "first line\nthen /co";
        let found = detect(draft, 19).unwrap_or_else(|| unreachable!());
        assert_eq!(
            insert(draft, &found, "commit"),
            ("first line\nthen /commit ".to_owned(), 24)
        );
    }

    #[test]
    fn removing_takes_the_word_and_one_space_out() {
        let draft = "run /git-st then fix";
        let found = detect(draft, 11).unwrap_or_else(|| unreachable!());
        assert_eq!(remove(draft, &found), ("run then fix".to_owned(), 4));
        let draft = "fix it /git";
        let found = detect(draft, 11).unwrap_or_else(|| unreachable!());
        assert_eq!(remove(draft, &found), ("fix it".to_owned(), 6));
        let found = detect("/git", 4).unwrap_or_else(|| unreachable!());
        assert_eq!(remove("/git", &found), (String::new(), 0));
    }

    #[test]
    fn an_action_slug_is_its_name_in_lower_case_words() {
        assert_eq!(action_slug("Git status"), "git-status");
        assert_eq!(action_slug("  Run  the gate! "), "run-the-gate");
        assert_eq!(action_slug("ci:check"), "ci-check");
        assert_eq!(action_slug("!!"), "action");
    }

    #[test]
    fn actions_rank_in_their_own_section_after_the_skills() {
        let id = ProjectActionId::new_v7();
        let candidates = vec![
            SlashEntry::action(id, "Git status", "git status --short", false),
            skill("github-squash", "Squash the branch"),
            skill("git-status", "A skill with the action's slug"),
        ];
        let ranked = rank("git", candidates.clone());
        let order: Vec<_> = ranked
            .iter()
            .map(|e| (e.section, e.slug.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                (SlashSection::Skills, "github-squash"),
                (SlashSection::Skills, "git-status"),
                (SlashSection::Actions, "git-status"),
            ]
        );
        assert_eq!(ranked[2].action, Some(id));
        assert_eq!(
            ranked[2].description,
            "Run “git status --short” in the terminal"
        );
        assert_eq!(rank("", candidates)[2].section, SlashSection::Actions);
    }

    #[test]
    fn a_whole_draft_word_is_only_a_slash_and_one_word() {
        assert_eq!(whole_draft_word(" /cl "), Some("cl"));
        assert_eq!(whole_draft_word("/"), Some(""));
        assert_eq!(whole_draft_word("/cl x"), None);
        assert_eq!(whole_draft_word("x\n/cl"), None);
    }

    #[test]
    fn ranking_puts_slug_prefixes_first_then_slug_then_description_matches() {
        let candidates = vec![
            SlashEntry::session(SessionCommand::Clear),
            SlashEntry::session(SessionCommand::Compact),
            skill("code-review", "Review the diff"),
            skill("deploy", "Ship to production, then review"),
            skill("recap", "Summarise"),
            skill("clear", "A skill shadowed by the session command"),
        ];
        let slugs =
            |entries: Vec<SlashEntry>| entries.into_iter().map(|e| e.slug).collect::<Vec<_>>();
        assert_eq!(
            slugs(rank("", candidates.clone())),
            ["clear", "compact", "code-review", "deploy", "recap"]
        );
        let ranked = rank("rev", candidates.clone());
        assert_eq!(slugs(ranked.clone()), ["code-review", "deploy"]);
        assert_eq!(ranked[0].highlights, [HighlightRange { start: 5, end: 8 }]);
        assert!(
            ranked[1].highlights.is_empty(),
            "a description match marks no slug"
        );
        assert_eq!(slugs(rank("re", candidates.clone()))[0], "recap");
        assert_eq!(
            rank("clear", candidates)[0].command,
            Some(SessionCommand::Clear)
        );
    }

    #[test]
    fn a_view_names_the_entry_with_its_slash_and_shifts_the_highlights() {
        let mut entry = skill("review", "");
        entry.highlights = vec![HighlightRange { start: 0, end: 3 }];
        let view = SlashCommandView::of(&entry, true, Some("Skills".to_owned()));
        assert_eq!(view.name, "/review");
        assert_eq!(view.heading.as_deref(), Some("Skills"));
        assert_eq!(view.action_id, None);
        assert_eq!(view.command, None);
        assert_eq!(view.description, "");
        assert_eq!(view.highlights, [HighlightRange { start: 1, end: 4 }]);
        assert!(view.selected);
    }
}
