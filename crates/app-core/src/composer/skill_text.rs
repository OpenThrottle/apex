//! `:skill-name` (plan 01a29437): typing `:` at the start of a word offers the skills of the
//! chat's checkouts, and picking one puts the body of its SKILL.md in place of the word, to edit
//! before sending. It is only text, so it works with every driver.
//!
//! The menu is drawn and keyed as the `/` menu is. The body goes into the field as typed text
//! would ([`SkillInsertView`]), so the field's own undo takes it out again.

use crate::client::{ClientFailure, Fallible};
use crate::composer_editor::{fence_holds, in_code_span};
use crate::composer_popover::{Popover, PopoverAction, PopoverKey, PopoverSlot};
use crate::effect::Effect;
use crate::slash_commands::{self, SlashCommandView, SlashEntry, SlashToken};

use super::{ComposerScreen, SkillsState};

/// The heading over the menu.
const HEADING: &str = "Insert a skill's text";

/// Text for the field to type: each new `revision` replaces `replaces`, found from `start` to
/// `end` (UTF-16), with `text`, unless the word there has changed meanwhile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillInsertView {
    pub revision: u64,
    pub start: u32,
    pub end: u32,
    pub replaces: String,
    pub text: String,
}

/// The menu, the body being read and the last one handed to the field.
#[derive(Debug, Default)]
pub(super) struct SkillText {
    menu: PopoverSlot<SlashEntry, String>,
    /// The request's number, and the word it replaces.
    pending: Option<(u64, SlashToken)>,
    requests: u64,
    insert: Option<SkillInsertView>,
}

/// The `:word` the caret (UTF-16) is in, outside code: the `:` starts a word, so `10:30` and
/// `https://` are none. A further `:` stays in the word (`plugin:skill`).
fn detect(draft: &str, caret: u32) -> Option<SlashToken> {
    let mut units = 0;
    let end = draft
        .char_indices()
        .find(|(_, c)| {
            units += u32::try_from(c.len_utf16()).unwrap_or(1);
            units > caret
        })
        .map_or(draft.len(), |(at, _)| at);
    let before = &draft[..end];
    let start = before
        .char_indices()
        .rfind(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8());
    let query = before[start..].strip_prefix(':')?;
    // `::`, `:/` and `:\` are not the start of a skill's name.
    if query.starts_with([':', '/', '\\']) || query.contains('/') {
        return None;
    }
    let line_start = draft[..start].rfind('\n').map_or(0, |at| at + 1);
    let line = draft[line_start..].split('\n').next().unwrap_or_default();
    if fence_holds(draft, line_start) || in_code_span(line, start - line_start) {
        return None;
    }
    let utf16 = |text: &str| u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
    Some(SlashToken {
        anchor: utf16(&draft[..start]),
        query: query.to_owned(),
        caret: utf16(before),
    })
}

/// The UTF-16 units `start..end` of `text`, if they are all there.
fn units(text: &str, start: u32, end: u32) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let part = units.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)?;
    String::from_utf16(part).ok()
}

impl ComposerScreen {
    fn wanted_skill_text(&self) -> Option<SlashToken> {
        if !self.online || self.read_only() {
            return None;
        }
        detect(&self.draft, self.caret.unwrap_or(u32::MAX))
    }

    /// Bring the `:` menu in line with the draft, caret and skills.
    pub(super) fn sync_skill_text(&mut self) -> Vec<Effect> {
        let Some(token) = self.wanted_skill_text().filter(|_| !self.cycling()) else {
            if self.skill_text.menu.clear().is_some() {
                self.skills.retain(|_, state| *state != SkillsState::Failed);
            }
            return Vec::new();
        };
        if !self.skill_text.menu.allows(token.anchor) {
            self.skill_text.menu.take();
            return Vec::new();
        }
        let key = self.skills_key();
        let mut effects = Vec::new();
        if self.setup_loaded && !self.skills.contains_key(&key) {
            self.skills.insert(key.clone(), SkillsState::Loading);
            effects.push(Effect::LoadSlashSkills {
                checkout_ids: key.0.clone(),
                driver: key.1.clone(),
            });
        }
        let candidates = match self.skills.get(&key) {
            Some(SkillsState::Loaded(skills)) => skills
                .iter()
                .filter(|skill| !skill.hidden)
                .map(SlashEntry::skill)
                .collect(),
            _ => Vec::new(),
        };
        let entries = slash_commands::rank(&token.query, candidates);
        match self.skill_text.menu.get_mut() {
            Some(open) if open.anchor() == token.anchor && open.extra == token.query => {
                if open.entries() != entries.as_slice() {
                    open.set_entries(entries);
                }
            }
            _ => {
                let mut popover = Popover::new(token.anchor, token.query);
                popover.set_entries(entries);
                self.skill_text.menu.open(popover);
            }
        }
        effects
    }

    /// The `:` menu has rows, so it takes the menu's keys.
    pub(super) fn skill_text_open(&self) -> bool {
        self.skill_text
            .menu
            .get()
            .is_some_and(|open| !open.entries().is_empty())
    }

    pub(super) fn skill_text_key(&mut self, key: PopoverKey) -> Vec<Effect> {
        match self.skill_text.menu.key(key) {
            PopoverAction::Accept(index) => self.pick_skill_text(index),
            _ => Vec::new(),
        }
    }

    /// Read the body of the entry at `index`, and close the menu.
    pub(super) fn pick_skill_text(&mut self, index: usize) -> Vec<Effect> {
        let Some(token) = self.wanted_skill_text() else {
            return Vec::new();
        };
        let Some(slug) = self
            .skill_text
            .menu
            .get()
            .and_then(|open| open.entries().get(index))
            .map(|entry| entry.slug.clone())
        else {
            return Vec::new();
        };
        // Closed for this word until the body replaces it.
        self.skill_text.menu.key(PopoverKey::Dismiss);
        self.skill_text.requests += 1;
        let request = self.skill_text.requests;
        self.skill_text.pending = Some((request, token));
        let (checkout_ids, driver) = self.skills_key();
        vec![Effect::LoadSkillText {
            request,
            checkout_ids,
            driver,
            slug,
        }]
    }

    /// The body arrived: hand it to the field, if the word it replaces is still there.
    pub(super) fn skill_text_loaded(&mut self, request: u64, result: Fallible<String>) {
        let Some((_, token)) = self
            .skill_text
            .pending
            .take_if(|(wanted, _)| *wanted == request)
        else {
            return;
        };
        let body = match result {
            Ok(body) if !body.is_empty() => body,
            Ok(_) => {
                self.error = Some("That skill has no text to insert".to_owned());
                return;
            }
            Err(failure) => {
                self.error = ClientFailure::display(&failure);
                return;
            }
        };
        let replaces = format!(":{}", token.query);
        if units(&self.draft, token.anchor, token.caret).as_deref() != Some(replaces.as_str()) {
            return;
        }
        self.skill_text.insert = Some(SkillInsertView {
            revision: request,
            start: token.anchor,
            end: token.caret,
            replaces,
            text: body,
        });
    }

    pub(super) fn skill_insert_view(&self) -> Option<SkillInsertView> {
        self.skill_text.insert.clone()
    }

    /// The `:` menu's rows, empty while it is closed.
    pub(super) fn skill_text_views(&self) -> Vec<SlashCommandView> {
        self.skill_text.menu.get().map_or_else(Vec::new, |open| {
            open.entries()
                .iter()
                .enumerate()
                .map(|(at, entry)| {
                    let heading = (at == 0).then(|| HEADING.to_owned());
                    let mut view = SlashCommandView::of(entry, at == open.highlighted(), heading);
                    // The same length as the `/` it stands for: the highlights hold.
                    view.name = format!(":{}", entry.slug);
                    view
                })
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::{SkillEntry, SkillSource};

    use super::super::{Event, MentionKey};
    use super::*;
    use crate::chat_prefs::ChatPrefs;

    fn word(draft: &str) -> Option<String> {
        let caret = u32::try_from(draft.encode_utf16().count()).unwrap_or(u32::MAX);
        detect(draft, caret).map(|token| token.query)
    }

    #[test]
    fn a_colon_opens_only_at_the_start_of_a_word_outside_code() {
        assert_eq!(word(":"), Some(String::new()));
        assert_eq!(word("please :rev"), Some("rev".to_owned()));
        assert_eq!(word("é😀\n:plugin:sk"), Some("plugin:sk".to_owned()));
        assert_eq!(word("`a` :rev"), Some("rev".to_owned()));
        for draft in [
            "10:30",
            "at 10:30",
            "http://",
            "https://",
            "see https://x.test/a",
            "::",
            ":/",
            "note:",
            "`a :rev",
            "`:rev`",
            "```\n:rev",
            "```rust\nlet x = y\n :rev",
        ] {
            if draft == "`a :rev" {
                // An unmatched backtick is literal text, as for `@`.
                continue;
            }
            let at = draft.find(":rev").map_or(draft.len(), |at| at + 4);
            assert_eq!(
                detect(draft, u32::try_from(at).unwrap_or(u32::MAX)),
                None,
                "{draft:?}"
            );
        }
    }

    fn entry(slug: &str, hidden: bool) -> SkillEntry {
        SkillEntry {
            slug: slug.to_owned(),
            description: None,
            source: SkillSource::Repository,
            hidden,
        }
    }

    #[test]
    fn picking_reads_the_body_and_hands_it_to_the_field() {
        let (mut screen, checkouts) = super::super::tests::ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(checkouts[0].id));
        let effects = screen.update(Event::DraftChanged("do :".to_owned()));
        let [
            Effect::LoadSlashSkills {
                checkout_ids,
                driver,
            },
        ] = effects.as_slice()
        else {
            panic!("the skills are asked for: {effects:?}");
        };
        screen.update(Event::SkillsLoaded {
            checkout_ids: checkout_ids.clone(),
            driver: driver.clone(),
            result: Ok(vec![entry("review", false), entry("secret", true)]),
        });
        let names: Vec<_> = screen
            .view(false)
            .slash_commands
            .iter()
            .map(|c| c.name.clone())
            .collect();
        assert_eq!(names, [":review"], "a hidden skill is left out");

        let effects = screen.update(Event::MentionKey(MentionKey::Accept));
        let [Effect::LoadSkillText { request, slug, .. }] = effects.as_slice() else {
            panic!("the body is read: {effects:?}");
        };
        assert_eq!(slug, "review");
        assert!(screen.view(false).slash_commands.is_empty());
        screen.update(Event::SkillTextLoaded {
            request: *request,
            result: Ok("# Review".to_owned()),
        });
        assert_eq!(
            screen.view(false).skill_insert,
            Some(SkillInsertView {
                revision: *request,
                start: 3,
                end: 4,
                replaces: ":".to_owned(),
                text: "# Review".to_owned(),
            })
        );
    }
}
