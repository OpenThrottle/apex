//! The plan chat dock (plan 43854e09): the composer at the foot of the plan and task screens,
//! which grows upward into the plan's chat, so the user can iterate on the plan and its tasks
//! with an agent without leaving the screen.
//!
//! A plan has one chat, shared by the plan and all its tasks. The dock looks it up when the plan
//! opens (`chat.forPlan`); a plan without one gets it on the first send (`chat.send` with the
//! plan's id in its settings). The dock has no thread or composer of its own: while a plan or task screen is on
//! top, the app's one conversation and composer are the plan chat's (see `App::show_dock_thread`),
//! and the Chats tab gets its own conversation back when it is opened again.
//!
//! Each turn carries what it is about ([`ChatSubject`]): the plan, and the task on a task screen.
//! The chip shows it; clearing it sends turns without one until the subject changes. Stepping to
//! another task, or moving between the plan and a task, is a new subject, so the chip comes back.
//!
//! On the plan screen the chat is a tab of its own at the page's full height (`PlanTab::Chat`);
//! under every other tab, and on a task screen, the dock is a strip (the message count, the start
//! of the last reply and "Open chat") over the compact composer. Sending from it stays on the tab.

use ot_client::domain::{ChatId, ChatListItem, ChatSubject, PlanId};

use crate::client::ClientFailure;
use crate::conversation::{ChatView, TurnItemView};
use crate::effect::Effect;

/// The plan chat dock, ready to draw on the plan and task screens.
///
/// Collapsed (`expanded` false), draw the strip (`messages_label`, `last_reply`, "Open chat") over
/// one compact composer row: the chip and `thread.composer`. "Open chat" sends
/// `Intent::SetPlanTab { tab: PlanTab::Chat }` when `chat_is_tab`, else
/// `Intent::SetChatDockExpanded { expanded: true }`. Expanded (a task screen only), draw `thread`
/// above the composer, capped at about half the column (a sheet on a narrow window). While
/// `on_chat_tab`, draw no dock: the Chat tab draws `thread` at full height with the full composer.
/// The collapse control, Escape while expanded and the narrow sheet's presentation binding send
/// `Intent::SetChatDockExpanded`. The composer's own
/// intents (`SetChatDraft`, the pickers, dictation) work as on the Chats tab, and
/// Return sends `Intent::SendDockChat`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DockView {
    /// The plan's chat, once it exists (found when the plan opened, or made by the first send).
    /// While it is `Some`, `Intent::OpenDockChat` opens it on the Chats tab.
    pub chat_id: Option<String>,
    /// The plan's chat is being looked up: draw the composer disabled.
    pub finding: bool,
    /// Why the plan's chat could not be looked up; `Intent::Refresh` asks again.
    pub error: Option<String>,
    /// The plan's chat, or a chat not started yet that becomes it on the first send, with its
    /// composer in `thread.composer`. `None` until the lookup answers.
    pub thread: Option<ChatView>,
    /// The chip: "Plan" on the plan screen, "Task 3" on the third task in run order.
    pub subject_label: String,
    /// The next turn carries the chip's subject. False after `Intent::ClearDockSubject`: draw the
    /// chip cleared, and the turn goes without one.
    pub has_subject: bool,
    /// Expanded into the thread rather than one composer row; remembered per width class. Never
    /// on the plan screen, where the Chat tab is the expanded chat.
    pub expanded: bool,
    /// The chat's messages: the prompts sent and the replies to them.
    pub message_count: u32,
    /// The strip's count: "12 messages", "1 message", "No messages yet".
    pub messages_label: String,
    /// The start of the newest reply, on one line; `None` before the first.
    pub last_reply: Option<String>,
    /// The full chat is the plan screen's Chat tab ("Open chat" picks it), not the expanded dock.
    pub chat_is_tab: bool,
    /// The plan screen's Chat tab is on show: the dock is not drawn.
    pub on_chat_tab: bool,
}

/// How much of the newest reply the strip keeps; the line is cut off with an ellipsis anyway.
const REPLY_CHARS: usize = 160;

/// The strip's summary of `thread`: how many messages (each prompt, and each turn's reply once it
/// has text) and the start of the newest reply, its whitespace folded onto one line.
#[must_use]
pub fn chat_summary(thread: Option<&ChatView>) -> (u32, Option<String>) {
    let Some(thread) = thread else {
        return (0, None);
    };
    let mut count = 0_u32;
    let mut last = None;
    for turn in thread.turns.iter().filter(|t| !t.is_rewind_marker) {
        count = count.saturating_add(1);
        let reply = turn
            .items
            .iter()
            .rev()
            .find_map(|item| match item {
                TurnItemView::Text { doc } => Some(doc),
                _ => None,
            })
            .or(turn.streaming.as_ref())
            .map(ot_markdown::to_plain_text)
            .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|text| !text.is_empty());
        if let Some(reply) = reply {
            count = count.saturating_add(1);
            last = Some(match reply.char_indices().nth(REPLY_CHARS) {
                Some((at, _)) => format!("{}…", reply[..at].trim_end()),
                None => reply,
            });
        }
    }
    (count, last)
}

/// "12 messages", "1 message", "No messages yet".
#[must_use]
pub fn messages_label(count: u32) -> String {
    match count {
        0 => "No messages yet".to_owned(),
        1 => "1 message".to_owned(),
        n => format!("{n} messages"),
    }
}

/// Where the dock is drawn, for [`Dock::view`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DockPlace {
    /// Expanded into the thread (a task screen's choice).
    pub(crate) expanded: bool,
    /// On the plan screen, where the chat is a tab.
    pub(crate) chat_is_tab: bool,
    /// The plan screen's Chat tab is on show.
    pub(crate) on_chat_tab: bool,
}

impl DockPlace {
    /// Fill `view`'s place and its strip from `view.thread`.
    pub(crate) fn apply(self, view: &mut DockView) {
        let (count, last) = chat_summary(view.thread.as_ref());
        view.expanded = self.expanded && !self.chat_is_tab;
        view.chat_is_tab = self.chat_is_tab;
        view.on_chat_tab = self.on_chat_tab;
        view.message_count = count;
        view.messages_label = messages_label(count);
        view.last_reply = last;
    }
}

/// What the dock knows of the plan's chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    /// Not asked yet (offline), or the answer failed.
    Unknown,
    Finding,
    /// The plan's chat, or none yet.
    Known(Option<ChatId>),
}

/// The plan's chat, as far as the dock knows ([`Dock::chat`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlanChat {
    /// Not looked up yet, or the lookup is on its way.
    Unknown,
    /// The plan has no chat yet: the first send makes it.
    NoChat,
    Chat(ChatId),
}

impl PlanChat {
    /// The chat's id, when the plan is known to have one.
    pub(crate) const fn id(self) -> Option<ChatId> {
        match self {
            Self::Chat(id) => Some(id),
            Self::Unknown | Self::NoChat => None,
        }
    }
}

/// The Chats tab's conversation while a dock drives the app's one conversation (see
/// `App::show_dock_thread`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ParkedChat {
    /// Nothing is set aside: no conversation was open on the Chats tab, or no dock has taken over.
    #[default]
    Nothing,
    /// A new chat, not started yet.
    NewChat,
    Chat(ChatId),
}

impl ParkedChat {
    /// Set `conversation` aside: a chat's id, or `None` for a new chat.
    pub(crate) const fn conversation(chat_id: Option<ChatId>) -> Self {
        match chat_id {
            Some(id) => Self::Chat(id),
            None => Self::NewChat,
        }
    }
}

/// The dock of one plan: its chat and the subject the user cleared.
#[derive(Debug)]
pub(crate) struct Dock {
    plan_id: PlanId,
    lookup: Lookup,
    error: Option<String>,
    /// The subject the user cleared; it stays cleared until the subject on screen changes.
    cleared: Option<ChatSubject>,
}

impl Dock {
    pub(crate) const fn new(plan_id: PlanId) -> Self {
        Self {
            plan_id,
            lookup: Lookup::Unknown,
            error: None,
            cleared: None,
        }
    }

    pub(crate) const fn plan_id(&self) -> PlanId {
        self.plan_id
    }

    /// Ask for the plan's chat, unless it is known or on its way. Offline it waits for the
    /// reconnect's reload.
    pub(crate) fn find(&mut self, online: bool) -> Vec<Effect> {
        if !online || self.lookup != Lookup::Unknown {
            return Vec::new();
        }
        self.lookup = Lookup::Finding;
        vec![Effect::LoadPlanChat {
            plan_id: self.plan_id,
        }]
    }

    /// `chat.forPlan` answered for this dock's plan: the chat is known (or the failure shown).
    /// An answer nobody waits for any more (the first send made the chat meanwhile) is ignored.
    pub(crate) fn found(&mut self, outcome: &Result<Option<ChatListItem>, ClientFailure>) {
        if self.lookup != Lookup::Finding {
            return;
        }
        match outcome {
            Ok(item) => {
                self.lookup = Lookup::Known(item.as_ref().map(|item| item.chat.id));
                self.error = None;
            }
            Err(failure) => {
                self.lookup = Lookup::Unknown;
                self.error = failure.display();
            }
        }
    }

    /// The plan's chat, as far as it is known.
    pub(crate) const fn chat(&self) -> PlanChat {
        match self.lookup {
            Lookup::Known(Some(id)) => PlanChat::Chat(id),
            Lookup::Known(None) => PlanChat::NoChat,
            Lookup::Unknown | Lookup::Finding => PlanChat::Unknown,
        }
    }

    /// The first send made the plan's chat.
    pub(crate) fn set_chat(&mut self, chat_id: ChatId) {
        self.lookup = Lookup::Known(Some(chat_id));
        self.error = None;
    }

    /// `chat_id` was deleted: when it is the plan's chat, the plan's chat is unknown again,
    /// to be looked up, so the dock never sends to a deleted chat (and finds it again after an undo).
    pub(crate) fn forget(&mut self, chat_id: ChatId) {
        if self.lookup == Lookup::Known(Some(chat_id)) {
            self.lookup = Lookup::Unknown;
        }
    }

    /// `chat_id`, a live chat of this plan, came back (an undone delete) or changed: when the dock
    /// knows no chat for the plan, it is the plan's chat (the newest live one, as `chat.forPlan`
    /// answers), so the next send goes to it rather than making another. True when adopted.
    pub(crate) fn adopt(&mut self, chat_id: ChatId) -> bool {
        if matches!(self.lookup, Lookup::Known(Some(_))) {
            return false;
        }
        self.lookup = Lookup::Known(Some(chat_id));
        self.error = None;
        true
    }

    /// What the next turn is about, given the subject on screen: none once the user cleared it.
    pub(crate) fn subject(&self, on_screen: ChatSubject) -> Option<ChatSubject> {
        (self.cleared != Some(on_screen)).then_some(on_screen)
    }

    /// Send the next turns without `on_screen`'s subject.
    pub(crate) const fn clear_subject(&mut self, on_screen: ChatSubject) {
        self.cleared = Some(on_screen);
    }

    /// The subject on screen is now `on_screen` (or no plan screen is on top): a cleared subject
    /// that is no longer on screen comes back for the next one.
    pub(crate) fn subject_shown(&mut self, on_screen: Option<ChatSubject>) {
        if self.cleared.is_some() && self.cleared != on_screen {
            self.cleared = None;
        }
    }

    /// The dock as drawn, around `thread` (the app's conversation, while the dock drives it).
    pub(crate) fn view(
        &self,
        thread: Option<ChatView>,
        subject_label: String,
        has_subject: bool,
        place: DockPlace,
    ) -> DockView {
        let mut view = DockView {
            chat_id: self.chat().id().map(|id| id.to_string()),
            finding: self.lookup == Lookup::Finding,
            error: self.error.clone(),
            thread,
            subject_label,
            has_subject,
            ..DockView::default()
        };
        place.apply(&mut view);
        view
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatAttention, TaskId};

    use super::*;
    use crate::client::FailureKind;

    #[test]
    fn the_lookup_runs_once_online_and_again_after_a_failure() {
        let plan_id = PlanId::new_v7();
        let mut dock = Dock::new(plan_id);
        assert!(dock.find(false).is_empty(), "offline it waits");
        assert_eq!(dock.find(true), [Effect::LoadPlanChat { plan_id }]);
        assert!(dock.find(true).is_empty(), "already on its way");
        assert!(
            dock.view(None, String::new(), true, DockPlace::default())
                .finding
        );
        dock.found(&Err(ClientFailure::new(FailureKind::Other, "boom")));
        assert_eq!(dock.chat(), PlanChat::Unknown);
        assert!(
            dock.view(None, String::new(), true, DockPlace::default())
                .error
                .is_some()
        );
        assert_eq!(dock.find(true), [Effect::LoadPlanChat { plan_id }]);
        let chat = crate::chat_list::tests::chat("Plan chat", 1, false);
        dock.found(&Ok(Some(ChatListItem {
            detail: Default::default(),
            chat: chat.clone(),
            running: false,
            attention: ChatAttention::Idle,
        })));
        assert_eq!(dock.chat(), PlanChat::Chat(chat.id));
        assert!(dock.find(true).is_empty(), "known");
        let view = dock.view(None, "Plan".to_owned(), true, DockPlace::default());
        assert_eq!(view.chat_id, Some(chat.id.to_string()));
        assert!(!view.finding && view.error.is_none());
    }

    #[test]
    fn the_strip_counts_messages_in_words() {
        assert_eq!(messages_label(0), "No messages yet");
        assert_eq!(messages_label(1), "1 message");
        assert_eq!(messages_label(12), "12 messages");
        assert_eq!(chat_summary(None), (0, None));
    }

    #[test]
    fn a_task_screen_dock_expands_and_the_plan_screen_never_does() {
        let mut view = DockView::default();
        DockPlace {
            expanded: true,
            chat_is_tab: false,
            on_chat_tab: false,
        }
        .apply(&mut view);
        assert!(view.expanded && !view.chat_is_tab);
        DockPlace {
            expanded: true,
            chat_is_tab: true,
            on_chat_tab: true,
        }
        .apply(&mut view);
        assert!(!view.expanded && view.chat_is_tab && view.on_chat_tab);
        assert_eq!(view.messages_label, "No messages yet");
    }

    #[test]
    fn a_cleared_subject_stays_cleared_until_the_subject_on_screen_changes() {
        let plan_id = PlanId::new_v7();
        let on_task = |task_id| ChatSubject {
            plan_id,
            task_id: Some(task_id),
        };
        let (three, four) = (TaskId::new_v7(), TaskId::new_v7());
        let mut dock = Dock::new(plan_id);
        assert_eq!(dock.subject(on_task(three)), Some(on_task(three)));
        dock.clear_subject(on_task(three));
        assert_eq!(dock.subject(on_task(three)), None);
        dock.subject_shown(Some(on_task(three)));
        assert_eq!(dock.subject(on_task(three)), None, "still on task 3");
        dock.subject_shown(Some(on_task(four)));
        assert_eq!(dock.subject(on_task(four)), Some(on_task(four)));
        dock.subject_shown(Some(on_task(three)));
        assert_eq!(
            dock.subject(on_task(three)),
            Some(on_task(three)),
            "stepping back is a new subject too"
        );
    }
}
