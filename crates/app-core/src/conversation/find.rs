//! Find in a thread (OT plan 01a29e9f, decisions 4 to 8): the find bar's model, one per thread
//! screen, so the main thread, a chat beside it and the plan's chat dock each have their own.
//!
//! The daemon counts (`chat.find`: the matching turns and how many matches each has, oldest
//! first). The app works out where each match sits in the turns it has loaded with the same rule
//! ([`ot_client::domain::find_in_pieces`]), so the count and the highlights always agree, and
//! recounts a turn that is streaming without asking the daemon again.
//!
//! A match is named by its turn's `seq` and its place among that turn's matches (`nth`), so the
//! current match stays put while the total changes. A new query lands on the newest match;
//! [`FindEvent::Next`] goes to older matches and [`FindEvent::Previous`] to newer ones, wrapping
//! at either end. A match in a turn that is not loaded loads earlier pages (`CHAT_TURNS_MAX` each)
//! until it is.
//!
//! The current match opens only what hides it: its turn (the per-turn opening behind
//! `Event::ToggleHiddenSteps`), its activity group or its step. Moving to another match, or
//! closing find, folds back what find opened; what the user opened stays open, and the activity
//! visibility choice never changes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use ot_api::{CHAT_TURNS_MAX, ChatFindResult};
use ot_client::domain::{
    ChatId, ChatTurnId, FindPiece, FindPieceKind, find_in_pieces, is_visual_tool, turn_pieces,
};

use super::visibility::{self, ActivityVisibility};
use super::{ConversationScreen, Item, TurnItemView, TurnState};
use crate::effect::Effect;

/// How long after the last keystroke the daemon is asked.
pub const FIND_PAUSE: Duration = Duration::from_millis(150);

/// The count shows "999+" past this many matches.
pub const FIND_COUNT_CAP: u32 = 999;

/// What can happen to a thread's find bar.
#[derive(Clone, Debug, PartialEq)]
pub enum FindEvent {
    /// ⌘F: open the bar, or put the keyboard back in its field.
    Open,
    /// The field changed.
    SetQuery { text: String },
    /// Return: the next older match, wrapping to the newest.
    Next,
    /// ⇧Return: the next newer match, wrapping to the oldest.
    Previous,
    /// Esc: close the bar and fold back what it opened.
    Close,
    /// [`Effect::FindPause`] ran out.
    PauseDue { generation: u64 },
    /// `chat.find` answered for [`Effect::FindInThread`].
    Answered {
        chat_id: ChatId,
        generation: u64,
        result: ChatFindResult,
    },
    /// `chat.find` could not answer.
    Failed { chat_id: ChatId, generation: u64 },
}

/// The find bar's state.
#[derive(Debug, Default)]
pub(super) struct ThreadFind {
    open: bool,
    query: String,
    /// Bumped by each change of the query and each close: ties the pause and the answer to the
    /// query that asked, so an older one is dropped.
    generation: u64,
    /// Bumped each time the field should take the keyboard.
    focus: u64,
    /// `chat.find` is out for the query.
    searching: bool,
    failed: bool,
    /// The daemon has answered for the query.
    answered: bool,
    /// Matches by turn `seq`: the daemon's answer, recounted for the turns that are loaded.
    counts: BTreeMap<i64, u32>,
    /// The turns' event counts as last recounted, so only a turn that changed is counted again.
    counted: HashMap<ChatTurnId, usize>,
    /// The current match: its turn's `seq` and its place among that turn's matches.
    current: Option<(i64, u32)>,
    /// The current match is in a turn that is not loaded yet: earlier pages are on their way.
    waiting: bool,
    opened: Opened,
}

/// What find opened to show the current match.
#[derive(Debug, Default)]
struct Opened {
    /// A turn opened in full, and the activity groups that opening opened.
    turn: Option<String>,
    groups: Vec<String>,
    /// A step's detail, and the step the user had open in that group, which opening it closed.
    step: Option<(String, String)>,
    displaced: Option<(String, String)>,
}

/// What a match needs opened to show.
enum Need {
    Nothing,
    Turn,
    Step {
        turn: bool,
        group: String,
        step: String,
    },
}

/// Where a match is in a loaded turn.
struct Located {
    turn_id: String,
    index: usize,
    piece: usize,
    kind: FindPieceKind,
    owner: Option<String>,
}

/// A run of text in a piece, to draw highlighted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindRangeView {
    /// Byte offsets into the piece's text.
    pub start: u32,
    pub end: u32,
}

/// The matches in one piece of a loaded turn's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindHighlightView {
    pub turn_id: String,
    /// The piece's index in `ot_domain::turn_pieces` of the turn.
    pub piece: u32,
    pub kind: FindPieceKind,
    /// The tool call or request the piece belongs to.
    pub owner: Option<String>,
    pub ranges: Vec<FindRangeView>,
    /// The index in `ranges` of the current match, when it is in this piece.
    pub current: Option<u32>,
}

/// Where the current match is, to scroll to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindLocationView {
    pub turn_id: String,
    pub piece: u32,
    pub kind: FindPieceKind,
    pub owner: Option<String>,
    /// The index of the match in its piece's highlight `ranges`.
    pub range: u32,
    /// How many matches before this one in its turn sit in text the page does not draw (a closed
    /// step's input and output, a reply Zen folds away), so the page can find the current match
    /// among the ones it does.
    pub hidden_before: u32,
}

/// The find bar over a thread.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadFindView {
    pub query: String,
    /// "3 of 12", "999+", "No matches", or empty while the answer is on its way.
    pub label: String,
    /// There is more than one match to go through.
    pub can_step: bool,
    /// Bumped each time the field should take the keyboard.
    pub focus: u64,
    /// Earlier pages are loading to reach the current match.
    pub loading: bool,
    /// The current match, once its turn is loaded.
    pub current: Option<FindLocationView>,
    /// The matches in the turns that are loaded.
    pub highlights: Vec<FindHighlightView>,
    pub placeholder: String,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
}

impl ConversationScreen {
    pub(super) fn find_update(&mut self, event: FindEvent) -> Vec<Effect> {
        match event {
            FindEvent::Open => {
                if self.chat_id.is_some() {
                    self.find.open = true;
                    self.find.focus += 1;
                }
                Vec::new()
            }
            FindEvent::SetQuery { text } => self.find_set_query(text),
            FindEvent::Next => self.find_step(true),
            FindEvent::Previous => self.find_step(false),
            FindEvent::Close => {
                self.find_fold_back();
                let (focus, generation) = (self.find.focus, self.find.generation + 1);
                self.find = ThreadFind {
                    focus,
                    generation,
                    ..ThreadFind::default()
                };
                Vec::new()
            }
            FindEvent::PauseDue { generation } => {
                let find = &mut self.find;
                match self.chat_id {
                    Some(chat_id)
                        if find.open
                            && generation == find.generation
                            && !find.query.is_empty()
                            && self.online =>
                    {
                        find.searching = true;
                        vec![Effect::FindInThread {
                            chat_id,
                            query: find.query.clone(),
                            generation,
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            FindEvent::Answered {
                chat_id,
                generation,
                result,
            } => {
                if !self.find_is_current(chat_id, generation) {
                    return Vec::new();
                }
                self.find.searching = false;
                self.find.answered = true;
                self.find.counts = result
                    .turns
                    .iter()
                    .filter(|turn| turn.matches > 0)
                    .map(|turn| (turn.seq, turn.matches))
                    .collect();
                self.find.counted.clear();
                self.find_recount();
                match self.find_total().checked_sub(1) {
                    Some(newest) => {
                        let at = self.find_at(newest);
                        self.find_goto(at)
                    }
                    None => Vec::new(),
                }
            }
            FindEvent::Failed {
                chat_id,
                generation,
            } => {
                if self.find_is_current(chat_id, generation) {
                    self.find.searching = false;
                    self.find.failed = true;
                }
                Vec::new()
            }
        }
    }

    fn find_is_current(&self, chat_id: ChatId, generation: u64) -> bool {
        self.find.open && generation == self.find.generation && Some(chat_id) == self.chat_id
    }

    fn find_set_query(&mut self, text: String) -> Vec<Effect> {
        if !self.find.open || self.find.query == text {
            return Vec::new();
        }
        self.find_fold_back();
        let find = &mut self.find;
        find.query = text;
        find.generation += 1;
        find.searching = false;
        find.failed = false;
        find.answered = false;
        find.counts.clear();
        find.counted.clear();
        find.current = None;
        find.waiting = false;
        if find.query.is_empty() {
            return Vec::new();
        }
        vec![Effect::FindPause {
            generation: find.generation,
            delay: FIND_PAUSE,
        }]
    }

    /// Go to the next older (`older`) or newer match, wrapping around at either end.
    fn find_step(&mut self, older: bool) -> Vec<Effect> {
        let total = self.find_total();
        if !self.find.open || total == 0 {
            return Vec::new();
        }
        let newest = total - 1;
        let target = match self.find_position() {
            Some(at) if older => at.checked_sub(1).unwrap_or(newest),
            Some(at) => {
                if at < newest {
                    at + 1
                } else {
                    0
                }
            }
            None => newest,
        };
        let at = self.find_at(target);
        self.find_goto(at)
    }

    fn find_total(&self) -> u32 {
        self.find.counts.values().sum()
    }

    /// The current match's place among all the matches, oldest first, from 0.
    fn find_position(&self) -> Option<u32> {
        let (seq, nth) = self.find.current?;
        let own = *self.find.counts.get(&seq)?;
        let before: u32 = self.find.counts.range(..seq).map(|(_, count)| count).sum();
        Some(before + nth.min(own.saturating_sub(1)))
    }

    /// The match at place `position` among all the matches, oldest first.
    fn find_at(&self, mut position: u32) -> Option<(i64, u32)> {
        for (seq, count) in &self.find.counts {
            if position < *count {
                return Some((*seq, position));
            }
            position -= count;
        }
        None
    }

    /// Make a match current: what hid the last one folds back, and what hides this one opens.
    fn find_goto(&mut self, at: Option<(i64, u32)>) -> Vec<Effect> {
        self.find_fold_back();
        self.find.current = at;
        self.find.waiting = at.is_some();
        self.find_advance()
    }

    /// Reveal the current match once its turn is loaded; until then load the pages before.
    fn find_advance(&mut self) -> Vec<Effect> {
        if !self.find.open || !self.find.waiting {
            return Vec::new();
        }
        let Some((seq, nth)) = self.find.current else {
            self.find.waiting = false;
            return Vec::new();
        };
        if let Some(located) = self.find_locate(seq, nth) {
            self.find.waiting = false;
            self.find_reveal(&located);
            return Vec::new();
        }
        if self.turns.iter().any(|state| state.turn.seq == seq) {
            // The turn is here but the match is not in what it holds (it changed since): the
            // count follows the turn.
            self.find.waiting = false;
            self.find_recount();
            return Vec::new();
        }
        let oldest_loaded = self.turns.first().map(|state| state.turn.seq);
        let (Some(chat_id), Some(before)) = (self.chat_id, self.earlier) else {
            // Nothing earlier to load and the turn is not here: it is gone.
            self.find.waiting = false;
            self.find.counts.remove(&seq);
            self.find.current = None;
            return Vec::new();
        };
        if oldest_loaded.is_some_and(|oldest| seq > oldest) {
            // Inside the loaded run but missing: the turn was removed.
            self.find.waiting = false;
            self.find.counts.remove(&seq);
            self.find.current = None;
            return Vec::new();
        }
        if !self.online || self.loading || self.loading_earlier {
            return Vec::new();
        }
        self.generation += 1;
        self.loading_earlier = true;
        vec![Effect::LoadConversationPage {
            chat_id,
            before,
            limit: CHAT_TURNS_MAX,
            generation: self.generation,
        }]
    }

    /// A load failed: stop waiting on pages that will not come.
    pub(super) fn find_load_failed(&mut self) {
        self.find.waiting = false;
    }

    /// After any event: count the turns that changed again (a streaming turn adds matches) and
    /// go on loading toward a match that is not loaded yet. Never asks the daemon.
    pub(super) fn find_after_update(&mut self) -> Vec<Effect> {
        if !self.find.open || self.find.query.is_empty() || !self.find.answered {
            return Vec::new();
        }
        self.find_recount();
        self.find_advance()
    }

    /// Count the loaded turns that changed since they were last counted, with the shared rule.
    fn find_recount(&mut self) {
        let find = &mut self.find;
        let loaded: HashSet<ChatTurnId> = self.turns.iter().map(|state| state.turn.id).collect();
        find.counted.retain(|id, _| loaded.contains(id));
        for state in &self.turns {
            if find.counted.get(&state.turn.id) == Some(&state.events.len()) {
                continue;
            }
            find.counted.insert(state.turn.id, state.events.len());
            let count = u32::try_from(ot_client::domain::count_turn_matches(
                &state.turn.prompt,
                &state.events,
                &find.query,
            ))
            .unwrap_or(u32::MAX);
            if count > 0 {
                find.counts.insert(state.turn.seq, count);
            } else {
                find.counts.remove(&state.turn.seq);
            }
        }
        // A turn the daemon counted that lies inside the loaded run but is not in it is gone.
        if let Some(oldest) = self.turns.first().map(|state| state.turn.seq) {
            let seqs: HashSet<i64> = self.turns.iter().map(|state| state.turn.seq).collect();
            find.counts
                .retain(|seq, _| *seq < oldest || seqs.contains(seq));
        }
    }

    fn find_locate(&self, seq: i64, nth: u32) -> Option<Located> {
        let index = self.turns.iter().position(|state| state.turn.seq == seq)?;
        let state = &self.turns[index];
        let pieces = turn_pieces(&state.turn.prompt, &state.events);
        let mut left = nth as usize;
        for found in find_in_pieces(&pieces, &self.find.query) {
            if left < found.ranges.len() {
                let piece = &pieces[found.piece];
                return Some(Located {
                    turn_id: state.turn.id.to_string(),
                    index,
                    piece: found.piece,
                    kind: piece.kind,
                    owner: piece.owner.clone(),
                });
            }
            left -= found.ranges.len();
        }
        None
    }

    /// Open what hides the match, and keep a record of it.
    fn find_reveal(&mut self, located: &Located) {
        let need = self.find_need(located);
        let (needs_turn, group_step) = match need {
            Need::Nothing => return,
            Need::Turn => (true, None),
            Need::Step { turn, group, step } => (turn, Some((group, step))),
        };
        if needs_turn {
            let before = self.open_groups.clone();
            self.toggle_hidden_steps(located.turn_id.clone());
            self.find.opened.turn = Some(located.turn_id.clone());
            self.find.opened.groups.extend(
                self.open_groups
                    .iter()
                    .filter(|group| !before.contains(*group))
                    .cloned(),
            );
        }
        let Some((group, step)) = group_step else {
            return;
        };
        if self.open_groups.insert(group.clone()) {
            self.find.opened.groups.push(group.clone());
        }
        let key = (group, step);
        if !self.open_steps.contains(&key) {
            // One step is open at a time in a group: opening one closes the user's.
            self.find.opened.displaced = self
                .open_steps
                .iter()
                .find(|(group, _)| *group == key.0)
                .cloned();
            self.open_steps.retain(|(group, _)| *group != key.0);
            self.open_steps.insert(key.clone());
            self.find.opened.step = Some(key);
        }
    }

    /// What the visibility mode, the folded activity line and the closed step detail hide of the
    /// match.
    fn find_need(&self, located: &Located) -> Need {
        let state = &self.turns[located.index];
        let mode = self.effective_visibility(state);
        let revealed = self.revealed_turns.contains(&located.turn_id);
        let pieces = turn_pieces(&state.turn.prompt, &state.events);
        let ordinal = |kind: FindPieceKind| {
            pieces[..located.piece]
                .iter()
                .filter(|piece| piece.kind == kind)
                .count()
        };
        match located.kind {
            // What the user sent and what needs them show in every mode.
            FindPieceKind::Prompt | FindPieceKind::Card => Need::Nothing,
            FindPieceKind::Reply => {
                if mode != ActivityVisibility::Zen || revealed {
                    return Need::Nothing;
                }
                let texts: Vec<usize> = state
                    .items
                    .iter()
                    .enumerate()
                    .filter(
                        |(_, item)| matches!(item, Item::Text { source, .. } if !source.is_empty()),
                    )
                    .map(|(index, _)| index)
                    .collect();
                let reply_start = if state.is_open() {
                    state.items.len()
                } else {
                    visibility::reply_start(&state.items)
                };
                match texts.get(ordinal(FindPieceKind::Reply)) {
                    Some(index) if *index < reply_start => Need::Turn,
                    _ => Need::Nothing,
                }
            }
            FindPieceKind::Thought
            | FindPieceKind::ToolName
            | FindPieceKind::ToolInput
            | FindPieceKind::ToolOutput => self.find_step_need(
                state,
                located,
                mode,
                revealed,
                ordinal(FindPieceKind::Thought),
            ),
        }
    }

    fn find_step_need(
        &self,
        state: &TurnState,
        located: &Located,
        mode: ActivityVisibility,
        revealed: bool,
        thought: usize,
    ) -> Need {
        let Some(group) = self
            .turn_view_in(state, ActivityVisibility::ShowAll)
            .0
            .items
            .into_iter()
            .find_map(|item| match item {
                TurnItemView::Activity { group } => Some(group.id),
                _ => None,
            })
        else {
            return Need::Nothing;
        };
        let last_step = state
            .items
            .iter()
            .rev()
            .find(|item| matches!(item, Item::Thinking { .. } | Item::Tool { .. }))
            .map(Item::event_id);
        // The step's id and whether Hide successful keeps it on its line.
        let (step, kept) = if located.kind == FindPieceKind::Thought {
            let found = state
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Thinking { event_id, text } if !text.is_empty() => Some(*event_id),
                    _ => None,
                })
                .nth(thought);
            let Some(event_id) = found else {
                return Need::Nothing;
            };
            (
                format!("thought-{event_id}"),
                state.is_open() && last_step == Some(event_id),
            )
        } else {
            let Some(call_id) = located.owner.as_deref() else {
                return Need::Nothing;
            };
            let call = state.items.iter().find_map(|item| match item {
                Item::Tool {
                    call_id: id,
                    name,
                    result,
                    ..
                } if id == call_id => Some((name, result)),
                _ => None,
            });
            let Some((name, result)) = call else {
                return Need::Nothing;
            };
            let failed = result.as_ref().is_some_and(|r| r.is_error);
            // A visual shows itself, not as a step.
            if is_visual_tool(name) && !failed {
                return Need::Nothing;
            }
            (call_id.to_owned(), failed || result.is_none())
        };
        let hidden = match mode {
            ActivityVisibility::ShowAll => false,
            ActivityVisibility::HideSuccessful => !kept,
            ActivityVisibility::HideAll | ActivityVisibility::Zen => true,
        };
        Need::Step {
            turn: hidden && !revealed,
            group,
            step,
        }
    }

    /// Fold back what find opened.
    fn find_fold_back(&mut self) {
        let opened = std::mem::take(&mut self.find.opened);
        if let Some(key) = opened.step {
            self.open_steps.remove(&key);
            if let Some(displaced) = opened.displaced
                && !self
                    .open_steps
                    .iter()
                    .any(|(group, _)| *group == displaced.0)
            {
                self.open_steps.insert(displaced);
            }
        }
        for group in opened.groups {
            self.open_groups.remove(&group);
        }
        if let Some(turn) = opened.turn {
            self.revealed_turns.remove(&turn);
        }
    }

    /// For each of a turn's pieces, whether the page draws its text now: the prompt and the cards
    /// always, a reply unless the visibility folds it away, a step's name while its group is open
    /// and its thought, input and output while the step is open.
    fn find_drawn(&self, state: &TurnState, pieces: &[FindPiece]) -> Vec<bool> {
        let view = self.turn_view(state);
        let texts = view
            .items
            .iter()
            .filter(|item| matches!(item, TurnItemView::Text { .. }))
            .count();
        let mut steps: HashMap<String, bool> = HashMap::new();
        for item in &view.items {
            if let TurnItemView::Activity { group } = item
                && group.open
            {
                for step in &group.steps {
                    steps.insert(step.id.clone(), step.open);
                }
            }
        }
        let replies = pieces
            .iter()
            .filter(|piece| piece.kind == FindPieceKind::Reply)
            .count();
        let thoughts: Vec<String> = state
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Thinking { event_id, text } if !text.is_empty() => {
                    Some(format!("thought-{event_id}"))
                }
                _ => None,
            })
            .collect();
        let (mut reply, mut thought) = (0, 0);
        pieces
            .iter()
            .map(|piece| match piece.kind {
                FindPieceKind::Prompt | FindPieceKind::Card => true,
                FindPieceKind::Reply => {
                    reply += 1;
                    // Zen folds away the replies before the last, from the first.
                    replies - (reply - 1) <= texts
                }
                FindPieceKind::Thought => {
                    thought += 1;
                    thoughts
                        .get(thought - 1)
                        .is_some_and(|id| steps.get(id) == Some(&true))
                }
                FindPieceKind::ToolName => piece
                    .owner
                    .as_ref()
                    .is_some_and(|id| steps.contains_key(id)),
                FindPieceKind::ToolInput | FindPieceKind::ToolOutput => piece
                    .owner
                    .as_ref()
                    .is_some_and(|id| steps.get(id) == Some(&true)),
            })
            .collect()
    }

    /// The find bar, while it is open.
    pub(super) fn find_view(&self) -> Option<ThreadFindView> {
        let find = &self.find;
        if !find.open {
            return None;
        }
        let total = self.find_total();
        let label = if find.query.is_empty() {
            String::new()
        } else if find.failed {
            "Could not search".to_owned()
        } else if !find.answered {
            String::new()
        } else if total == 0 {
            "No matches".to_owned()
        } else if total > FIND_COUNT_CAP {
            format!("{FIND_COUNT_CAP}+")
        } else {
            format!("{} of {total}", self.find_position().map_or(0, |at| at + 1))
        };
        let (mut highlights, mut current) = (Vec::new(), None);
        if find.answered && !find.query.is_empty() {
            for state in &self.turns {
                let seq = state.turn.seq;
                if !find.counts.contains_key(&seq) {
                    continue;
                }
                let pieces: Vec<FindPiece> = turn_pieces(&state.turn.prompt, &state.events);
                // The place of the current match among this turn's, when it is this turn's.
                let mut left = find
                    .current
                    .filter(|(at, _)| *at == seq)
                    .map(|(_, nth)| nth as usize);
                let drawn = if left.is_some() {
                    self.find_drawn(state, &pieces)
                } else {
                    Vec::new()
                };
                let mut undrawn = 0_usize;
                for found in find_in_pieces(&pieces, &find.query) {
                    let piece = &pieces[found.piece];
                    let len = found.ranges.len();
                    let here = left
                        .filter(|n| *n < len)
                        .map(|n| u32::try_from(n).unwrap_or(0));
                    if here.is_some() {
                        // Found: no later piece of this turn holds the current match too.
                        left = None;
                    } else {
                        left = left.and_then(|n| n.checked_sub(len));
                        if left.is_some() && !drawn.get(found.piece).copied().unwrap_or(true) {
                            undrawn += len;
                        }
                    }
                    let turn_id = state.turn.id.to_string();
                    let to_u32 = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                    if let Some(range) = here {
                        current = Some(FindLocationView {
                            turn_id: turn_id.clone(),
                            piece: to_u32(found.piece),
                            kind: piece.kind,
                            owner: piece.owner.clone(),
                            range,
                            hidden_before: to_u32(undrawn),
                        });
                    }
                    highlights.push(FindHighlightView {
                        turn_id,
                        piece: to_u32(found.piece),
                        kind: piece.kind,
                        owner: piece.owner.clone(),
                        ranges: found
                            .ranges
                            .iter()
                            .map(|r| FindRangeView {
                                start: to_u32(r.start),
                                end: to_u32(r.end),
                            })
                            .collect(),
                        current: here,
                    });
                }
            }
        }
        Some(ThreadFindView {
            query: find.query.clone(),
            label,
            can_step: total > 1,
            focus: find.focus,
            loading: find.waiting && find.current.is_some() && current.is_none(),
            current,
            highlights,
            placeholder: "Find in thread".to_owned(),
            next_label: "Older match (\u{21a9})".to_owned(),
            previous_label: "Newer match (\u{21e7}\u{21a9})".to_owned(),
            close_label: "Close (Esc)".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_api::ChatFindTurn;
    use ot_client::domain::{Chat, TurnStatus};
    use serde_json::json;

    use super::super::tests::{event, online, open, page, text, tool_call, tool_result, turn};
    use super::super::{ActivityVisibility, ChatView, Event, TurnView};
    use super::*;
    use crate::chat_list::tests::chat;
    use crate::composer::ComposerView;

    fn found(turns: &[(i64, u32)]) -> ChatFindResult {
        ChatFindResult {
            turns: turns
                .iter()
                .map(|(seq, matches)| ChatFindTurn {
                    seq: *seq,
                    matches: *matches,
                })
                .collect(),
            total: turns.iter().map(|(_, matches)| matches).sum(),
        }
    }

    fn find(screen: &mut ConversationScreen, event: FindEvent) -> Vec<Effect> {
        screen.update(Event::Find(event))
    }

    fn view(screen: &ConversationScreen) -> ChatView {
        screen.view(None, ComposerView::default())
    }

    fn bar(screen: &ConversationScreen) -> ThreadFindView {
        view(screen).find.expect("the bar is open")
    }

    /// Type `text`, let the pause run out and let the daemon answer with `result`.
    fn search(screen: &mut ConversationScreen, chat: &Chat, text: &str, result: &ChatFindResult) {
        let effects = find(screen, FindEvent::SetQuery { text: text.into() });
        let [Effect::FindPause { generation, .. }] = effects.as_slice() else {
            panic!("expected a pause, got {effects:?}");
        };
        let generation = *generation;
        let effects = find(screen, FindEvent::PauseDue { generation });
        assert!(matches!(effects.as_slice(), [Effect::FindInThread { .. }]));
        find(
            screen,
            FindEvent::Answered {
                chat_id: chat.id,
                generation,
                result: result.clone(),
            },
        );
    }

    /// Three turns whose replies say "needle" once, twice and three times.
    fn thread() -> (Chat, ConversationScreen) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let mut pages = Vec::new();
        for (index, said) in ["a needle", "needle and needle", "needle needle needle"]
            .into_iter()
            .enumerate()
        {
            let seq = i64::try_from(index).unwrap_or(0) + 1;
            let t = turn(chat.id, seq, TurnStatus::Completed, "hello");
            let events = vec![text(seq * 10, &t, said)];
            pages.push((t, events));
        }
        open(&mut screen, page(pages, None, 30));
        find(&mut screen, FindEvent::Open);
        (chat, screen)
    }

    fn six() -> ChatFindResult {
        found(&[(1, 1), (2, 2), (3, 3)])
    }

    fn position(screen: &ConversationScreen) -> Option<u32> {
        screen.find_position()
    }

    #[test]
    fn a_new_query_lands_on_the_newest_match() {
        let (chat, mut screen) = thread();
        search(&mut screen, &chat, "needle", &six());
        assert_eq!(screen.find.current, Some((3, 2)));
        assert_eq!(bar(&screen).label, "6 of 6");
    }

    #[test]
    fn next_goes_older_and_previous_newer_both_wrapping() {
        let (chat, mut screen) = thread();
        search(&mut screen, &chat, "needle", &six());
        find(&mut screen, FindEvent::Next);
        assert_eq!(bar(&screen).label, "5 of 6");
        for _ in 0..4 {
            find(&mut screen, FindEvent::Next);
        }
        assert_eq!(bar(&screen).label, "1 of 6");
        assert_eq!(screen.find.current, Some((1, 0)));
        find(&mut screen, FindEvent::Next);
        assert_eq!(
            bar(&screen).label,
            "6 of 6",
            "older than the oldest wraps to the newest"
        );
        find(&mut screen, FindEvent::Previous);
        assert_eq!(
            bar(&screen).label,
            "1 of 6",
            "newer than the newest wraps to the oldest"
        );
        find(&mut screen, FindEvent::Previous);
        assert_eq!(bar(&screen).label, "2 of 6");
        assert_eq!(position(&screen), Some(1));
    }

    #[test]
    fn the_label_counts_caps_and_says_when_nothing_matches() {
        let (chat, mut screen) = thread();
        search(&mut screen, &chat, "zzz", &found(&[]));
        assert_eq!(bar(&screen).label, "No matches");
        assert!(!bar(&screen).can_step);
        // Turns that are not loaded: the daemon's count stands.
        let mut unloaded = ConversationScreen::new(Some(chat.id), None);
        unloaded.set_online(true);
        find(&mut unloaded, FindEvent::Open);
        unloaded.find.query = "x".into();
        unloaded.find.answered = true;
        unloaded.find.counts = BTreeMap::from([(1, 12)]);
        unloaded.find.current = Some((1, 2));
        assert_eq!(bar(&unloaded).label, "3 of 12");
        unloaded.find.counts = BTreeMap::from([(1, 600), (2, 400)]);
        assert_eq!(bar(&unloaded).label, "999+");
        unloaded.find.counts = BTreeMap::from([(1, 999)]);
        assert_eq!(bar(&unloaded).label, "3 of 999");
    }

    #[test]
    fn the_daemon_is_asked_after_a_pause_and_an_older_answer_is_dropped() {
        let (chat, mut screen) = thread();
        let effects = find(&mut screen, FindEvent::SetQuery { text: "n".into() });
        let [
            Effect::FindPause {
                generation: first,
                delay,
            },
        ] = effects.as_slice()
        else {
            panic!("expected a pause, got {effects:?}");
        };
        assert_eq!(*delay, FIND_PAUSE);
        // Typing on: nothing asked yet.
        let effects = find(&mut screen, FindEvent::SetQuery { text: "ne".into() });
        let [
            Effect::FindPause {
                generation: second, ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected a pause, got {effects:?}");
        };
        assert!(find(&mut screen, FindEvent::PauseDue { generation: *first }).is_empty());
        let asked = find(
            &mut screen,
            FindEvent::PauseDue {
                generation: *second,
            },
        );
        assert_eq!(
            asked,
            [Effect::FindInThread {
                chat_id: chat.id,
                query: "ne".into(),
                generation: *second
            }]
        );
        // The first query's answer comes late.
        find(
            &mut screen,
            FindEvent::Answered {
                chat_id: chat.id,
                generation: *first,
                result: six(),
            },
        );
        assert_eq!(bar(&screen).label, "", "still waiting for the second");
        find(
            &mut screen,
            FindEvent::Answered {
                chat_id: chat.id,
                generation: *second,
                result: six(),
            },
        );
        assert_eq!(bar(&screen).label, "6 of 6");
    }

    #[test]
    fn an_empty_query_clears_everything_without_a_call() {
        let (chat, mut screen) = thread();
        search(&mut screen, &chat, "needle", &six());
        assert!(!bar(&screen).highlights.is_empty());
        assert!(
            find(
                &mut screen,
                FindEvent::SetQuery {
                    text: String::new()
                }
            )
            .is_empty()
        );
        let cleared = bar(&screen);
        assert_eq!(cleared.label, "");
        assert!(cleared.highlights.is_empty() && cleared.current.is_none());
        assert_eq!(screen.find_total(), 0);
        // An answer that was on its way is dropped.
        let generation = screen.find.generation;
        find(
            &mut screen,
            FindEvent::Answered {
                chat_id: chat.id,
                generation: generation - 1,
                result: six(),
            },
        );
        assert_eq!(screen.find_total(), 0);
    }

    #[test]
    fn highlights_say_where_each_loaded_turn_matches_and_which_is_current() {
        let (chat, mut screen) = thread();
        search(&mut screen, &chat, "NEEDLE", &six());
        let bar = bar(&screen);
        assert_eq!(bar.highlights.len(), 3, "one reply piece per turn matches");
        let ranges: Vec<usize> = bar.highlights.iter().map(|h| h.ranges.len()).collect();
        assert_eq!(ranges, [1, 2, 3]);
        let current = bar.current.expect("the newest is loaded");
        assert_eq!(
            (current.piece, current.range),
            (1, 2),
            "the prompt is piece 0"
        );
        assert_eq!(bar.highlights[2].current, Some(2));
        assert_eq!(bar.highlights[0].current, None);
    }

    fn activity_turn(
        status: TurnStatus,
    ) -> (Chat, ConversationScreen, ot_client::domain::ChatTurn) {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t = turn(chat.id, 1, status, "go");
        let events = vec![
            event(
                1,
                &t,
                "thinking",
                json!({"kind": "thinking", "text": "pondering the needle"}),
            ),
            tool_call(2, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(3, &t, "r", "has a needle inside"),
            text(4, &t, "all done"),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 4));
        find(&mut screen, FindEvent::Open);
        (chat, screen, t)
    }

    fn turn_view(screen: &ConversationScreen) -> TurnView {
        view(screen).turns.into_iter().next().expect("a turn")
    }

    fn step_open(screen: &ConversationScreen, step: &str) -> bool {
        turn_view(screen).items.iter().any(|item| {
            matches!(item, TurnItemView::Activity { group }
                if group.steps.iter().any(|s| s.id == step && s.open))
        })
    }

    fn untouched(screen: &ConversationScreen) -> bool {
        screen.open_groups.is_empty()
            && screen.open_steps.is_empty()
            && screen.revealed_turns.is_empty()
    }

    #[test]
    fn the_current_match_says_how_many_matches_before_it_are_not_drawn() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(ActivityVisibility::ShowAll);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            event(
                1,
                &t,
                "thinking",
                json!({"kind": "thinking", "text": "a needle"}),
            ),
            tool_call(2, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(3, &t, "r", "a needle"),
            text(4, &t, "the needle"),
        ];
        open(&mut screen, page(vec![(t, events)], None, 4));
        find(&mut screen, FindEvent::Open);
        // Pieces: prompt, thought, name, input, output, reply. The newest is the reply.
        search(&mut screen, &chat, "needle", &found(&[(1, 3)]));
        let current = bar(&screen).current.expect("loaded");
        assert_eq!((current.piece, current.range), (5, 0));
        assert_eq!(
            current.hidden_before, 2,
            "the thought and the output sit in closed steps"
        );
        find(&mut screen, FindEvent::Next);
        let current = bar(&screen).current.expect("loaded");
        assert_eq!(current.piece, 4, "the output, in its opened step");
        assert_eq!(current.hidden_before, 1, "the thought is still closed");
        let marked = bar(&screen)
            .highlights
            .iter()
            .filter(|h| h.current.is_some())
            .count();
        assert_eq!(marked, 1, "one match is the current one");
    }

    #[test]
    fn show_all_opens_only_the_group_and_step_that_hold_the_match() {
        let (chat, mut screen, _) = activity_turn(TurnStatus::Completed);
        screen.set_visibility(ActivityVisibility::ShowAll);
        search(&mut screen, &chat, "needle", &found(&[(1, 2)]));
        // The newest is the tool output, in step "r".
        assert!(
            screen.revealed_turns.is_empty(),
            "nothing was hidden by the mode"
        );
        assert_eq!(screen.open_groups.len(), 1);
        assert!(step_open(&screen, "r"));
        find(&mut screen, FindEvent::Next);
        assert!(!step_open(&screen, "r"), "moving on folds the step back");
        assert!(step_open(&screen, "thought-1"));
        find(&mut screen, FindEvent::Close);
        assert!(
            untouched(&screen),
            "closing folds back everything find opened"
        );
    }

    #[test]
    fn hide_all_and_zen_open_only_the_turn_group_and_step_and_fold_back() {
        for mode in [ActivityVisibility::HideAll, ActivityVisibility::Zen] {
            let (chat, mut screen, t) = activity_turn(TurnStatus::Completed);
            screen.set_visibility(mode);
            search(&mut screen, &chat, "needle", &found(&[(1, 2)]));
            assert!(
                screen.revealed_turns.contains(&t.id.to_string()),
                "{mode:?} opens the turn"
            );
            assert!(step_open(&screen, "r"), "{mode:?} opens the step");
            assert_eq!(screen.visibility, mode, "the choice never changes");
            find(&mut screen, FindEvent::Close);
            assert!(untouched(&screen), "{mode:?} folds everything back");
            assert_eq!(screen.visibility, mode);
        }
    }

    #[test]
    fn zen_opens_the_turn_for_a_match_in_a_hidden_reply_only() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(ActivityVisibility::Zen);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            text(1, &t, "first the needle"),
            tool_call(2, &t, "r", "Read", json!({"file_path": "a.rs"})),
            tool_result(3, &t, "r", "x"),
            text(4, &t, "the end"),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 4));
        find(&mut screen, FindEvent::Open);
        search(&mut screen, &chat, "needle", &found(&[(1, 1)]));
        assert!(screen.revealed_turns.contains(&t.id.to_string()));
        assert!(screen.open_steps.is_empty(), "a reply has no step to open");
        find(&mut screen, FindEvent::Close);
        search_again_visible(&mut screen, &chat);
    }

    /// A match in the final reply opens nothing.
    fn search_again_visible(screen: &mut ConversationScreen, chat: &Chat) {
        find(screen, FindEvent::Open);
        search(screen, chat, "the end", &found(&[(1, 1)]));
        assert!(untouched(screen));
    }

    #[test]
    fn hide_successful_opens_for_a_successful_step_but_not_a_failed_one() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        screen.set_visibility(ActivityVisibility::HideSuccessful);
        let t = turn(chat.id, 1, TurnStatus::Completed, "go");
        let events = vec![
            tool_call(1, &t, "ok", "Read", json!({"file_path": "a.rs"})),
            tool_result(2, &t, "ok", "fine needle"),
            tool_call(3, &t, "bad", "Bash", json!({"command": "false"})),
            event(
                4,
                &t,
                "toolResult",
                json!({"kind": "toolResult", "id": "bad", "output": "needle broke", "isError": true}),
            ),
            text(5, &t, "done"),
        ];
        open(&mut screen, page(vec![(t.clone(), events)], None, 5));
        find(&mut screen, FindEvent::Open);
        search(&mut screen, &chat, "needle", &found(&[(1, 2)]));
        // Newest first: the failed step shows on its line already.
        assert!(screen.revealed_turns.is_empty());
        assert!(step_open(&screen, "bad"));
        find(&mut screen, FindEvent::Next);
        assert!(
            screen.revealed_turns.contains(&t.id.to_string()),
            "the successful step was hidden"
        );
        assert!(step_open(&screen, "ok"));
        assert!(
            !screen.open_steps.contains(&(
                screen
                    .open_groups
                    .iter()
                    .next()
                    .cloned()
                    .unwrap_or_default(),
                "bad".to_owned()
            ))
        );
        find(&mut screen, FindEvent::Close);
        assert!(untouched(&screen));
    }

    #[test]
    fn what_the_user_opened_stays_open() {
        let (chat, mut screen, t) = activity_turn(TurnStatus::Completed);
        screen.set_visibility(ActivityVisibility::Zen);
        let turn_id = t.id.to_string();
        screen.update(Event::ToggleHiddenSteps {
            turn_id: turn_id.clone(),
        });
        let group = screen.open_groups.iter().next().cloned().expect("a group");
        screen.update(Event::ToggleActivityStep {
            group_id: group.clone(),
            step_id: "thought-1".into(),
        });
        search(&mut screen, &chat, "needle", &found(&[(1, 2)]));
        // The match is in step "r"; opening it closed the user's step.
        assert!(step_open(&screen, "r") && !step_open(&screen, "thought-1"));
        find(&mut screen, FindEvent::Close);
        assert!(
            screen.revealed_turns.contains(&turn_id),
            "the user's turn stays open"
        );
        assert!(screen.open_groups.contains(&group));
        assert!(
            step_open(&screen, "thought-1"),
            "and the step find displaced is back"
        );
        assert!(!step_open(&screen, "r"));
        assert_eq!(screen.visibility, ActivityVisibility::Zen);
    }

    #[test]
    fn a_match_in_an_unloaded_turn_loads_earlier_pages_until_it_is_here() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let newest = turn(chat.id, 30, TurnStatus::Completed, "newest");
        open(
            &mut screen,
            page(
                vec![(newest.clone(), vec![text(300, &newest, "x")])],
                Some(30),
                300,
            ),
        );
        find(&mut screen, FindEvent::Open);
        let query = find(
            &mut screen,
            FindEvent::SetQuery {
                text: "needle".into(),
            },
        );
        let [Effect::FindPause { generation, .. }] = query.as_slice() else {
            panic!("expected a pause");
        };
        let generation = *generation;
        find(&mut screen, FindEvent::PauseDue { generation });
        let effects = find(
            &mut screen,
            FindEvent::Answered {
                chat_id: chat.id,
                generation,
                result: found(&[(5, 1)]),
            },
        );
        let [
            Effect::LoadConversationPage {
                before,
                limit,
                generation: page_generation,
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected a page load, got {effects:?}");
        };
        assert_eq!((*before, *limit), (30, CHAT_TURNS_MAX));
        assert_eq!(bar(&screen).label, "1 of 1");
        assert!(bar(&screen).loading && bar(&screen).current.is_none());
        // The page reaches seq 10 to 29: still not turn 5, so the next page is asked for.
        let mid: Vec<_> = (10..30)
            .map(|seq| {
                let t = turn(chat.id, seq, TurnStatus::Completed, "p");
                (t, Vec::new())
            })
            .collect();
        let effects = screen.update(Event::Loaded {
            generation: *page_generation,
            before: Some(30),
            chat: None,
            page: page(mid, Some(10), 300),
        });
        let [
            Effect::LoadConversationPage {
                before,
                generation: second,
                ..
            },
        ] = effects.as_slice()
        else {
            panic!("expected a second page load, got {effects:?}");
        };
        assert_eq!(*before, 10);
        let t5 = turn(chat.id, 5, TurnStatus::Completed, "p");
        let effects = screen.update(Event::Loaded {
            generation: *second,
            before: Some(10),
            chat: None,
            page: page(
                vec![(t5.clone(), vec![text(50, &t5, "a needle here")])],
                None,
                300,
            ),
        });
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e, Effect::LoadConversationPage { .. }))
        );
        let bar = bar(&screen);
        assert!(!bar.loading);
        assert_eq!(bar.current.map(|c| c.turn_id), Some(t5.id.to_string()));
    }

    #[test]
    fn a_streaming_turn_that_adds_a_match_changes_the_total_not_the_current_match() {
        let chat = chat("c", 1, false);
        let mut screen = online(&chat);
        let t1 = turn(chat.id, 1, TurnStatus::Completed, "p");
        let t2 = turn(chat.id, 2, TurnStatus::Running, "q");
        open(
            &mut screen,
            page(
                vec![
                    (t1.clone(), vec![text(1, &t1, "a needle")]),
                    (t2.clone(), vec![text(2, &t2, "so far")]),
                ],
                None,
                2,
            ),
        );
        find(&mut screen, FindEvent::Open);
        search(&mut screen, &chat, "needle", &found(&[(1, 1)]));
        assert_eq!(screen.find.current, Some((1, 0)));
        assert_eq!(bar(&screen).label, "1 of 1");
        let generation = screen.stream_generation;
        let effects = screen.update(Event::Streamed {
            generation,
            item: ot_client::ChatStreamEvent::Event {
                event: text(3, &t2, "two needle needle"),
            },
        });
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::FindInThread { .. } | Effect::FindPause { .. })),
            "the daemon is not asked again: {effects:?}"
        );
        assert_eq!(
            screen.find.current,
            Some((1, 0)),
            "the current match stays put"
        );
        assert_eq!(bar(&screen).label, "1 of 3");
    }
}
