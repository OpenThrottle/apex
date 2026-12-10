//! The composer's `/` menu (plan b8f7f54e): which `/word` the caret is in, what picking an entry
//! writes, and the entries a query offers: the chat's session commands
//! ([`crate::session_commands`]) and the skills its agent can run (`skills.available`), ranked by
//! slug and description with `ot-commander`.
//!
//! A port of v1's `slash-commands.ts`: a `/` command opens only at the start of a line, and its
//! query runs from the `/` to the caret with no whitespace in it. A skill is sent as the literal
//! text `/slug args`; the agent CLI runs it.

use ot_client::SkillEntry;

use crate::commander::HighlightRange;
use crate::session_commands::SessionCommand;

/// The most entries the `/` menu shows.
pub const SLASH_LIMIT: usize = 50;

/// The `/word` the caret is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashToken {
    /// The UTF-16 offset of the `/` (always a line start).
    pub anchor: u32,
    /// What follows the `/` up to the caret.
    pub query: String,
    /// The UTF-16 offset of the caret (what a pick replaces up to).
    pub caret: u32,
}

/// The `/` command the caret (UTF-16) is in, if any (v1's `detectActiveSlashCommand`): the `/` is
/// the first character of the caret's line, the caret is after it, and nothing between them is
/// whitespace. `hi /x` is no command; `hi\n/x` is one on its second line.
#[must_use]
pub fn detect(draft: &str, caret: u32) -> Option<SlashToken> {
    let caret_byte = byte_offset(draft, caret);
    let before = &draft[..caret_byte];
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    let query = before[line_start..].strip_prefix('/')?;
    if query.contains(char::is_whitespace) {
        return None;
    }
    Some(SlashToken {
        anchor: utf16_len(&draft[..line_start]),
        query: query.to_owned(),
        caret: utf16_len(before),
    })
}

/// `draft` with the token's `/query` replaced by `/<slug> `, and the caret (UTF-16) just after the
/// space (v1's `insertSlashCommand`). Text after the caret stays.
#[must_use]
pub fn insert(draft: &str, token: &SlashToken, slug: &str) -> (String, u32) {
    let start = byte_offset(draft, token.anchor);
    let end = byte_offset(draft, token.caret).max(start);
    let inserted = format!("/{slug} ");
    let mut out = String::with_capacity(draft.len() + inserted.len());
    out.push_str(&draft[..start]);
    out.push_str(&inserted);
    let caret = utf16_len(&out);
    out.push_str(&draft[end..]);
    (out, caret)
}

/// The `/word` a draft is, when it is nothing else (spaces around allowed): where session
/// commands are offered, and what picking one clears.
#[must_use]
pub fn whole_draft_word(draft: &str) -> Option<&str> {
    let word = draft.trim().strip_prefix('/')?;
    (!word.contains(char::is_whitespace)).then_some(word)
}

/// One entry the `/` menu can offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashEntry {
    /// What follows the `/`: `clear`, `review`, `plugin:skill`.
    pub slug: String,
    pub description: String,
    /// A session command runs when picked; `None` is a skill, inserted as `/slug `.
    pub command: Option<SessionCommand>,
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
            highlights: Vec::new(),
        }
    }

    #[must_use]
    pub fn skill(skill: &SkillEntry) -> Self {
        Self {
            slug: skill.slug.clone(),
            description: skill.description.clone().unwrap_or_default(),
            command: None,
            highlights: Vec::new(),
        }
    }
}

/// The entries `query` offers among `candidates` (session commands first, then skills by slug),
/// best first and at most [`SLASH_LIMIT`]. An empty query offers every one in order. Otherwise a
/// slug that starts with the query comes first, then other slug matches (fuzzy), then entries
/// whose description holds the query, each by `ot-commander`'s score. A skill with a session command's slug is
/// left out: the command wins.
#[must_use]
pub fn rank(query: &str, candidates: Vec<SlashEntry>) -> Vec<SlashEntry> {
    let mut seen = std::collections::HashSet::new();
    let candidates = candidates
        .into_iter()
        .filter(|entry| seen.insert(entry.slug.to_lowercase()));
    let query = query.trim();
    if query.is_empty() {
        return candidates.take(SLASH_LIMIT).collect();
    }
    let lower = query.to_lowercase();
    let mut scored: Vec<(u8, u32, usize, SlashEntry)> = candidates
        .enumerate()
        .filter_map(|(order, mut entry)| {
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
            Some((tier, score, order, entry))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));
    scored
        .into_iter()
        .take(SLASH_LIMIT)
        .map(|(_, _, _, entry)| entry)
        .collect()
}

/// One entry of the composer's `/` menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlashCommandView {
    /// The session command it runs, or `None` for a skill (picking it writes `/slug ` into the
    /// draft, sent as text).
    pub command: Option<SessionCommand>,
    /// `/clear`, `/review`.
    pub name: String,
    /// One line; may be empty for a skill with no description.
    pub description: String,
    /// Half-open `char` ranges of `name` the query matched (they count its `/`).
    pub highlights: Vec<HighlightRange>,
    /// The highlighted entry: Enter or Tab picks it.
    pub selected: bool,
}

impl SlashCommandView {
    #[must_use]
    pub fn of(entry: &SlashEntry, selected: bool) -> Self {
        Self {
            command: entry.command,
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
    fn a_command_opens_only_at_a_line_start_and_ends_at_whitespace() {
        assert_eq!(detect("/gra", 4), token(0, "gra", 4));
        assert_eq!(detect("/", 1), token(0, "", 1));
        assert_eq!(detect("/gra", 2), token(0, "g", 2));
        assert_eq!(detect("/gra", 0), None, "the caret is before the slash");
        assert_eq!(detect("foo\n/gr", 7), token(4, "gr", 7));
        assert_eq!(detect("hi /x", 5), None);
        assert_eq!(detect(" /x", 3), None, "an indented slash is no command");
        assert_eq!(detect("/review now", 11), None, "arguments are being typed");
        assert_eq!(detect("/review now", 4), token(0, "rev", 4));
        assert_eq!(detect("", 0), None);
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
        let view = SlashCommandView::of(&entry, true);
        assert_eq!(view.name, "/review");
        assert_eq!(view.command, None);
        assert_eq!(view.description, "");
        assert_eq!(view.highlights, [HighlightRange { start: 1, end: 4 }]);
        assert!(view.selected);
    }
}
