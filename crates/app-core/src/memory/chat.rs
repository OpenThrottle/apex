//! The demo daemon's chats (ADR-24): a few seeded conversations, the chat methods of
//! [`AppClient`](crate::client::AppClient), and a simulated streaming turn (thinking, tool calls,
//! text deltas, a stored reply, cost) that can be stopped, queues follow-ups and runs the next.

use ot_client::domain::{ChatGoal, DEFAULT_GOAL_TURNS, GoalAction, GoalState};
use ot_client::{
    ComposerDraft, ComposerDraftEntry, ComposerDraftItem, ComposerDraftTarget, ComposerStash,
    ComposerStashContent, DraftMarkupEntry, MAX_COMPOSER_STASHES,
};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::Duration;

use ot_client::domain::{
    AgentAccount, AgentAccountIdentity, AgentInstall, AgentSession, AgentSessionEnd, AgentStatus,
    Attachment, AttachmentId, AttachmentMime, AutomationId, Chat, ChatAccess, ChatActivity,
    ChatAttention, ChatChild, ChatCounts, ChatEvent, ChatFindFields, ChatGroup, ChatGroupId,
    ChatId, ChatListFilter, ChatListItem, ChatListView as ChatListKind, ChatPlace, ChatRowDetail,
    ChatRule, ChatRuleId, ChatSettledBy, ChatSort, ChatState as ChatStateKind, ChatTurn,
    ChatTurnId, Checkout, CheckoutId, CheckoutKind, ChildState, ComposerStashId, CredentialKind,
    DriverCapabilities, JobId, LoginStatus, ModelOption, PermissionChoice, PlanId, ProjectId,
    Repository, RepositoryId, RepositoryRule, RepositoryRuleId, RepositoryScopes, RuleSpec,
    ThreadCheckout, TokenUsage, TurnEdit, TurnStatus, UnattributedReason, UnixMillis, derive_title,
};
use ot_client::{
    AgentSessionChange, AttachmentData, Base64Bytes, ChatSent, ChatSession, ChatStreamEvent,
    ChatTurnEvents, ChatTurnsPage, Cursor, Page, SessionActivity, SessionContext, SessionCost,
    SessionSettings, SessionTarget, SessionToolCall, TurnSettings, chat_page_limit,
    chat_turns_limit,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::MemoryDaemon;
use crate::client::{ChatListStream, ChatStream, ClientFailure, FailureKind, Fallible};
use crate::offline_queue::RestAction;

/// Filler chats behind the seeds, so the sidebar runs to two pages (`chat.list` serves 50).
const ARCHIVE_CHATS: usize = 60;

/// How far back the demo's "today" chats reach.
const TODAY_SPAN_MS: i64 = 6 * 3_600_000;

/// When a demo record `age` milliseconds old is stamped, so it falls on the same UTC day as `now`
/// if `age` is under [`TODAY_SPAN_MS`]. Just after midnight UTC a chat hours old would land on the
/// previous day and leave the sidebar's Today section; those ages are squeezed, in order, into the
/// part of today already gone. Older ages are kept as they are.
pub(super) fn demo_stamp(now: i64, age: i64) -> i64 {
    const DAY_MS: i64 = 86_400_000;
    let elapsed = now.rem_euclid(DAY_MS);
    let age = if age < TODAY_SPAN_MS && elapsed < TODAY_SPAN_MS {
        age * elapsed / TODAY_SPAN_MS
    } else {
        age
    };
    now - age
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0001_0000 + n)
}

/// A composer draft as saved: its text, its chips and a new thread's worktree choice.
type SavedDraft = (String, Vec<ComposerDraftItem>, Option<Vec<RepositoryId>>);

/// What the demo daemon holds of chats.
#[derive(Debug, Default)]
pub(super) struct ChatState {
    chats: Vec<Chat>,
    /// The sidebar's groups, in display order.
    groups: Vec<ChatGroup>,
    turns: Vec<ChatTurn>,
    events: Vec<ChatEvent>,
    next_event: i64,
    /// The running turns' text so far: deltas no stored `text` event has superseded.
    live_text: HashMap<ChatTurnId, String>,
    /// Seeded running turns whose simulation starts when someone follows the chat.
    pending_live: HashSet<ChatTurnId>,
    list_watchers: Vec<mpsc::UnboundedSender<ChatListItem>>,
    chat_watchers: Vec<(ChatId, mpsc::UnboundedSender<ChatStreamEvent>)>,
    checkouts: Vec<Checkout>,
    /// The last model call's usage and the model's window, for the chats the demo gives some.
    usage: HashMap<ChatId, (TokenUsage, u64)>,
    /// MCP Apps by tool call id (`chat.app.resolve`), as tests set them.
    apps: HashMap<String, ot_client::ChatAppResource>,
    /// Each chat's agent sessions, oldest first, once one has been cleared, restarted or compacted.
    sessions: HashMap<ChatId, Vec<AgentSession>>,
    /// What each chat's running turn waits on, for the chats the demo has asking the user.
    asks: HashMap<ChatId, DemoAsk>,
    /// The seeded repositories' names, for a row's place.
    repository_names: HashMap<RepositoryId, String>,
    /// The repositories' "always allow" rules.
    repository_rules: Vec<RepositoryRule>,
    /// The chats the demo says changed files, so they can be to review.
    reviewable: HashSet<ChatId>,
    /// The looked-at marks: the fingerprint of the file's diff when it was marked.
    marks: HashMap<(ChatId, CheckoutId, String), String>,
    /// When each chat was last reactivated or woken: the rest of what `ifNotActiveSince` looks at
    /// is on the chat.
    back_since: HashMap<ChatId, UnixMillis>,
    /// Each chat's "always allow in this thread" rules, oldest first.
    rules: HashMap<ChatId, Vec<ChatRule>>,
    /// Chunked uploads in flight: the name and the bytes so far.
    uploads: HashMap<AttachmentId, (String, Vec<u8>)>,
    /// Uploaded images and their bytes (`attachment.upload`).
    attachments: HashMap<AttachmentId, (Attachment, Vec<u8>)>,
    /// Each thread's goal (`/goal`). The demo judges no turn against it.
    goals: HashMap<ChatId, ChatGoal>,
    /// The turns each chat's edit hid (`chat.editFrom`), until the next send or an undo.
    rewound: HashMap<ChatId, Vec<ChatTurn>>,
    /// What the composer held for a sent turn (`composer.sent.save`).
    composed: HashMap<ChatTurnId, ComposerStashContent>,
    /// Stashed drafts (`composer.stash.add`), oldest first.
    stashes: Vec<(ComposerStashId, ComposerStashContent, UnixMillis)>,
    /// Saved composer drafts (`composer.draft.save`).
    drafts: HashMap<ComposerDraftTarget, SavedDraft>,
}

/// An open tool prompt or question of a demo chat's running turn.
#[derive(Clone, Debug)]
pub(super) enum DemoAsk {
    /// A tool prompt: the tool and its input.
    Approval { tool: String, input: Value },
    /// A clarifying question.
    Question(String),
}

/// Each chip with its attachment's record.
fn draft_entries(chat: &ChatState, items: &[ComposerDraftItem]) -> Vec<ComposerDraftEntry> {
    items
        .iter()
        .map(|item| ComposerDraftEntry {
            attachment: item
                .attachment_id
                .and_then(|id| chat.attachments.get(&id))
                .map(|(attachment, _)| attachment.clone()),
            context: item.context.clone(),
            markup: item.markup.as_ref().and_then(|markup| {
                chat.attachments
                    .get(&markup.original_attachment_id)
                    .map(|(original, _)| DraftMarkupEntry {
                        original: original.clone(),
                        marks: markup.marks.clone(),
                    })
            }),
        })
        .collect()
}

/// A cursor the demo daemon cannot read.
fn invalid(err: impl std::fmt::Display) -> ClientFailure {
    ClientFailure::new(FailureKind::Other, err.to_string())
}

/// The column a list is ordered by: a time, newest first, or the title, A to Z.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Column {
    Time(Reverse<i64>),
    Title(String),
}

/// The id, descending after a time and ascending after a title.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Tie {
    Newest(Reverse<ChatId>),
    Oldest(ChatId),
}

/// The time `view` orders `chat` by under the updated sort, which is also what its cursor holds.
fn updated_key(chat: &Chat, view: ChatListKind) -> UnixMillis {
    match view {
        ChatListKind::Active => chat.listed_at(),
        ChatListKind::Snoozed => chat.snoozed_until.unwrap_or(UnixMillis(i64::MAX)),
        ChatListKind::Settled => chat.settled_at.unwrap_or(chat.updated_at),
        ChatListKind::Archived => chat.updated_at,
    }
}

/// A list's order: the active one pins first; then by `sort` (see [`updated_key`]; the snoozed
/// list is soonest wake first). The cursor holds the same key.
fn sort_key(chat: &Chat, view: ChatListKind, sort: ChatSort) -> (Reverse<bool>, Column, Tie) {
    let pinned = Reverse(chat.pinned && view == ChatListKind::Active);
    match sort {
        ChatSort::Updated => {
            let at = match view {
                ChatListKind::Snoozed => updated_key(chat, view).0.saturating_neg(),
                _ => updated_key(chat, view).0,
            };
            (
                pinned,
                Column::Time(Reverse(at)),
                Tie::Newest(Reverse(chat.id)),
            )
        }
        ChatSort::Created => (
            pinned,
            Column::Time(Reverse(chat.created_at.0)),
            Tie::Newest(Reverse(chat.id)),
        ),
        ChatSort::Title => (
            pinned,
            Column::Title(chat.title.to_lowercase()),
            Tie::Oldest(chat.id),
        ),
    }
}

/// Whether `chat` is in `view`'s list.
fn in_view(chat: &Chat, view: ChatListKind) -> bool {
    chat.deleted_at.is_none()
        && match view {
            ChatListKind::Active => {
                chat.archived_at.is_none() && chat.settled_at.is_none() && chat.snoozed_at.is_none()
            }
            ChatListKind::Snoozed => chat.archived_at.is_none() && chat.snoozed_at.is_some(),
            ChatListKind::Settled => chat.archived_at.is_none() && chat.settled_at.is_some(),
            ChatListKind::Archived => chat.archived_at.is_some(),
        }
}

impl ChatState {
    /// The registered checkouts (the composer's, and an automation's, targets).
    pub(super) fn checkouts(&self) -> &[Checkout] {
        &self.checkouts
    }

    /// Whether the user marked `file` of the checkout looked at, at its current version.
    pub(super) fn is_marked(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        file: &ot_client::FileDiff,
    ) -> bool {
        self.marks
            .get(&(chat_id, checkout_id, file.path.clone()))
            .is_some_and(|marked| *marked == file.fingerprint)
    }

    /// Mark a file looked at (`Some(fingerprint)`) or take its mark off, and publish the chat.
    pub(super) fn set_mark(
        &mut self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: &str,
        fingerprint: Option<String>,
    ) {
        let key = (chat_id, checkout_id, path.to_owned());
        match fingerprint {
            Some(fingerprint) => {
                self.marks.insert(key, fingerprint);
            }
            None => {
                self.marks.remove(&key);
            }
        }
        self.publish_chat(chat_id);
    }

    /// How many files the demo's changes of `chat` the user has not looked at.
    fn unreviewed_files(&self, chat: &Chat) -> u32 {
        if !self.reviewable.contains(&chat.id) {
            return 0;
        }
        let mut count = 0;
        for checkout_id in &chat.targets {
            let Some(checkout) = self.checkouts.iter().find(|c| c.id == *checkout_id) else {
                continue;
            };
            let name = self
                .repository_names
                .get(&checkout.repository_id)
                .cloned()
                .unwrap_or_else(|| checkout.display_name.clone());
            for file in super::MemoryDaemon::demo_files(&name) {
                count += u32::from(!self.is_marked(chat.id, *checkout_id, &file));
            }
        }
        count
    }

    /// Tell the chat list's followers `chat_id` changed (its linked issues, say).
    pub(super) fn touch(&mut self, chat_id: ChatId) {
        self.publish_chat(chat_id);
    }

    pub(super) fn chats(&self) -> &[Chat] {
        &self.chats
    }

    pub(super) fn turns(&self) -> &[ChatTurn] {
        &self.turns
    }

    /// Mark chats as made by `automation` (the sidebar's "Automations" marker).
    pub(super) fn mark_automations(&mut self, chats: &[ChatId], automation: AutomationId) {
        for chat in self.chats.iter_mut().filter(|c| chats.contains(&c.id)) {
            chat.automation_id = Some(automation);
        }
    }

    /// A chat and a finished turn, as a fired automation writes them.
    pub(super) fn automation_turn(
        &mut self,
        name: &str,
        prompt: &str,
        automation: AutomationId,
        now: UnixMillis,
    ) -> (Chat, ChatTurn) {
        self.next_event += 1;
        let chat = Chat {
            id: ChatId::new_v7(),
            title: format!("{name} · just now"),
            title_set_by_user: true,
            pinned: false,
            pin_order: None,
            driver: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("medium".to_owned()),
            access: ChatAccess::AutoAcceptEdits,
            targets: Vec::new(),
            resume_session_id: None,
            automation_id: Some(automation),
            deleted_at: None,
            archived_at: None,
            settled_at: None,
            settled_by: None,
            snoozed_at: None,
            snoozed_until: None,
            woke_at: None,
            resume_at: None,
            auto_settle: true,
            browser: false,
            browser_profile_id: None,
            devices: false,
            unread: true,
            forked_from_chat_id: None,
            parent_chat_id: None,
            command_run_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            pull_requests: Vec::new(),
            pending_repository_ids: Vec::new(),
            thread_folder: None,
            group_id: None,
            created_at: now,
            updated_at: now,
        };
        let turn = ChatTurn {
            subject: None,
            id: ChatTurnId::new_v7(),
            chat_id: chat.id,
            seq: 1,
            prompt: prompt.to_owned(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
            access: chat.access,
            targets: Vec::new(),
            status: TurnStatus::Completed,
            job_id: None,
            outcome: None,
            cost_usd: Some(0.08),
            created_at: now,
            started_at: Some(now),
            finished_at: Some(now),
            cancel_requested_at: None,
            agent_account: None,
            kind: Default::default(),
            attachments: Vec::new(),
            app_sent: false,
            goal_step: None,
            steering: false,
        };
        self.chats.push(chat.clone());
        self.turns.push(turn.clone());
        self.publish_chat(chat.id);
        (chat, turn)
    }

    /// End the chat's agent session for `reason` and begin the next, as `chat.clear` and
    /// `chat.restart` do: the new session carries the driver id only for a restart.
    fn next_session(
        &mut self,
        chat_id: ChatId,
        reason: AgentSessionEnd,
        summary: Option<String>,
    ) -> Fallible<AgentSessionChange> {
        let chat = self
            .chats
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
        if self.running(chat_id) {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                "a turn is in flight; wait for it or cancel it first",
            ));
        }
        let now = UnixMillis::now();
        let after_turn_seq = self
            .turns
            .iter()
            .filter(|t| t.chat_id == chat_id && t.status != TurnStatus::Queued)
            .map(|t| t.seq)
            .max()
            .unwrap_or(0);
        let sessions = self.sessions.entry(chat_id).or_default();
        if sessions.is_empty() {
            sessions.push(AgentSession {
                chat_id,
                seq: 1,
                session_id: chat.resume_session_id.clone(),
                after_turn_seq: 0,
                started_at: chat.created_at,
                ended_at: None,
                end_reason: None,
                summary: None,
                compact_turn_seq: None,
                driver: chat.driver.clone(),
            });
        }
        let Some(ended) = sessions.last_mut() else {
            return Err(ClientFailure::new(FailureKind::Other, "no session"));
        };
        ended.ended_at = Some(now);
        ended.end_reason = Some(reason);
        let ended = ended.clone();
        let started = AgentSession {
            chat_id,
            seq: ended.seq + 1,
            session_id: ended
                .session_id
                .clone()
                .filter(|_| reason == AgentSessionEnd::Restarted),
            after_turn_seq,
            started_at: now,
            ended_at: None,
            end_reason: None,
            summary,
            compact_turn_seq: None,
            driver: ended.driver.clone(),
        };
        sessions.push(started.clone());
        if let Some(record) = self.chats.iter_mut().find(|c| c.id == chat_id) {
            record.resume_session_id.clone_from(&started.session_id);
        }
        self.append(
            chat_id,
            None,
            "agentSessionStarted",
            json!({"ended": ended, "started": started}),
        );
        self.publish_chat(chat_id);
        Ok(AgentSessionChange { ended, started })
    }

    pub(super) fn checkouts_mut(&mut self) -> &mut Vec<Checkout> {
        &mut self.checkouts
    }

    pub(super) fn chat_mut(&mut self, chat_id: ChatId) -> Option<&mut Chat> {
        self.chats
            .iter_mut()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
    }

    /// A turn of the chat is queued or running.
    pub(super) fn is_busy(&self, chat_id: ChatId) -> bool {
        self.running(chat_id)
    }

    /// Record a pull request the chat opened, and tell the sidebar.
    pub(super) fn add_pull_request(
        &mut self,
        chat_id: ChatId,
        pr: ot_client::domain::ChatPullRequest,
    ) {
        if let Some(chat) = self.chat_mut(chat_id) {
            chat.pull_requests.push(pr);
        }
        self.publish_chat(chat_id);
    }

    /// Mark the chat's pull request at `url` merged, as otd's `pr_watch` would, and tell the list
    /// stream. Returns whether it changed anything.
    pub(super) fn mark_pull_request_merged(&mut self, chat_id: ChatId, url: &str) -> bool {
        let Some(pr) = self.chat_mut(chat_id).and_then(|chat| {
            chat.pull_requests
                .iter_mut()
                .find(|pr| pr.url == url && pr.merged_at.is_none())
        }) else {
            return false;
        };
        pr.merged_at = Some(UnixMillis::now());
        self.publish_chat(chat_id);
        true
    }

    /// The marker turn a rewind to `to` adds: settled at once, no job.
    pub(super) fn add_marker_turn(&mut self, chat_id: ChatId, to: &ChatTurn) -> ChatTurnId {
        let now = UnixMillis::now();
        let seq = self
            .turns
            .iter()
            .filter(|t| t.chat_id == chat_id)
            .map(|t| t.seq)
            .max()
            .unwrap_or(0)
            + 1;
        let marker = ChatTurn {
            kind: ot_client::domain::ChatTurnKind::RewindMarker,
            subject: None,
            id: ChatTurnId::new_v7(),
            chat_id,
            seq,
            prompt: format!("Rewound to before turn {}", to.seq),
            model: None,
            effort: None,
            access: to.access,
            targets: to.targets.clone(),
            status: TurnStatus::Completed,
            job_id: None,
            outcome: None,
            cost_usd: None,
            created_at: now,
            started_at: None,
            finished_at: Some(now),
            cancel_requested_at: None,
            agent_account: None,
            attachments: Vec::new(),
            app_sent: false,
            goal_step: None,
            steering: false,
        };
        self.turns.push(marker.clone());
        self.append(
            chat_id,
            Some(marker.id),
            "turnAdded",
            json!({ "turn": marker }),
        );
        self.publish_chat(chat_id);
        marker.id
    }

    /// A finished thread over `targets`, one completed turn per prompt, for the demo.
    pub(super) fn seed_thread(&mut self, title: &str, targets: &[CheckoutId], prompts: &[&str]) {
        let now = UnixMillis::now().0;
        let hour = 3_600_000;
        let chat_id = ChatId::from(id(2_000));
        let record = Chat {
            id: chat_id,
            title: title.to_owned(),
            title_set_by_user: true,
            pinned: false,
            pin_order: None,
            driver: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("medium".to_owned()),
            access: ChatAccess::AutoAcceptEdits,
            targets: targets.to_vec(),
            resume_session_id: Some("demo-session-multi".to_owned()),
            automation_id: None,
            deleted_at: None,
            archived_at: None,
            settled_at: None,
            settled_by: None,
            snoozed_at: None,
            snoozed_until: None,
            woke_at: None,
            resume_at: None,
            auto_settle: true,
            browser: false,
            browser_profile_id: None,
            devices: false,
            unread: false,
            forked_from_chat_id: None,
            parent_chat_id: None,
            command_run_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            pull_requests: Vec::new(),
            pending_repository_ids: Vec::new(),
            thread_folder: Some(
                "/Users/demo/.openthrottle/worktrees/threads/shared-types".to_owned(),
            ),
            group_id: None,
            created_at: UnixMillis(demo_stamp(now, 6 * hour)),
            updated_at: UnixMillis(demo_stamp(now, 5 * hour)),
        };
        self.chats.push(record.clone());
        for (n, prompt) in prompts.iter().enumerate() {
            let seq = i64::try_from(n).unwrap_or(0) + 1;
            let at = UnixMillis(demo_stamp(now, (6 - seq) * hour));
            let turn = ChatTurn {
                kind: ot_client::domain::ChatTurnKind::Prompt,
                subject: None,
                id: ChatTurnId::from(id(2_100 + n as u128)),
                chat_id,
                seq,
                prompt: (*prompt).to_owned(),
                model: record.model.clone(),
                effort: record.effort.clone(),
                access: record.access,
                targets: record.targets.clone(),
                status: TurnStatus::Completed,
                job_id: Some(JobId::from(id(2_200 + n as u128))),
                outcome: None,
                cost_usd: Some(0.08),
                created_at: at,
                started_at: Some(at),
                finished_at: Some(at),
                cancel_requested_at: None,
                agent_account: Some(super::demo_account()),
                attachments: Vec::new(),
                app_sent: false,
                goal_step: None,
                steering: false,
            };
            self.turns.push(turn.clone());
            self.agent(chat_id, turn.id, "text", json!({"text": "Done."}));
            self.agent(
                chat_id,
                turn.id,
                "finished",
                json!({"outcome": {"status": "success"}, "costUsd": 0.08, "turns": 1}),
            );
        }
    }

    fn is_open(turn: &ChatTurn) -> bool {
        match turn.status {
            TurnStatus::Running => true,
            TurnStatus::Queued => turn.job_id.is_some(),
            _ => false,
        }
    }

    fn running(&self, chat_id: ChatId) -> bool {
        self.turns
            .iter()
            .any(|t| t.chat_id == chat_id && Self::is_open(t))
    }

    fn item(&self, chat_id: ChatId) -> Option<ChatListItem> {
        self.chats.iter().find(|c| c.id == chat_id).map(|chat| {
            let attention = self.attention(chat_id);
            ChatListItem {
                chat: chat.clone(),
                running: attention != ChatAttention::Idle,
                attention,
                detail: self.detail(chat, attention),
            }
        })
    }

    /// What the chat needs: an open ask, else whether a turn is running.
    fn attention(&self, chat_id: ChatId) -> ChatAttention {
        match self.asks.get(&chat_id) {
            Some(_) if !self.running(chat_id) => working_if(false),
            Some(DemoAsk::Approval { .. }) => ChatAttention::NeedsApproval,
            Some(DemoAsk::Question(_)) => ChatAttention::NeedsInput,
            None => working_if(self.running(chat_id)),
        }
    }

    /// The newest prompt turn of the chat.
    fn latest_turn(&self, chat_id: ChatId) -> Option<&ChatTurn> {
        self.turns
            .iter()
            .filter(|t| t.chat_id == chat_id && t.kind == ot_client::domain::ChatTurnKind::Prompt)
            .max_by_key(|t| t.seq)
    }

    /// The row detail the daemon derives: the latest turn's end, the line about what the agent is
    /// doing or asking, and where the chat works.
    fn detail(&self, chat: &Chat, attention: ChatAttention) -> ChatRowDetail {
        let latest = self.latest_turn(chat.id);
        let activity = match (attention, self.asks.get(&chat.id)) {
            (ChatAttention::NeedsApproval, Some(DemoAsk::Approval { tool, input })) => {
                Some(ChatActivity::approval(tool, input, None, None))
            }
            (ChatAttention::NeedsInput, Some(DemoAsk::Question(question))) => {
                Some(ChatActivity::question(question))
            }
            (ChatAttention::Working, _) => self
                .events
                .iter()
                .rev()
                .find(|e| e.chat_id == chat.id && e.kind == "toolCall")
                .and_then(|e| {
                    Some(ChatActivity::tool(
                        e.payload.get("name")?.as_str()?,
                        e.payload.get("input")?,
                    ))
                }),
            (ChatAttention::Idle, _) => latest.and_then(|turn| {
                let text = self
                    .events
                    .iter()
                    .rev()
                    .filter(|e| e.turn_id == Some(turn.id))
                    .find_map(|e| match e.kind.as_str() {
                        "text" => e.payload.get("text")?.as_str().map(str::to_owned),
                        "finished" => e
                            .payload
                            .pointer("/outcome/message")?
                            .as_str()
                            .map(str::to_owned),
                        _ => None,
                    })
                    .or_else(|| turn.outcome.clone());
                ChatActivity::outcome(Some(turn.status), text.as_deref())
            }),
            _ => None,
        };
        let place = chat
            .targets
            .first()
            .and_then(|id| self.checkouts.iter().find(|c| c.id == *id))
            .map(|checkout| ChatPlace {
                project: self.repository_names.get(&checkout.repository_id).cloned(),
                project_id: None,
                branch: checkout.branch.clone(),
            });
        ChatRowDetail {
            latest_turn: latest.map(|turn| turn.status),
            activity,
            place,
            unreviewed_files: self.unreviewed_files(chat),
            running_below: self.running_below(chat.id),
        }
    }

    /// How many chats below `chat_id` (up to 32 levels) have a turn in flight.
    fn running_below(&self, chat_id: ChatId) -> u32 {
        let mut seen = vec![chat_id];
        let mut next = vec![chat_id];
        let mut count = 0;
        for _ in 0..32 {
            let children: Vec<ChatId> = self
                .chats
                .iter()
                .filter(|c| c.parent_chat_id.is_some_and(|p| next.contains(&p)))
                .map(|c| c.id)
                .filter(|id| !seen.contains(id))
                .collect();
            if children.is_empty() {
                break;
            }
            count += children.iter().filter(|id| self.running(**id)).count();
            seen.extend(&children);
            next = children;
        }
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// The derived state of a chat that is not archived, as `chat_states` derives it.
    fn derived_state(&self, chat: &Chat) -> ChatStateKind {
        match self.attention(chat.id) {
            ChatAttention::NeedsApproval | ChatAttention::NeedsInput => ChatStateKind::NeedsYou,
            ChatAttention::Working => ChatStateKind::Working,
            ChatAttention::Idle => {
                let failed = self.latest_turn(chat.id).is_some_and(|turn| {
                    matches!(turn.status, TurnStatus::Failed | TurnStatus::Interrupted)
                });
                let finished = self.latest_turn(chat.id).is_some_and(|turn| {
                    matches!(turn.status, TurnStatus::Completed | TurnStatus::Cancelled)
                });
                if self.running_below(chat.id) > 0 {
                    ChatStateKind::Working
                } else if chat.unread && failed {
                    ChatStateKind::NeedsYou
                } else if finished && chat.settled_at.is_none() && self.unreviewed_files(chat) > 0 {
                    ChatStateKind::ToReview
                } else {
                    ChatStateKind::Idle
                }
            }
        }
    }

    /// Always allow what `tool` called with `input` asks, as the daemon forms the rule. A request
    /// no safe rule covers adds none, and a rule that exists is kept as it is.
    fn add_rule(&mut self, chat_id: ChatId, tool: &str, input: &Value) {
        if let Some(spec) = RuleSpec::for_request(tool, input, None) {
            self.add_spec(chat_id, spec);
        }
    }

    /// The checkouts the chat works in, each with its repository.
    fn thread_checkouts(&self, chat_id: ChatId) -> Vec<ThreadCheckout> {
        let Some(chat) = self.chats.iter().find(|chat| chat.id == chat_id) else {
            return Vec::new();
        };
        chat.targets
            .iter()
            .filter_map(|id| self.checkouts.iter().find(|c| c.id == *id))
            .map(|c| ThreadCheckout {
                repository_id: c.repository_id,
                path: c.path.clone(),
            })
            .collect()
    }

    fn add_spec(&mut self, chat_id: ChatId, spec: RuleSpec) {
        let rules = self.rules.entry(chat_id).or_default();
        if rules.iter().any(|rule| rule.spec == spec) {
            return;
        }
        rules.push(ChatRule {
            id: ChatRuleId::new_v7(),
            chat_id,
            spec,
            created_at: UnixMillis::now(),
        });
    }

    fn publish_chat(&mut self, chat_id: ChatId) {
        if let Some(item) = self.item(chat_id) {
            self.list_watchers.retain(|w| w.send(item.clone()).is_ok());
        }
    }

    fn append(
        &mut self,
        chat_id: ChatId,
        turn_id: Option<ChatTurnId>,
        kind: &str,
        payload: Value,
    ) -> ChatEvent {
        self.next_event += 1;
        let event = ChatEvent {
            id: self.next_event,
            chat_id,
            turn_id,
            kind: kind.to_owned(),
            payload,
            at: UnixMillis::now(),
        };
        self.events.push(event.clone());
        let item = ChatStreamEvent::Event {
            event: event.clone(),
        };
        self.chat_watchers
            .retain(|(id, w)| *id != chat_id || w.send(item.clone()).is_ok());
        event
    }

    fn set_goal(&mut self, chat_id: ChatId, goal: Option<ChatGoal>) {
        self.append(chat_id, None, "goalChanged", json!({ "goal": goal }));
        match goal {
            Some(goal) => self.goals.insert(chat_id, goal),
            None => self.goals.remove(&chat_id),
        };
    }

    fn delta(&mut self, chat_id: ChatId, turn_id: ChatTurnId, text: &str) {
        self.live_text.entry(turn_id).or_default().push_str(text);
        let item = ChatStreamEvent::Delta {
            chat_id,
            turn_id,
            text: text.to_owned(),
        };
        self.chat_watchers
            .retain(|(id, w)| *id != chat_id || w.send(item.clone()).is_ok());
    }

    /// Store the turn's new state and tell followers.
    fn update_turn(&mut self, turn: &ChatTurn) {
        if let Some(slot) = self.turns.iter_mut().find(|t| t.id == turn.id) {
            *slot = turn.clone();
        }
        self.append(
            turn.chat_id,
            Some(turn.id),
            "turnUpdated",
            json!({ "turn": turn }),
        );
    }

    fn turn_mut(&mut self, turn_id: ChatTurnId) -> Option<&mut ChatTurn> {
        self.turns.iter_mut().find(|t| t.id == turn_id)
    }

    fn agent(&mut self, chat_id: ChatId, turn_id: ChatTurnId, kind: &str, mut payload: Value) {
        if let Value::Object(map) = &mut payload {
            map.insert("kind".to_owned(), Value::String(kind.to_owned()));
        }
        self.append(chat_id, Some(turn_id), kind, payload);
    }
}

/// The demo agent never asks, so a running demo chat is only ever working.
const fn working_if(running: bool) -> ChatAttention {
    if running {
        ChatAttention::Working
    } else {
        ChatAttention::Idle
    }
}

/// The demo repositories the chat composer's checkouts belong to: the ids `seed_projects` uses
/// for apex, openthrottle and the archived docs-site (so its checkout lands in "Other").
fn demo_repository_id(repo: u128) -> RepositoryId {
    RepositoryId::from(super::id(5_000 + repo))
}

fn checkout(n: u128, repo: u128, kind: CheckoutKind, name: &str, branch: &str) -> Checkout {
    let folder = match kind {
        CheckoutKind::Primary | CheckoutKind::Clone => format!("/Users/demo/Development/{name}"),
        CheckoutKind::Worktree => {
            let parent = match repo {
                1 => "apex",
                2 => "openthrottle",
                _ => "docs-site",
            };
            format!("/Users/demo/.openthrottle/worktrees/{parent}/{name}")
        }
    };
    Checkout {
        id: CheckoutId::from(id(100 + n)),
        repository_id: demo_repository_id(repo),
        kind,
        path: folder,
        branch: Some(branch.to_owned()),
        display_name: name.to_owned(),
        foreign_skill_injection_enabled: false,
        managed: false,
        busy: false,
        missing_since: None,
        created_at: UnixMillis(0),
        updated_at: UnixMillis(0),
    }
}

/// A second and third driver for the demo's driver picker.
fn other_capabilities(id: &str, name: &str, models: &[(&str, &str)]) -> DriverCapabilities {
    DriverCapabilities {
        id: id.to_owned(),
        name: name.to_owned(),
        models: models
            .iter()
            .enumerate()
            .map(|(at, (id, name))| ModelOption {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                is_default: at == 0,
                context_window: None,
                removed: false,
            })
            .collect(),
        efforts: ["low", "medium", "high"].map(str::to_owned).to_vec(),
        default_effort: "medium".to_owned(),
        access_modes: ChatAccess::ALL.to_vec(),
        max_targets: 4,
        target_required: true,
        fork: false,
        permission_prompts: false,
        steer: false,
        native_compact: false,
        // The demo's Antigravity widens an allowed command (`allowed_command_forms_now`), as its
        // native rules would, so the automation editor's note has data (the real one asks the app).
        allowed_commands: id == "antigravity",
        hide_skills: false,
        no_tools: false,
        // Like the real drivers: Codex takes MCP servers, the others not yet.
        mcp: id == "codex",
        images: false,
        native_subagents: false,
    }
}

fn capabilities() -> DriverCapabilities {
    DriverCapabilities {
        id: "claude".to_owned(),
        name: "Claude Code".to_owned(),
        models: vec![
            ModelOption {
                id: "opus".to_owned(),
                name: "Opus".to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            },
            ModelOption {
                id: "sonnet".to_owned(),
                name: "Sonnet".to_owned(),
                is_default: false,
                context_window: None,
                removed: false,
            },
            ModelOption {
                id: "haiku".to_owned(),
                name: "Haiku".to_owned(),
                is_default: false,
                context_window: None,
                removed: false,
            },
        ],
        efforts: ["low", "medium", "high", "xhigh", "max"]
            .map(str::to_owned)
            .to_vec(),
        default_effort: "medium".to_owned(),
        access_modes: ChatAccess::ALL.to_vec(),
        max_targets: 3,
        target_required: true,
        fork: true,
        permission_prompts: false,
        steer: false,
        native_compact: true,
        allowed_commands: true,
        hide_skills: false,
        no_tools: false,
        mcp: true,
        images: true,
        native_subagents: false,
    }
}

const FIX_REPLY: &str = "The flake was a race in the poll chain: `generation` was bumped **after** the \
effect was returned, so a slow poll could land on the next chain.\n\n\
I changed two things:\n\n- bump the generation before returning the effect\n- ignore polls whose generation is stale\n\n\
```rust\nself.generation += 1;\nreturn vec![Effect::PollOutput { generation: self.generation, .. }];\n```\n\n\
`cargo nextest run -p ot-app-core` passes 50 times in a row now.";

impl MemoryDaemon {
    /// Make the tool call `call_id` show `app` (`chat.app.resolve`), for tests of MCP Apps.
    pub fn set_chat_app(&self, call_id: &str, app: ot_client::ChatAppResource) {
        self.state().chat.apps.insert(call_id.to_owned(), app);
    }

    pub(super) fn chat_app(&self, call_id: &str) -> Option<ot_client::ChatAppResource> {
        self.state().chat.apps.get(call_id).cloned()
    }

    pub(super) fn seed_chats(&self) {
        self.seed_chats_at(UnixMillis::now().0);
    }

    /// The demo chats, aged relative to `now` (Unix milliseconds).
    pub(super) fn seed_chats_at(&self, now: i64) {
        let (min, hour, day) = (60_000, 3_600_000, 86_400_000);
        let mut state = self.state();
        // `seed_projects` lists the repositories; make sure they exist when it did not run.
        for (n, name, remote, archived) in [
            (1, "apex", "https://github.com/OpenThrottle/apex", false),
            (
                2,
                "openthrottle",
                "https://github.com/OpenThrottle/openthrottle",
                false,
            ),
            (
                3,
                "docs-site",
                "https://github.com/OpenThrottle/docs-site",
                true,
            ),
        ] {
            let repository_id = demo_repository_id(n);
            if !state.repositories.iter().any(|r| r.id == repository_id) {
                state.repositories.push(Repository {
                    id: repository_id,
                    name: name.to_owned(),
                    remote_url: Some(remote.to_owned()),
                    default_branch: Some("main".to_owned()),
                    created_at: UnixMillis(now),
                    updated_at: UnixMillis(now),
                    archived_at: archived.then_some(UnixMillis(now)),
                });
            }
        }
        let names: HashMap<RepositoryId, String> = state
            .repositories
            .iter()
            .map(|r| (r.id, r.name.clone()))
            .collect();
        let chat = &mut state.chat;
        chat.repository_names = names;
        chat.checkouts = vec![
            checkout(1, 1, CheckoutKind::Primary, "apex", "main"),
            checkout(2, 1, CheckoutKind::Worktree, "apex-chat", "feat/chat"),
            checkout(3, 2, CheckoutKind::Primary, "openthrottle-web", "main"),
            checkout(4, 1, CheckoutKind::Worktree, "apex-loop", "feat/loop"),
            // The same display name in two repositories, told apart by the path.
            checkout(5, 1, CheckoutKind::Worktree, "feature", "feat/palette"),
            checkout(6, 2, CheckoutKind::Worktree, "feature", "feat/billing"),
            // docs-site is archived, so this one falls into the picker's "Other" group.
            checkout(7, 3, CheckoutKind::Primary, "docs-site", "main"),
            // A second, independent clone of apex: a target, never branched from.
            checkout(8, 1, CheckoutKind::Clone, "apex-scratch", "spike/notes"),
        ];
        let apex = chat.checkouts[0].id;
        let worktree = chat.checkouts[1].id;
        let mut n = 0_u128;
        let mut new_chat = |chat: &mut ChatState,
                            title: &str,
                            pinned: bool,
                            age: i64,
                            targets: Vec<CheckoutId>| {
            n += 1;
            let record = Chat {
                id: ChatId::from(id(1000 + n)),
                title: title.to_owned(),
                title_set_by_user: pinned,
                pinned,
                pin_order: None,
                driver: "claude".to_owned(),
                model: Some("opus".to_owned()),
                effort: Some("medium".to_owned()),
                access: ChatAccess::Supervised,
                targets,
                resume_session_id: None,
                automation_id: None,
                deleted_at: None,
                archived_at: None,
                settled_at: None,
                settled_by: None,
                snoozed_at: None,
                snoozed_until: None,
                woke_at: None,
                resume_at: None,
                auto_settle: true,
                browser: false,
                browser_profile_id: None,
                devices: false,
                unread: false,
                forked_from_chat_id: None,
                parent_chat_id: None,
                command_run_id: None,
                native_subagent: false,
                imported: None,
                plan_id: None,
                pull_requests: Vec::new(),
                pending_repository_ids: Vec::new(),
                thread_folder: None,
                group_id: None,
                created_at: UnixMillis(demo_stamp(now, age)),
                updated_at: UnixMillis(demo_stamp(now, age)),
            };
            chat.chats.push(record.clone());
            record
        };
        let mut turn_n = 0_u128;
        let mut new_turn = |chat: &mut ChatState,
                            record: &Chat,
                            seq: i64,
                            prompt: &str,
                            status: TurnStatus,
                            age: i64,
                            waiting: bool| {
            turn_n += 1;
            let turn = ChatTurn {
                kind: Default::default(),
                subject: None,
                id: ChatTurnId::from(id(5000 + turn_n)),
                chat_id: record.id,
                seq,
                prompt: prompt.to_owned(),
                model: record.model.clone(),
                effort: record.effort.clone(),
                access: record.access,
                targets: record.targets.clone(),
                status,
                job_id: (!waiting).then(|| JobId::from(id(9000 + turn_n))),
                outcome: None,
                cost_usd: None,
                created_at: UnixMillis(demo_stamp(now, age)),
                started_at: (!waiting).then_some(UnixMillis(demo_stamp(now, age))),
                finished_at: status
                    .is_settled()
                    .then_some(UnixMillis((demo_stamp(now, age) + min).min(now))),
                cancel_requested_at: None,
                agent_account: (!waiting).then(super::demo_account),
                attachments: Vec::new(),
                app_sent: false,
                goal_step: None,
                steering: false,
            };
            chat.turns.push(turn.clone());
            turn
        };
        let finished = |chat: &mut ChatState, turn: &ChatTurn, cost: f64, steps: u32| {
            if let Some(slot) = chat.turn_mut(turn.id) {
                slot.cost_usd = Some(cost);
            }
            chat.agent(
                turn.chat_id,
                turn.id,
                "finished",
                json!({"outcome": {"status": "success"}, "costUsd": cost, "turns": steps}),
            );
        };

        // Pinned, older.
        let plan = new_chat(
            chat,
            "Plan the offline cache for iOS",
            true,
            30 * hour,
            vec![apex],
        );
        // Two earlier turns, so the chat's total cost is more than its last turn's.
        for (seq, prompt, cost) in [
            (1, "What does the phone need to show with no network?", 0.12),
            (2, "Which of that can be cached cheaply?", 0.15),
        ] {
            let earlier = new_turn(
                chat,
                &plan,
                seq,
                prompt,
                TurnStatus::Completed,
                31 * hour - seq * min,
                false,
            );
            chat.agent(plan.id, earlier.id, "text", json!({"text": "Noted."}));
            finished(chat, &earlier, cost, 1);
        }
        chat.usage.insert(
            plan.id,
            (
                TokenUsage {
                    input: 12,
                    output: 1_800,
                    cache_read: 300_000,
                    cache_creation: 65_900,
                },
                1_000_000,
            ),
        );
        let t = new_turn(
            chat,
            &plan,
            3,
            "Sketch how the phone keeps a read-only cache of chats.",
            TurnStatus::Completed,
            30 * hour,
            false,
        );
        chat.agent(plan.id, t.id, "text", json!({"text": "Keep it **read-only**:\n\n1. The chat list's first page\n2. Each opened conversation's newest turns\n\nWrites are disabled offline, as in ADR-16."}));
        finished(chat, &t, 0.04, 1);

        // Today, with thinking and tool calls.
        let fix = new_chat(
            chat,
            "Fix the flaky run screen test",
            false,
            2 * hour,
            vec![worktree],
        );
        // It edited files nobody has looked at: the demo's To review thread.
        chat.reviewable.insert(fix.id);
        // Two commands the user chose to always allow in it, for the properties column.
        for command in [
            "cargo check --workspace",
            "cargo nextest run -p ot-app-core",
        ] {
            chat.add_rule(fix.id, "Bash", &json!({ "command": command }));
        }
        let t = new_turn(
            chat,
            &fix,
            1,
            "The run screen poll test fails about one run in twenty. Find out why and fix it.",
            TurnStatus::Completed,
            2 * hour,
            false,
        );
        let fix_from = chat.events.len();
        chat.agent(
            fix.id,
            t.id,
            "sessionStarted",
            json!({"sessionId": "demo-session", "model": "opus"}),
        );
        chat.agent(fix.id, t.id, "thinking", json!({"text": "A one-in-twenty failure smells like a race between the poll chain and a refresh. I should read the run screen first, then look at how the generation is bumped."}));
        chat.agent(fix.id, t.id, "toolCall", json!({"id": "tc1", "name": "Read", "input": {"file_path": "crates/app-core/src/run_screen.rs"}}));
        chat.agent(fix.id, t.id, "toolResult", json!({"id": "tc1", "output": "pub struct RunScreen {\n    generation: u64,\n    ...\n}", "isError": false}));
        chat.agent(fix.id, t.id, "toolCall", json!({"id": "tc2", "name": "Grep", "input": {"pattern": "generation", "path": "crates/app-core/src"}}));
        chat.agent(fix.id, t.id, "toolResult", json!({"id": "tc2", "output": "run_screen.rs:212: self.generation += 1;\nrun_screen.rs:240: if generation != self.generation {", "isError": false}));
        chat.agent(fix.id, t.id, "toolCall", json!({"id": "tc3", "name": "Edit", "input": {"file_path": "crates/app-core/src/run_screen.rs", "old_string": "..", "new_string": ".."}}));
        chat.agent(
            fix.id,
            t.id,
            "toolResult",
            json!({"id": "tc3", "output": "The file has been updated.", "isError": false}),
        );
        chat.agent(fix.id, t.id, "toolCall", json!({"id": "tc4", "name": "Bash", "input": {"command": "cargo nextest run -p ot-app-core", "description": "Run the tests"}}));
        chat.agent(fix.id, t.id, "permissionDenied", json!({"tool": "Bash", "message": "Running commands needs approval in supervised mode"}));
        chat.agent(fix.id, t.id, "toolResult", json!({"id": "tc4", "output": "Permission to run this command was denied", "isError": true}));
        chat.agent(fix.id, t.id, "text", json!({"text": FIX_REPLY}));
        // Every activity-group case follows in the same turn: thinking alone, an exploration,
        // work that fails and is fixed, a resolved question and permission request, and a
        // failure nothing fixed. Events carry times so the groups carry durations: the events
        // above are spread over the turn's first seconds, and these continue from there.
        let mut at = now - 2 * hour;
        for event in &mut chat.events[fix_from..] {
            at += 1_500;
            event.at = UnixMillis(at);
        }
        let mut step = |chat: &mut ChatState, ms: i64, kind: &str, payload: Value| {
            at += ms;
            chat.agent(fix.id, t.id, kind, payload);
            if let Some(event) = chat.events.last_mut() {
                event.at = UnixMillis(at);
            }
        };
        // Thinking alone.
        step(
            chat,
            1_000,
            "thinking",
            json!({"text": "Let me see how the transcript groups things today.\nI will start with the conversation model."}),
        );
        step(
            chat,
            4_000,
            "text",
            json!({"text": "I will start by reading how the thread is built."}),
        );
        // An exploration: only reads and searches.
        step(
            chat,
            1_000,
            "thinking",
            json!({"text": "The grouping probably lives in the conversation screen."}),
        );
        step(
            chat,
            2_000,
            "toolCall",
            json!({"id": "g1", "name": "Read", "input": {"file_path": "crates/app-core/src/conversation.rs"}}),
        );
        step(
            chat,
            1_500,
            "toolResult",
            json!({"id": "g1", "output": "pub enum TurnItemView {\n    ...\n}", "isError": false}),
        );
        step(
            chat,
            1_000,
            "toolCall",
            json!({"id": "g2", "name": "Grep", "input": {"pattern": "TurnItemView", "path": "crates"}}),
        );
        step(
            chat,
            800,
            "toolResult",
            json!({"id": "g2", "output": "conversation.rs:385\nchat.rs:373\nChatScreen.swift:378", "isError": false}),
        );
        step(
            chat,
            1_000,
            "text",
            json!({"text": "Thinking and tool calls render one by one. I will fold each stretch into a summary."}),
        );
        // Work that fails and is then fixed.
        step(
            chat,
            1_000,
            "toolCall",
            json!({"id": "g3", "name": "Edit", "input": {"file_path": "crates/app-core/src/conversation.rs", "old_string": "Thinking {\n    text: String,\n}", "new_string": "Activity {\n    group: ActivityGroupView,\n}\n"}}),
        );
        step(
            chat,
            600,
            "toolResult",
            json!({"id": "g3", "output": "The file has been updated.", "isError": false}),
        );
        step(
            chat,
            500,
            "toolCall",
            json!({"id": "g4", "name": "Bash", "input": {"command": "cargo nextest run -p ot-app-core", "description": "Run the tests"}}),
        );
        step(
            chat,
            14_000,
            "toolResult",
            json!({"id": "g4", "output": "error[E0599]: no variant named `Tools`\n3 failed", "isError": true}),
        );
        step(
            chat,
            2_000,
            "toolCall",
            json!({"id": "g5", "name": "Edit", "input": {"file_path": "crates/app-core/tests/chat.rs", "old_string": "Tools { calls, .. }", "new_string": "Activity { group }"}}),
        );
        step(
            chat,
            400,
            "toolResult",
            json!({"id": "g5", "output": "The file has been updated.", "isError": false}),
        );
        step(
            chat,
            500,
            "toolCall",
            json!({"id": "g6", "name": "Bash", "input": {"command": "cargo nextest run -p ot-app-core", "description": "Run the tests"}}),
        );
        step(
            chat,
            21_000,
            "toolResult",
            json!({"id": "g6", "output": "Summary: 1160 tests run: 1160 passed", "isError": false}),
        );
        // A question and a permission request, both answered.
        step(
            chat,
            1_000,
            "questionAsked",
            json!({"requestId": "gq", "questions": [{"question": "Should failed steps open their group on their own?", "header": "Failures", "multiSelect": false, "options": [{"label": "No, only flag it"}, {"label": "Yes, open it"}]}]}),
        );
        step(
            chat,
            9_000,
            "questionAnswered",
            json!({"requestId": "gq", "answers": {"Should failed steps open their group on their own?": "No, only flag it"}, "by": "user"}),
        );
        step(
            chat,
            1_000,
            "permissionRequested",
            json!({"requestId": "gp", "tool": "Bash", "input": {"command": "cargo xtask check-spacing"}, "description": "Check the spacing tokens"}),
        );
        step(
            chat,
            6_000,
            "permissionResolved",
            json!({"requestId": "gp", "decision": {"behavior": "allow"}, "by": "user"}),
        );
        // A failure nothing fixed.
        step(
            chat,
            1_000,
            "toolCall",
            json!({"id": "g7", "name": "Bash", "input": {"command": "cargo xtask check-spacing", "description": "Check the spacing"}}),
        );
        step(
            chat,
            5_000,
            "toolResult",
            json!({"id": "g7", "output": "crates/ui/src/chat.rs:380 uses a raw gap", "isError": true}),
        );
        step(
            chat,
            1_000,
            "text",
            json!({"text": "The summary now folds each stretch of work. The spacing check still flags one raw gap in the placeholder."}),
        );
        finished(chat, &t, 0.18, 6);

        // Running now, with a queued follow-up.
        let running = new_chat(
            chat,
            "Why does keyset paging need a tie-break?",
            false,
            20 * min,
            vec![apex],
        );
        let t = new_turn(
            chat,
            &running,
            1,
            "Why does keyset paging need a tie-break on the id?",
            TurnStatus::Running,
            20 * min,
            false,
        );
        chat.agent(
            running.id,
            t.id,
            "sessionStarted",
            json!({"sessionId": "demo-live", "model": "opus"}),
        );
        chat.agent(running.id, t.id, "thinking", json!({"text": "Two rows can share an updated_at to the millisecond, so the cursor needs a second key."}));
        for (call, name, input) in [
            (
                "live-a",
                "Read",
                json!({"file_path": "crates/api/src/page.rs"}),
            ),
            (
                "live-b",
                "Grep",
                json!({"pattern": "Cursor", "path": "crates"}),
            ),
            (
                "live-c",
                "Read",
                json!({"file_path": "crates/store/src/chat.rs"}),
            ),
        ] {
            chat.agent(
                running.id,
                t.id,
                "toolCall",
                json!({"id": call, "name": name, "input": input}),
            );
            chat.agent(
                running.id,
                t.id,
                "toolResult",
                json!({"id": call, "output": "ok", "isError": false}),
            );
        }
        chat.agent(running.id, t.id, "toolCall", json!({"id": "live1", "name": "Bash", "input": {"command": "cargo nextest run -p ot-api", "description": "Run the API tests"}}));
        // The call started two minutes ago and is still running.
        if let Some(call) = chat.events.last_mut() {
            call.at = UnixMillis(now - 2 * min);
        }
        chat.usage.insert(
            running.id,
            (
                TokenUsage {
                    input: 8,
                    output: 640,
                    cache_read: 41_200,
                    cache_creation: 3_100,
                },
                1_000_000,
            ),
        );
        chat.live_text
            .insert(t.id, "Paging by `updated_at` alone ".to_owned());
        chat.pending_live.insert(t.id);
        new_turn(
            chat,
            &running,
            2,
            "And what happens when a chat is pinned mid-scroll?",
            TurnStatus::Queued,
            10 * min,
            true,
        );

        // Previous 7 days and older.
        let notes = new_chat(chat, "Draft the release notes", false, 3 * day, vec![apex]);
        // The chat of the demo plan "App screens on macOS and iOS": its Chats row carries the plan's title.
        if let Some(record) = chat.chats.iter_mut().find(|c| c.id == notes.id) {
            record.plan_id = Some(PlanId::from(Uuid::from_u128(
                0x0000_0000_0000_7000_8000_0000_0000_0002,
            )));
        }
        let t = new_turn(
            chat,
            &notes,
            1,
            "Draft release notes for the chat feature.",
            TurnStatus::Completed,
            3 * day,
            false,
        );
        chat.agent(notes.id, t.id, "text", json!({"text": "## Chat\n\n- Talk to an agent from the sidebar\n- Pick model, effort, access and folders per message"}));
        finished(chat, &t, 0.02, 1);
        let spike = new_chat(
            chat,
            "Spike: sqlite-vec options",
            false,
            20 * day,
            vec![apex],
        );
        // Full access on a primary checkout, so the drawer shows its warning.
        if let Some(c) = chat.chats.iter_mut().find(|c| c.id == spike.id) {
            c.access = ChatAccess::FullAccess;
        }
        let spike = Chat {
            access: ChatAccess::FullAccess,
            ..spike
        };
        let t = new_turn(
            chat,
            &spike,
            1,
            "Compare sqlite-vec with a flat scan for 100k vectors.",
            TurnStatus::Completed,
            20 * day,
            false,
        );
        chat.agent(spike.id, t.id, "text", json!({"text": "A flat scan is fine up to ~100k vectors on a laptop; `sqlite-vec` wins beyond that."}));
        finished(chat, &t, 0.06, 2);
        let broken = new_chat(chat, "Rename the crates?", false, 45 * day, vec![apex]);
        let t = new_turn(
            chat,
            &broken,
            1,
            "Should the crates drop the ot- prefix?",
            TurnStatus::Failed,
            45 * day,
            false,
        );
        chat.agent(broken.id, t.id, "finished", json!({"outcome": {"status": "error", "message": "The agent CLI exited with status 1"}}));

        // One thread of each state that needs the user or is at work: waiting on a tool prompt,
        // waiting on a question, and a turn that failed while nobody looked.
        let approval = new_chat(
            chat,
            "Run the sqlx migrations on the scratch database",
            false,
            8 * min,
            vec![worktree],
        );
        let t = new_turn(
            chat,
            &approval,
            1,
            "Apply the new migration to the scratch database and check the schema.",
            TurnStatus::Running,
            8 * min,
            false,
        );
        chat.agent(approval.id, t.id, "toolCall", json!({"id": "ask-a", "name": "Bash", "input": {"command": "cargo xtask sqlx-prepare", "description": "Rebuild the offline query data"}}));
        chat.agent(approval.id, t.id, "permissionRequested", json!({"requestId": "ask-a", "tool": "Bash", "input": {"command": "cargo xtask sqlx-prepare"}, "description": "Rebuild the offline query data"}));
        chat.asks.insert(
            approval.id,
            DemoAsk::Approval {
                tool: "Bash".to_owned(),
                input: json!({"command": "cargo xtask sqlx-prepare"}),
            },
        );
        let question = new_chat(
            chat,
            "Which sign-in flow should the phone use?",
            false,
            14 * min,
            vec![apex],
        );
        let t = new_turn(
            chat,
            &question,
            1,
            "Plan the phone's sign-in. Ask me if anything is unclear.",
            TurnStatus::Running,
            14 * min,
            false,
        );
        chat.agent(
            question.id,
            t.id,
            "toolCall",
            json!({"id": "ask-q", "name": "Read", "input": {"file_path": "docs/remote-access.md"}}),
        );
        chat.agent(
            question.id,
            t.id,
            "questionAsked",
            json!({"requestId": "ask-q", "questions": [{"question": "Should the phone sign in with a device token or a pairing code?", "header": "Sign-in", "multiSelect": false, "options": [{"label": "Device token", "description": "Issued once from the Mac, kept in the keychain"}, {"label": "Pairing code", "description": "A six-digit code shown on the Mac each time"}]}]}),
        );
        chat.asks.insert(
            question.id,
            DemoAsk::Question(
                "Should the phone sign in with a device token or a pairing code?".to_owned(),
            ),
        );
        let failed = new_chat(
            chat,
            "Port the usage importer to the new transcript format",
            false,
            50 * min,
            vec![worktree],
        );
        let t = new_turn(
            chat,
            &failed,
            1,
            "Port the usage importer to the new transcript format.",
            TurnStatus::Failed,
            50 * min,
            false,
        );
        chat.agent(failed.id, t.id, "finished", json!({"outcome": {"status": "error", "message": "The agent CLI exited with status 1: the transcript folder moved"}}));
        if let Some(record) = chat.chats.iter_mut().find(|c| c.id == failed.id) {
            record.unread = true;
        }

        for k in 0..ARCHIVE_CHATS {
            let age = (50 + k as i64) * day;
            new_chat(
                chat,
                &format!("Scratch thread #{}", ARCHIVE_CHATS - k),
                false,
                age,
                vec![apex],
            );
        }
        // Three settled threads, one each by the user, by a merged PR and by going idle.
        let settled: Vec<(ChatId, ChatSettledBy)> = [
            ("Move the automation editor to tokens", ChatSettledBy::User),
            ("Ship the usage chart", ChatSettledBy::PrMerged),
            ("Spike: SQLite WAL on iOS", ChatSettledBy::Idle),
        ]
        .into_iter()
        .zip([3, 4, 12])
        .map(|((title, by), days)| {
            let record = new_chat(chat, title, false, days * day, vec![apex]);
            (record.id, by)
        })
        .collect();
        // Chats that ran have a session (so they can be forked); one finished while nobody
        // looked (unread); two are archived.
        let started: HashSet<ChatId> = chat
            .turns
            .iter()
            .filter(|t| t.job_id.is_some())
            .map(|t| t.chat_id)
            .collect();
        for record in &mut chat.chats {
            if started.contains(&record.id) {
                record.resume_session_id = Some(format!("demo-session-{}", record.id));
            }
        }
        for (record, (unread, archived)) in chat.chats.iter_mut().zip([
            (false, false),
            (true, false),
            (false, false),
            (false, false),
            (false, true),
            (false, true),
        ]) {
            record.unread = unread;
            record.archived_at = archived.then_some(UnixMillis(now - day));
        }
        for (offset, (id, by)) in settled.into_iter().enumerate() {
            if let Some(record) = chat.chats.iter_mut().find(|c| c.id == id) {
                record.settled_at = Some(UnixMillis(now - (offset as i64 + 1) * hour));
                record.settled_by = Some(by);
            }
        }
        // One thread was compacted after its first turn, so the demo shows a divider with a summary.
        let compacted = chat.chats.iter().find_map(|c| {
            let mut seqs: Vec<i64> = chat
                .turns
                .iter()
                .filter(|t| t.chat_id == c.id && t.status.is_settled())
                .map(|t| t.seq)
                .collect();
            seqs.sort_unstable();
            (c.resume_session_id.is_some() && seqs.len() >= 2).then(|| (c.clone(), seqs[0]))
        });
        if let Some((record, first)) = compacted {
            chat.sessions.insert(
                record.id,
                vec![
                    AgentSession {
                        chat_id: record.id,
                        seq: 1,
                        session_id: record.resume_session_id.clone(),
                        after_turn_seq: 0,
                        started_at: record.created_at,
                        ended_at: Some(record.created_at),
                        end_reason: Some(AgentSessionEnd::Compacted),
                        summary: None,
                        compact_turn_seq: None,
                        driver: record.driver.clone(),
                    },
                    AgentSession {
                        chat_id: record.id,
                        seq: 2,
                        session_id: record.resume_session_id.clone(),
                        after_turn_seq: first,
                        started_at: record.created_at,
                        ended_at: None,
                        end_reason: None,
                        summary: Some(
                            "The user asked for the failing build to be fixed. The agent found a \
                             missing feature flag in the workspace manifest, added it, and the \
                             build passed. Next: rerun the test suite."
                                .to_owned(),
                        ),
                        compact_turn_seq: None,
                        driver: record.driver.clone(),
                    },
                ],
            );
        }
        let ids: Vec<ChatId> = chat.chats.iter().map(|c| c.id).collect();
        // Seeds carry their last activity as `updated_at`; keep the sidebar consistent.
        for chat_id in ids {
            if let Some(newest) = chat
                .turns
                .iter()
                .filter(|t| t.chat_id == chat_id)
                .map(|t| t.created_at)
                .max()
                && let Some(c) = chat.chats.iter_mut().find(|c| c.id == chat_id)
            {
                c.updated_at = newest;
            }
        }
    }

    pub(super) fn chat_capabilities_now(&self) -> Vec<DriverCapabilities> {
        vec![
            capabilities(),
            other_capabilities(
                "codex",
                "Codex",
                &[
                    ("gpt-6-luna", "GPT-6-Luna"),
                    ("gpt-5.6-terra", "GPT-5.6-Terra"),
                ],
            ),
            other_capabilities(
                "antigravity",
                "Antigravity",
                &[
                    ("gemini-3-pro", "Gemini 3 Pro"),
                    ("gemini-3-flash", "Gemini 3 Flash"),
                ],
            ),
            other_capabilities(
                "local",
                "Local models",
                &super::DEMO_LOCAL_MODELS.map(|id| (id, id)),
            ),
        ]
    }

    /// The demo's agent CLIs: Claude and Codex are installed and signed in, Antigravity is not
    /// installed, so every state of the pickers and of settings has data.
    pub(super) fn agents_now(&self) -> Vec<AgentStatus> {
        let identity = |provider: &str, plan: &str| {
            AgentAccount::Identified(AgentAccountIdentity {
                provider: provider.to_owned(),
                external_account_id: "demo-org:you@example.com".to_owned(),
                credential_kind: CredentialKind::Subscription,
                email: Some("you@example.com".to_owned()),
                org_id: None,
                org_name: None,
                plan: Some(plan.to_owned()),
            })
        };
        vec![
            AgentStatus {
                id: "claude".to_owned(),
                name: "Claude Code".to_owned(),
                installed: true,
                path: Some("/usr/local/bin/claude".to_owned()),
                version: Some("2.1.0 (Claude Code)".to_owned()),
                login: LoginStatus::Authenticated,
                account: identity("claude", "max"),
                override_env: Some("OT_CLAUDE_BIN".to_owned()),
                install: None,
                unavailable: None,
                install_method: Some(ot_client::domain::AgentInstallMethod {
                    kind: ot_client::domain::AgentInstallKind::Native,
                    package: None,
                }),
                update_command: Some("claude update".to_owned()),
                latest_version: Some("2.1.9".to_owned()),
            },
            AgentStatus {
                id: "codex".to_owned(),
                name: "Codex".to_owned(),
                installed: true,
                path: Some("/opt/homebrew/bin/codex".to_owned()),
                version: Some("codex-cli 0.172.0".to_owned()),
                login: LoginStatus::Authenticated,
                account: identity("codex", "plus"),
                override_env: Some("OT_CODEX_BIN".to_owned()),
                install: None,
                unavailable: None,
                install_method: Some(ot_client::domain::AgentInstallMethod {
                    kind: ot_client::domain::AgentInstallKind::Unknown,
                    package: None,
                }),
                update_command: None,
                latest_version: None,
            },
            AgentStatus {
                id: "antigravity".to_owned(),
                name: "Antigravity".to_owned(),
                installed: false,
                path: None,
                version: None,
                login: LoginStatus::Unknown,
                account: AgentAccount::unattributed(UnattributedReason::ProbeFailed),
                override_env: Some("OT_AGY_BIN".to_owned()),
                install: Some(AgentInstall {
                    url: "https://antigravity.google/".to_owned(),
                    commands: vec!["curl -fsSL https://antigravity.google/cli | bash".to_owned()],
                }),
                unavailable: None,
                install_method: None,
                update_command: None,
                latest_version: None,
            },
            AgentStatus {
                id: "local".to_owned(),
                name: "Local models".to_owned(),
                installed: true,
                path: None,
                version: None,
                login: LoginStatus::Unknown,
                account: AgentAccount::unattributed(UnattributedReason::Unsupported),
                override_env: None,
                install: None,
                unavailable: self.local_models_unavailable(),
                install_method: None,
                update_command: None,
                latest_version: None,
            },
        ]
    }

    /// Why the demo's `local` driver cannot run: no endpoint is picked in settings.
    fn local_models_unavailable(&self) -> Option<String> {
        let state = self.state();
        match (&state.local_models.base_url, &state.local_models.error) {
            (_, Some(error)) => Some(error.clone()),
            (Some(_), None) => None,
            (None, None) => Some("no endpoint is set up: pick one in Settings".to_owned()),
        }
    }

    pub(super) fn checkouts_now(&self) -> Vec<Checkout> {
        self.state().chat.checkouts.clone()
    }

    /// How many chats the unfiltered Active tab holds (not archived, not deleted; settled included).
    pub(super) fn chat_default_count(&self) -> u32 {
        let count = self
            .state()
            .chat
            .chats
            .iter()
            .filter(|c| c.deleted_at.is_none() && c.archived_at.is_none())
            .count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Whether a chat works in a repository of `project`, by its checkouts.
    fn in_project(state: &super::State, chat: &Chat, project: ProjectId) -> bool {
        chat.targets.iter().any(|target| {
            state
                .chat
                .checkouts
                .iter()
                .find(|c| c.id == *target)
                .is_some_and(|c| {
                    state
                        .links
                        .iter()
                        .any(|(p, r)| *p == project && *r == c.repository_id)
                })
        })
    }

    /// What the text filter matches a chat by besides its title, as otd's `chat_find_terms`.
    fn find_fields(state: &super::State, chat: &Chat) -> ChatFindFields {
        let mut fields = ChatFindFields {
            pull_requests: chat.pull_requests.clone(),
            ..ChatFindFields::default()
        };
        for checkout in chat
            .targets
            .iter()
            .filter_map(|target| state.chat.checkouts.iter().find(|c| c.id == *target))
        {
            fields.branches.extend(checkout.branch.clone());
            for (project, _) in state
                .links
                .iter()
                .filter(|(_, repository)| *repository == checkout.repository_id)
            {
                if let Some(project) = state.projects.iter().find(|p| p.id == *project) {
                    fields.projects.push(project.name.clone());
                }
            }
        }
        fields
    }

    /// Whether a chat has a target that is a checkout of `repository`.
    fn in_repository(state: &super::State, chat: &Chat, repository: RepositoryId) -> bool {
        chat.targets.iter().any(|target| {
            state
                .chat
                .checkouts
                .iter()
                .any(|c| c.id == *target && c.repository_id == repository)
        })
    }

    /// Whether `chat` passes the title, project and repository filters (not the state one).
    fn passes(
        state: &super::State,
        chat: &Chat,
        title: Option<&str>,
        project: Option<ProjectId>,
        repository: Option<RepositoryId>,
    ) -> bool {
        title.is_none_or(|needle| Self::find_fields(state, chat).keeps(&chat.title, needle))
            && project.is_none_or(|project| Self::in_project(state, chat, project))
            && repository.is_none_or(|repository| Self::in_repository(state, chat, repository))
    }

    pub(super) fn chat_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        view: ChatListKind,
        filter: &ChatListFilter,
    ) -> Fallible<Page<ChatListItem>> {
        let sort = filter.sort;
        // The key a cursor holds, in the order's own shape.
        let after = after
            .map(|cursor| match sort {
                ChatSort::Title => {
                    cursor
                        .decode_chat_title::<ChatId>()
                        .map(|(pinned, title, id)| {
                            (
                                Reverse(pinned),
                                Column::Title(title.to_lowercase()),
                                Tie::Oldest(id),
                            )
                        })
                }
                ChatSort::Updated | ChatSort::Created => {
                    cursor.decode_chat::<ChatId>().map(|(pinned, at, id)| {
                        (
                            Reverse(pinned),
                            Column::Time(Reverse(at.0)),
                            Tie::Newest(Reverse(id)),
                        )
                    })
                }
            })
            .transpose()
            .map_err(invalid)?;
        let limit = chat_page_limit(limit) as usize;
        let title = filter
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);
        let state = self.state();
        let mut chats: Vec<&Chat> = state
            .chat
            .chats
            .iter()
            .filter(|c| in_view(c, view))
            .filter(|c| {
                Self::passes(
                    &state,
                    c,
                    title.as_deref(),
                    filter.project_id,
                    filter.repository_id,
                )
            })
            .filter(|c| {
                filter.state.is_none_or(|wanted| {
                    // Settled chats are idle.
                    let derived = if c.settled_at.is_some() {
                        ChatStateKind::Idle
                    } else {
                        state.chat.derived_state(c)
                    };
                    derived == wanted
                })
            })
            .filter(|c| {
                after
                    .as_ref()
                    .is_none_or(|after| sort_key(c, view, sort) > *after)
            })
            .collect();
        chats.sort_by_key(|c| sort_key(c, view, sort));
        let next = (chats.len() > limit).then(|| chats[limit - 1]).map(|c| {
            let pinned = c.pinned && view == ChatListKind::Active;
            match sort {
                ChatSort::Title => Cursor::for_chat_title(pinned, &c.title, c.id),
                ChatSort::Created => Cursor::for_chat(pinned, c.created_at, c.id),
                ChatSort::Updated => Cursor::for_chat(pinned, updated_key(c, view), c.id),
            }
        });
        chats.truncate(limit);
        let items = chats
            .into_iter()
            .filter_map(|c| state.chat.item(c.id))
            .collect();
        Ok(Page { items, next })
    }

    /// The per-tab counts under a title, project and repository filter.
    pub(super) fn chat_counts_now(
        &self,
        title: Option<&str>,
        project: Option<ProjectId>,
        repository: Option<RepositoryId>,
    ) -> ChatCounts {
        let title = title
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);
        let state = self.state();
        let mut counts = ChatCounts::default();
        for chat in state
            .chat
            .chats
            .iter()
            .filter(|c| c.deleted_at.is_none())
            .filter(|c| Self::passes(&state, c, title.as_deref(), project, repository))
        {
            if chat.archived_at.is_some() {
                counts.archived += 1;
                continue;
            }
            counts.active += 1;
            counts.snoozed += u32::from(chat.snoozed_at.is_some());
            match state.chat.derived_state(chat) {
                ChatStateKind::NeedsYou => counts.needs_you += 1,
                ChatStateKind::Working => counts.working += 1,
                ChatStateKind::ToReview => counts.to_review += 1,
                ChatStateKind::Idle => counts.idle += 1,
            }
        }
        counts
    }

    /// The drawer's data for a chat, read from what the demo holds: its targets, the settings of
    /// its row, the cost of its turns and what is queued or running. It is not pushed to followers.
    pub(super) fn chat_session_now(&self, chat_id: ChatId) -> Fallible<ChatSession> {
        let state = self.state();
        let chat_state = &state.chat;
        let chat = chat_state
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
        let caps = capabilities();
        let model = chat
            .model
            .as_ref()
            .and_then(|id| caps.models.iter().find(|m| m.id == *id));
        let targets: Vec<SessionTarget> = chat
            .targets
            .iter()
            .enumerate()
            .filter_map(|(at, id)| {
                let checkout = chat_state.checkouts.iter().find(|c| c.id == *id)?;
                Some(SessionTarget {
                    checkout_id: checkout.id,
                    display_name: checkout.display_name.clone(),
                    kind: checkout.kind,
                    path: checkout.path.clone(),
                    branch: checkout.branch.clone(),
                    is_working_directory: at == 0,
                })
            })
            .collect();
        let full_access_on_primary = chat.access == ChatAccess::FullAccess
            && targets.iter().any(|t| t.kind == CheckoutKind::Primary);
        let turns: Vec<&ChatTurn> = chat_state
            .turns
            .iter()
            .filter(|t| t.chat_id == chat_id)
            .collect();
        let costs: Vec<f64> = turns.iter().filter_map(|t| t.cost_usd).collect();
        let started = turns.iter().find(|t| ChatState::is_open(t));
        // The running turn, else the newest one that was started.
        let shown = started.or_else(|| turns.iter().rev().find(|t| t.job_id.is_some()));
        let (mut calls, mut returned) = (Vec::new(), HashSet::new());
        for event in chat_state
            .events
            .iter()
            .filter(|e| shown.is_some_and(|t| e.turn_id == Some(t.id)))
        {
            let call_id = event.payload.get("id").and_then(Value::as_str);
            match (event.kind.as_str(), call_id) {
                ("toolCall", Some(call_id)) => {
                    let name = event.payload.get("name").and_then(Value::as_str);
                    calls.push(SessionToolCall {
                        id: call_id.to_owned(),
                        name: name.unwrap_or("tool").to_owned(),
                        started_at: event.at,
                    });
                }
                ("toolResult", Some(call_id)) => {
                    returned.insert(call_id.to_owned());
                }
                _ => {}
            }
        }
        let in_flight: Vec<SessionToolCall> = if started.is_some() {
            calls
                .into_iter()
                .filter(|c| !returned.contains(&c.id))
                .collect()
        } else {
            Vec::new()
        };
        let usage = chat_state.usage.get(&chat_id);
        Ok(ChatSession {
            takes_secrets: true,
            chat_id,
            allowed: chat_state.rules.get(&chat_id).cloned().unwrap_or_default(),
            // The demo agent asks for none.
            secrets: Vec::new(),
            targets,
            settings: SessionSettings {
                driver_id: caps.id.clone(),
                driver_name: caps.name.clone(),
                model_id: chat.model.clone(),
                model_name: model.map(|m| m.name.clone()),
                effort: chat.effort.clone(),
                access: chat.access,
                full_access_on_primary,
            },
            context: Some(SessionContext {
                window: Some(usage.map_or(200_000, |(_, window)| *window)),
                used: usage.map(|(usage, _)| usage.prompt_tokens()),
                usage: usage.map(|(usage, _)| *usage),
            }),
            cost: SessionCost {
                last_turn_usd: turns.iter().rev().find_map(|t| t.cost_usd),
                total_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
            },
            activity: SessionActivity {
                running: started.is_some(),
                in_flight,
                finished_tool_calls: u32::try_from(returned.len()).unwrap_or(u32::MAX),
                queued_turns: u32::try_from(
                    turns
                        .iter()
                        .filter(|t| t.status == TurnStatus::Queued && t.job_id.is_none())
                        .count(),
                )
                .unwrap_or(u32::MAX),
            },
        })
    }

    pub(super) fn chat_row(&self, chat_id: ChatId) -> Option<ChatListItem> {
        self.state().chat.item(chat_id)
    }

    /// The demo's chat of `plan_id`: its newest chat that is not deleted.
    pub(super) fn chat_for_plan_now(&self, plan_id: PlanId) -> Option<ChatListItem> {
        let state = self.state();
        let chat = state
            .chat
            .chats
            .iter()
            .filter(|c| c.plan_id == Some(plan_id) && c.deleted_at.is_none())
            .max_by_key(|c| (c.created_at, c.id))?;
        state.chat.item(chat.id)
    }

    /// The demo's delegated chats of `chat_id`: running or idle, as the demo keeps no turn ends.
    pub(super) fn chat_children_now(&self, chat_id: ChatId) -> Vec<ChatChild> {
        let state = self.state();
        let mut children: Vec<&Chat> = state
            .chat
            .chats
            .iter()
            .filter(|c| c.parent_chat_id == Some(chat_id) && c.deleted_at.is_none())
            .collect();
        children.sort_by_key(|c| (c.created_at, c.id));
        children
            .into_iter()
            .filter_map(|c| state.chat.item(c.id))
            .map(|item| {
                let state = ChildState::derive(item.attention, None);
                ChatChild {
                    item,
                    state,
                    outcome: None,
                }
            })
            .collect()
    }

    /// Change a chat and tell the sidebar; `Err` when there is no such chat.
    pub(super) fn edit_chat(
        &self,
        chat_id: ChatId,
        change: impl FnOnce(&mut Chat, bool) -> Result<(), ClientFailure>,
    ) -> Fallible<Chat> {
        let mut state = self.state();
        let running = state.chat.running(chat_id);
        let chat = state
            .chat
            .chats
            .iter_mut()
            .find(|c| c.id == chat_id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
        change(chat, running)?;
        let chat = chat.clone();
        state.chat.publish_chat(chat_id);
        Ok(chat)
    }

    /// `chat.create`: a chat with no turn on `targets`, called "New thread" until its first
    /// prompt names it unless `title` is given.
    pub(super) fn chat_create_now(
        &self,
        title: Option<String>,
        targets: Vec<CheckoutId>,
    ) -> Fallible<Chat> {
        let caps = capabilities();
        let mut state = self.state();
        let chat_state = &mut state.chat;
        if targets.len() > caps.max_targets as usize {
            return Err(ClientFailure::new(FailureKind::Invalid, "too many targets"));
        }
        if targets
            .iter()
            .any(|t| chat_state.checkouts.iter().all(|c| c.id != *t))
        {
            return Err(ClientFailure::new(FailureKind::Invalid, "unknown checkout"));
        }
        let now = UnixMillis::now();
        let chat = Chat {
            id: ChatId::new_v7(),
            title_set_by_user: title.is_some(),
            title: title.unwrap_or_else(|| "New thread".to_owned()),
            pinned: false,
            pin_order: None,
            driver: caps.id.clone(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets,
            resume_session_id: None,
            automation_id: None,
            deleted_at: None,
            archived_at: None,
            settled_at: None,
            settled_by: None,
            snoozed_at: None,
            snoozed_until: None,
            woke_at: None,
            resume_at: None,
            auto_settle: true,
            browser: false,
            browser_profile_id: None,
            devices: false,
            unread: false,
            forked_from_chat_id: None,
            parent_chat_id: None,
            command_run_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            pull_requests: Vec::new(),
            pending_repository_ids: Vec::new(),
            thread_folder: None,
            group_id: None,
            created_at: now,
            updated_at: now,
        };
        chat_state.chats.push(chat.clone());
        chat_state.publish_chat(chat.id);
        Ok(chat)
    }

    pub(super) fn chat_rename_now(&self, chat_id: ChatId, title: String) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.title = title;
            chat.title_set_by_user = true;
            Ok(())
        })
    }

    /// A regenerated title, as the daemon's generator would write one: a new title the user did not
    /// type.
    pub(super) fn chat_regenerate_title_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.title = "Regenerated title".to_owned();
            chat.title_set_by_user = false;
            Ok(())
        })
    }

    pub(super) fn chat_pin_now(&self, chat_id: ChatId, pinned: bool) -> Fallible<Chat> {
        // Pinning puts the chat before every other pinned one, as the daemon does.
        let top_pin = self
            .state()
            .chat
            .chats
            .iter()
            .filter(|c| c.pinned)
            .filter_map(|c| c.pin_order)
            .min()
            .map_or(0, |least| least - 1000);
        self.edit_chat(chat_id, |chat, _| {
            chat.pinned = pinned;
            if !pinned {
                chat.pin_order = None;
            }
            if pinned {
                chat.pin_order = Some(top_pin);
                chat.group_id = None;
                // Pinning a settled chat reactivates it, as the daemon does.
                chat.settled_at = None;
                chat.settled_by = None;
            }
            Ok(())
        })
    }

    pub(super) fn chat_pin_reorder_now(&self, ids: &[ChatId]) -> Vec<ChatId> {
        let mut state = self.state();
        let mut pinned: Vec<(ChatId, Option<i64>)> = state
            .chat
            .chats
            .iter()
            .filter(|c| c.pinned && c.deleted_at.is_none() && c.archived_at.is_none())
            .map(|c| (c.id, c.pin_order))
            .collect();
        pinned.sort_by_key(|(_, order)| order.unwrap_or(i64::MAX));
        let mut ordered = Vec::with_capacity(pinned.len());
        for id in ids {
            if let Some(at) = pinned.iter().position(|(known, _)| known == id) {
                ordered.push(pinned.remove(at));
            }
        }
        ordered.append(&mut pinned);
        let mut changed = Vec::new();
        for (n, (id, current)) in ordered.iter().enumerate() {
            let step = 1000 * (i64::try_from(n).unwrap_or(0) + 1);
            if *current != Some(step) {
                if let Some(chat) = state.chat.chats.iter_mut().find(|c| c.id == *id) {
                    chat.pin_order = Some(step);
                }
                changed.push(*id);
            }
        }
        for id in changed {
            state.chat.publish_chat(id);
        }
        ordered.into_iter().map(|(id, _)| id).collect()
    }

    pub(super) fn chat_groups_now(&self) -> Vec<ChatGroup> {
        self.state().chat.groups.clone()
    }

    pub(super) fn chat_group_create_now(&self, name: String) -> Fallible<ChatGroup> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "a group needs a name",
            ));
        }
        let mut state = self.state();
        let now = UnixMillis::now();
        let group = ChatGroup {
            id: ChatGroupId::new_v7(),
            name,
            sort_order: i64::try_from(state.chat.groups.len()).unwrap_or(i64::MAX),
            pinned: false,
            thread_count: 0,
            created_at: now,
            updated_at: now,
        };
        state.chat.groups.push(group.clone());
        Ok(group)
    }

    pub(super) fn chat_group_rename_now(
        &self,
        id: ChatGroupId,
        name: String,
    ) -> Fallible<ChatGroup> {
        let mut state = self.state();
        let group = state
            .chat
            .groups
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "group not found"))?;
        group.name = name.trim().to_owned();
        group.updated_at = UnixMillis::now();
        Ok(group.clone())
    }

    pub(super) fn chat_group_delete_now(&self, id: ChatGroupId) -> Fallible<()> {
        let mut state = self.state();
        state.chat.groups.retain(|g| g.id != id);
        let ungrouped: Vec<ChatId> = state
            .chat
            .chats
            .iter_mut()
            .filter(|c| c.group_id == Some(id))
            .map(|c| {
                c.group_id = None;
                c.id
            })
            .collect();
        for chat_id in ungrouped {
            state.chat.publish_chat(chat_id);
        }
        Ok(())
    }

    pub(super) fn chat_group_reorder_now(&self, ids: &[ChatGroupId]) -> Vec<ChatGroup> {
        let mut state = self.state();
        let mut ordered: Vec<ChatGroup> = ids
            .iter()
            .filter_map(|id| state.chat.groups.iter().find(|g| g.id == *id).cloned())
            .collect();
        ordered.extend(
            state
                .chat
                .groups
                .iter()
                .filter(|g| !ids.contains(&g.id))
                .cloned(),
        );
        ordered.sort_by_key(|group| !group.pinned);
        for (n, group) in ordered.iter_mut().enumerate() {
            group.sort_order = i64::try_from(n).unwrap_or(i64::MAX);
        }
        state.chat.groups.clone_from(&ordered);
        ordered
    }

    pub(super) fn chat_group_pin_now(&self, id: ChatGroupId, pinned: bool) -> Fallible<ChatGroup> {
        let mut state = self.state();
        let group = state
            .chat
            .groups
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "group not found"))?;
        group.pinned = pinned;
        group.updated_at = UnixMillis::now();
        let group = group.clone();
        state.chat.groups.sort_by_key(|g| (!g.pinned, g.sort_order));
        Ok(group)
    }

    /// The chats showing in a group: not settled, archived or deleted.
    pub(super) fn chat_group_members_now(&self, id: ChatGroupId) -> Fallible<Vec<ChatId>> {
        let state = self.state();
        if !state.chat.groups.iter().any(|g| g.id == id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "group not found"));
        }
        Ok(state
            .chat
            .chats
            .iter()
            .filter(|c| {
                c.group_id == Some(id)
                    && c.deleted_at.is_none()
                    && c.archived_at.is_none()
                    && c.settled_at.is_none()
                    && c.snoozed_at.is_none()
            })
            .map(|c| c.id)
            .collect())
    }

    pub(super) fn chat_set_group_now(
        &self,
        chat_id: ChatId,
        group_id: Option<ChatGroupId>,
    ) -> Fallible<Chat> {
        if let Some(group) = group_id
            && !self.state().chat.groups.iter().any(|g| g.id == group)
        {
            return Err(ClientFailure::new(FailureKind::NotFound, "group not found"));
        }
        self.edit_chat(chat_id, |chat, _| {
            chat.group_id = group_id;
            if group_id.is_some() {
                chat.pinned = false;
                // Moving into a group reactivates a settled chat, as the daemon does.
                chat.settled_at = None;
                chat.settled_by = None;
            }
            Ok(())
        })
    }

    pub(super) fn chat_delete_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, running| {
            if running {
                return Err(ClientFailure::new(
                    FailureKind::Other,
                    "a turn of this chat is running: stop it first",
                ));
            }
            chat.deleted_at = Some(UnixMillis::now());
            Ok(())
        })
    }

    pub(super) fn chat_restore_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.deleted_at = None;
            Ok(())
        })
    }

    pub(super) fn chat_archive_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.archived_at = Some(UnixMillis::now());
            // A chat is in one list only: archiving takes it out of Settled and Snoozed.
            chat.settled_at = None;
            chat.settled_by = None;
            chat.snoozed_at = None;
            chat.snoozed_until = None;
            Ok(())
        })
    }

    /// `chat.settle`, `chat.unsettle`, `chat.snooze` or `chat.wake`, with the daemon's
    /// `ifNotActiveSince` rules when `since` is given.
    pub(super) fn chat_rest_since_now(
        &self,
        chat_id: ChatId,
        action: RestAction,
        since: Option<UnixMillis>,
    ) -> Fallible<Chat> {
        if let Some(since) = since {
            let state = self.state();
            let chat = state
                .chat
                .chats
                .iter()
                .find(|c| c.id == chat_id && c.deleted_at.is_none())
                .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
            if chat.archived_at.is_some() {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "an archived chat does not move; unarchive it first",
                ));
            }
            if action.holds(chat) {
                return Ok(chat.clone());
            }
            let changed = [
                Some(chat.updated_at),
                chat.settled_at,
                chat.snoozed_at,
                chat.woke_at,
                state.chat.back_since.get(&chat_id).copied(),
            ];
            if changed.into_iter().flatten().any(|at| at > since) {
                return Err(ClientFailure::conflict(
                    ot_client::Conflict::ChatActiveSince { chat_id },
                ));
            }
        }
        match action {
            RestAction::Settle => self.chat_settle_now(chat_id),
            RestAction::Reactivate => self.chat_unsettle_now(chat_id),
            RestAction::Snooze { until } => self.chat_snooze_now(chat_id, until),
            RestAction::Wake => self.chat_wake_now(chat_id),
        }
    }

    /// The chat was active just now: a moment after anything already done to it.
    pub(super) fn touch_chat_now(&self, chat_id: ChatId) {
        let _ = self.edit_chat(chat_id, |chat, _| {
            chat.updated_at = UnixMillis(UnixMillis::now().0 + 1);
            Ok(())
        });
    }

    fn back_now(&self, chat_id: ChatId) {
        self.state()
            .chat
            .back_since
            .insert(chat_id, UnixMillis::now());
    }

    /// `chat.settle`: out of the active list into the settled one, unpinned, group kept.
    pub(super) fn chat_settle_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            if chat.archived_at.is_some() {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "an archived chat cannot be settled; unarchive it first",
                ));
            }
            if chat.settled_at.is_none() {
                chat.settled_at = Some(UnixMillis::now());
                chat.settled_by = Some(ChatSettledBy::User);
            }
            chat.pinned = false;
            chat.snoozed_at = None;
            chat.snoozed_until = None;
            Ok(())
        })
    }

    /// `chat.unsettle`: back to the active list; `updated_at` stays.
    pub(super) fn chat_unsettle_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.back_now(chat_id);
        self.edit_chat(chat_id, |chat, _| {
            chat.settled_at = None;
            chat.settled_by = None;
            Ok(())
        })
    }

    /// `chat.snooze`: out of the active list into the snoozed one; pin and group kept. Nothing
    /// here wakes it at `until`: the memory daemon has no timer.
    pub(super) fn chat_snooze_now(
        &self,
        chat_id: ChatId,
        until: Option<UnixMillis>,
    ) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            let now = UnixMillis::now();
            if chat.archived_at.is_some() {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "an archived chat cannot be snoozed; unarchive it first",
                ));
            }
            if until.is_some_and(|until| until <= now) {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "a chat can only be snoozed until a time in the future",
                ));
            }
            chat.snoozed_at = chat.snoozed_at.or(Some(now));
            chat.snoozed_until = until;
            chat.settled_at = None;
            chat.settled_by = None;
            Ok(())
        })
    }

    /// `chat.wake`: back to the active list, in its old place.
    pub(super) fn chat_wake_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.back_now(chat_id);
        self.edit_chat(chat_id, |chat, _| {
            chat.snoozed_at = None;
            chat.snoozed_until = None;
            Ok(())
        })
    }

    /// `chat.setAutoSettle`.
    pub(super) fn chat_set_auto_settle_now(
        &self,
        chat_id: ChatId,
        auto_settle: bool,
    ) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.auto_settle = auto_settle;
            Ok(())
        })
    }

    /// `chat.setBrowser`.
    pub(super) fn chat_set_browser_now(&self, chat_id: ChatId, browser: bool) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.browser = browser;
            Ok(())
        })
    }

    /// `chat.setDevices`.
    pub(super) fn chat_set_devices_now(&self, chat_id: ChatId, devices: bool) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.devices = devices;
            Ok(())
        })
    }

    pub(super) fn chat_set_browser_profile_now(
        &self,
        chat_id: ChatId,
        profile: Option<ot_client::domain::BrowserProfileId>,
    ) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.browser_profile_id = profile;
            Ok(())
        })
    }

    pub(super) fn chat_unarchive_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.archived_at = None;
            Ok(())
        })
    }

    pub(super) fn chat_set_unread_now(&self, chat_id: ChatId, unread: bool) -> Fallible<Chat> {
        self.edit_chat(chat_id, |chat, _| {
            chat.unread = unread;
            Ok(())
        })
    }

    /// `chat.clear` and `chat.restart` on the demo's chats.
    pub(super) fn chat_next_session_now(
        &self,
        chat_id: ChatId,
        reason: AgentSessionEnd,
    ) -> Fallible<AgentSessionChange> {
        if reason == AgentSessionEnd::Restarted
            && self
                .state()
                .chat
                .chats
                .iter()
                .any(|c| c.id == chat_id && c.resume_session_id.is_none())
        {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                "the chat has no agent session to restart yet; send a prompt first",
            ));
        }
        self.state().chat.next_session(chat_id, reason, None)
    }

    /// A new chat with the source's settings and a copy of its turns, as `chat.fork` makes one.
    pub(super) fn chat_fork_now(&self, chat_id: ChatId) -> Fallible<Chat> {
        let mut state = self.state();
        let chat_state = &mut state.chat;
        let source = chat_state
            .chats
            .iter()
            .find(|c| c.id == chat_id && c.deleted_at.is_none())
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
        if !capabilities().fork || source.resume_session_id.is_none() {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "this chat cannot be forked yet",
            ));
        }
        let now = UnixMillis::now();
        let fork = Chat {
            id: ChatId::new_v7(),
            title: format!("Fork of {}", source.title),
            title_set_by_user: false,
            pinned: false,
            archived_at: None,
            unread: false,
            forked_from_chat_id: Some(source.id),
            parent_chat_id: None,
            command_run_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            created_at: now,
            updated_at: now,
            ..source
        };
        chat_state.chats.push(fork.clone());
        chat_state.publish_chat(fork.id);
        Ok(fork)
    }

    /// `chat.editFrom`, after its file rewind.
    pub(super) fn chat_edit_from_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        stash: Option<ComposerStashContent>,
        rewind: Option<ot_client::RewindResult>,
    ) -> Fallible<ot_client::EditFromResult> {
        let marker = rewind.as_ref().and_then(|r| r.marker_turn_id);
        let stash_id = match stash {
            Some(content) => {
                self.composer_stash_add_now(content)?;
                self.state().chat.stashes.last().map(|(id, _, _)| *id)
            }
            None => None,
        };
        let mut state = self.state();
        let turn = state
            .chat
            .turns
            .iter()
            .find(|t| t.chat_id == chat_id && t.id == turn_id)
            .cloned()
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "turn not found"))?;
        let composed = state
            .chat
            .composed
            .get(&turn_id)
            .cloned()
            .unwrap_or_else(|| ComposerStashContent {
                text: turn.prompt.clone(),
                items: turn
                    .attachments
                    .iter()
                    .map(|a| ComposerDraftItem {
                        attachment_id: Some(a.id),
                        context: None,
                        markup: None,
                    })
                    .collect(),
            });
        let draft = ComposerDraft {
            text: composed.text,
            items: draft_entries(&state.chat, &composed.items),
            worktree: None,
        };
        let (hidden, kept) = std::mem::take(&mut state.chat.turns)
            .into_iter()
            .partition(|t| t.chat_id == chat_id && t.seq >= turn.seq && Some(t.id) != marker);
        state.chat.turns = kept;
        let hidden: Vec<ChatTurn> = hidden;
        state
            .chat
            .rewound
            .entry(chat_id)
            .or_default()
            .extend(hidden);
        state
            .chat
            .append(chat_id, None, "historyChanged", json!({}));
        Ok(ot_client::EditFromResult {
            applied: true,
            draft,
            stash_id,
            rewind,
        })
    }

    /// `chat.goal.control`.
    pub(super) fn chat_goal_control_now(
        &self,
        chat_id: ChatId,
        action: GoalAction,
    ) -> Fallible<Option<ChatGoal>> {
        let mut state = self.state();
        let mut goal = state
            .chat
            .goals
            .get(&chat_id)
            .cloned()
            .ok_or_else(|| invalid("this thread has no goal"))?;
        let goal = match action {
            GoalAction::Clear => None,
            GoalAction::Pause => {
                goal.state = GoalState::Paused;
                Some(goal)
            }
            GoalAction::Resume => {
                goal.state = GoalState::Active;
                goal.reason = None;
                Some(goal)
            }
        };
        state.chat.set_goal(chat_id, goal.clone());
        Ok(goal)
    }

    /// `chat.undoEdit`.
    pub(super) fn chat_undo_edit_now(&self, chat_id: ChatId) -> Fallible<()> {
        let mut state = self.state();
        let hidden = state
            .chat
            .rewound
            .remove(&chat_id)
            .ok_or_else(|| invalid("there is no edit to undo"))?;
        state.chat.turns.extend(hidden);
        state
            .chat
            .append(chat_id, None, "historyChanged", json!({}));
        Ok(())
    }

    /// `composer.sent.save`.
    pub(super) fn composer_sent_save_now(
        &self,
        turn_id: ChatTurnId,
        content: ComposerStashContent,
    ) {
        self.state().chat.composed.insert(turn_id, content);
    }

    /// `chat.find`, by the shared matching rule.
    pub(super) fn chat_find_now(
        &self,
        chat_id: ChatId,
        query: &str,
    ) -> Fallible<ot_api::ChatFindResult> {
        let state = self.state();
        if !state.chat.chats.iter().any(|c| c.id == chat_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "chat not found"));
        }
        let mut found = ot_api::ChatFindResult::default();
        let mut turns: Vec<&ChatTurn> = state
            .chat
            .turns
            .iter()
            .filter(|t| t.chat_id == chat_id)
            .collect();
        turns.sort_by_key(|t| t.seq);
        for turn in turns {
            let events: Vec<ChatEvent> = state
                .chat
                .events
                .iter()
                .filter(|e| e.turn_id == Some(turn.id))
                .cloned()
                .collect();
            let matches = u32::try_from(ot_client::domain::count_turn_matches(
                &turn.prompt,
                &events,
                query,
            ))
            .unwrap_or(u32::MAX);
            if matches > 0 {
                found.total = found.total.saturating_add(matches);
                found.turns.push(ot_api::ChatFindTurn {
                    seq: turn.seq,
                    matches,
                });
            }
        }
        Ok(found)
    }

    pub(super) fn chat_turns_now(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Fallible<ChatTurnsPage> {
        let limit = chat_turns_limit(limit) as usize;
        let state = self.state();
        if !state.chat.chats.iter().any(|c| c.id == chat_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "chat not found"));
        }
        let mut turns: Vec<&ChatTurn> = state
            .chat
            .turns
            .iter()
            .filter(|t| t.chat_id == chat_id && before.is_none_or(|b| t.seq < b))
            .collect();
        turns.sort_by_key(|t| t.seq);
        let skipped = turns.len().saturating_sub(limit);
        let window = &turns[skipped..];
        let earlier = (skipped > 0).then(|| window[0].seq);
        let turns = window
            .iter()
            .map(|turn| ChatTurnEvents {
                turn: (*turn).clone(),
                events: state
                    .chat
                    .events
                    .iter()
                    .filter(|e| {
                        e.turn_id == Some(turn.id)
                            && !matches!(e.kind.as_str(), "turnAdded" | "turnUpdated")
                    })
                    .cloned()
                    .collect(),
            })
            .collect();
        Ok(ChatTurnsPage {
            turns,
            earlier,
            undo_edit: state
                .chat
                .rewound
                .get(&chat_id)
                .map(|hidden| u32::try_from(hidden.len()).unwrap_or(u32::MAX)),
            last_event_id: state.chat.next_event,
            agent_sessions: state
                .chat
                .sessions
                .get(&chat_id)
                .cloned()
                .unwrap_or_default(),
            goal: state.chat.goals.get(&chat_id).cloned(),
        })
    }

    pub(super) fn attachment_upload_begin_now(
        &self,
        file_name: String,
        _byte_size: u64,
    ) -> Fallible<AttachmentId> {
        let id = AttachmentId::new_v7();
        self.state()
            .chat
            .uploads
            .insert(id, (file_name, Vec::new()));
        Ok(id)
    }

    pub(super) fn attachment_upload_chunk_now(
        &self,
        id: AttachmentId,
        offset: u64,
        data: &[u8],
    ) -> Fallible<()> {
        let mut state = self.state();
        match state.chat.uploads.get_mut(&id) {
            Some((_, bytes)) if bytes.len() as u64 == offset => {
                bytes.extend_from_slice(data);
                Ok(())
            }
            _ => Err(ClientFailure::new(FailureKind::NotFound, "no such upload")),
        }
    }

    pub(super) fn attachment_upload_finish_now(&self, id: AttachmentId) -> Fallible<Attachment> {
        let upload = self.state().chat.uploads.remove(&id);
        let (file_name, data) =
            upload.ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such upload"))?;
        self.attachment_upload_now(&file_name, data)
    }

    pub(super) fn attachment_upload_cancel_now(&self, id: AttachmentId) {
        self.state().chat.uploads.remove(&id);
    }

    /// `attachment.upload`: keep the image, typed from its bytes as the daemon does.
    pub(super) fn attachment_upload_now(
        &self,
        file_name: &str,
        data: Vec<u8>,
    ) -> Fallible<Attachment> {
        let mime = AttachmentMime::classify(&data);
        let attachment = Attachment {
            id: AttachmentId::new_v7(),
            mime,
            byte_size: data.len() as u64,
            file_name: ot_client::domain::attachment_name(file_name),
            created_at: UnixMillis::now(),
            turn_id: None,
        };
        self.state()
            .chat
            .attachments
            .insert(attachment.id, (attachment.clone(), data));
        Ok(attachment)
    }

    /// `attachment.get`.
    pub(super) fn attachment_get_now(&self, id: AttachmentId) -> Fallible<AttachmentData> {
        let state = self.state();
        let (attachment, data) = state
            .chat
            .attachments
            .get(&id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such attachment"))?;
        Ok(AttachmentData {
            attachment: attachment.clone(),
            data: Base64Bytes(data.clone()),
        })
    }

    /// `composer.prompts.recent`, newest first.
    pub(super) fn composer_prompts_recent_now(&self) -> Vec<String> {
        let state = self.state();
        let mut sent: Vec<&ChatTurn> = state
            .chat
            .turns
            .iter()
            .filter(|turn| !turn.app_sent && turn.kind == ot_client::domain::ChatTurnKind::Prompt)
            .collect();
        sent.sort_by_key(|turn| std::cmp::Reverse((turn.created_at.0, turn.id)));
        sent.iter()
            .take(ot_client::RECENT_PROMPTS as usize)
            .map(|turn| turn.prompt.clone())
            .collect()
    }

    /// `composer.stash.list`, newest first.
    pub(super) fn composer_stash_list_now(&self) -> Vec<ComposerStash> {
        let state = self.state();
        state
            .chat
            .stashes
            .iter()
            .rev()
            .map(|(id, content, at)| ComposerStash {
                id: *id,
                text: content.text.clone(),
                items: draft_entries(&state.chat, &content.items),
                stashed_at: *at,
            })
            .collect()
    }

    /// `composer.stash.add`.
    pub(super) fn composer_stash_add_now(
        &self,
        content: ComposerStashContent,
    ) -> Result<(), ClientFailure> {
        let mut state = self.state();
        if state.chat.stashes.len() >= MAX_COMPOSER_STASHES {
            return Err(invalid(format!(
                "You have {MAX_COMPOSER_STASHES} stashes. Delete one to stash this draft."
            )));
        }
        state
            .chat
            .stashes
            .push((ComposerStashId::new_v7(), content, UnixMillis::now()));
        Ok(())
    }

    /// `composer.stash.take`.
    pub(super) fn composer_stash_take_now(
        &self,
        id: ComposerStashId,
        replacement: Option<ComposerStashContent>,
    ) -> Result<ComposerStash, ClientFailure> {
        let mut state = self.state();
        let at = state
            .chat
            .stashes
            .iter()
            .position(|(stash, _, _)| *stash == id)
            .ok_or_else(|| invalid("stash not found"))?;
        let (id, content, stashed_at) = state.chat.stashes.remove(at);
        if let Some(replacement) = replacement {
            state
                .chat
                .stashes
                .push((ComposerStashId::new_v7(), replacement, UnixMillis::now()));
        }
        Ok(ComposerStash {
            id,
            text: content.text,
            items: draft_entries(&state.chat, &content.items),
            stashed_at,
        })
    }

    /// `composer.stash.delete`.
    pub(super) fn composer_stash_delete_now(&self, id: ComposerStashId) {
        self.state()
            .chat
            .stashes
            .retain(|(stash, _, _)| *stash != id);
    }

    /// `triage.prepare`.
    pub(crate) fn triage_prepare_now(
        &self,
        title: &str,
        body: &str,
    ) -> Fallible<ot_client::TriagePrepared> {
        let name = (!title.is_empty()).then(|| format!("Triage: {title}"));
        let mut chat = self.chat_create_now(name, Vec::new())?;
        let folder = "/Users/demo/.openthrottle/apex/triage/1".to_owned();
        chat.thread_folder = Some(folder.clone());
        if let Some(row) = self.state().chat.chats.iter_mut().find(|c| c.id == chat.id) {
            row.thread_folder = Some(folder.clone());
        }
        let mut items = Vec::new();
        for file in ["report.md", "playbook.md"] {
            let attachment = self.attachment_upload_now(file, b"# Triage".to_vec())?;
            items.push(ComposerDraftItem {
                attachment_id: Some(attachment.id),
                context: None,
                markup: None,
            });
        }
        self.composer_draft_save_now(
            ComposerDraftTarget::Chat { chat_id: chat.id },
            format!("What went wrong: {title}\n\n{body}")
                .trim_end()
                .to_owned(),
            items,
            None,
        );
        Ok(ot_client::TriagePrepared {
            chat,
            folder,
            source: "`source/` holds OpenThrottle's source.".to_owned(),
            has_source: true,
        })
    }

    /// `composer.draft.get`.
    pub(super) fn composer_draft_get_now(
        &self,
        target: ComposerDraftTarget,
    ) -> Option<ComposerDraft> {
        let state = self.state();
        let (text, items, worktree) = state.chat.drafts.get(&target)?;
        Some(ComposerDraft {
            text: text.clone(),
            items: draft_entries(&state.chat, items),
            worktree: worktree.clone(),
        })
    }

    /// `composer.draft.save`.
    pub(super) fn composer_draft_save_now(
        &self,
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    ) {
        let mut state = self.state();
        if text.is_empty() && items.is_empty() && worktree.is_none() {
            state.chat.drafts.remove(&target);
        } else {
            state.chat.drafts.insert(target, (text, items, worktree));
        }
    }

    pub(super) fn chat_send_now(
        &self,
        chat_id: Option<ChatId>,
        prompt: &str,
        settings: Option<TurnSettings>,
        attachments: &[AttachmentId],
    ) -> Fallible<ChatSent> {
        let settings = settings.unwrap_or_default();
        let subject = settings.subject;
        let goal = settings.goal;
        let caps = capabilities();
        let (sent, start) = {
            let mut state = self.state();
            let chat_state = &mut state.chat;
            let targets = settings.targets.clone();
            if let Some(targets) = &targets {
                if targets.len() > caps.max_targets as usize {
                    return Err(ClientFailure::new(FailureKind::Other, "too many targets"));
                }
                if targets
                    .iter()
                    .any(|t| chat_state.checkouts.iter().all(|c| c.id != *t))
                {
                    return Err(ClientFailure::new(FailureKind::Other, "unknown checkout"));
                }
            }
            let now = UnixMillis::now();
            // A new worktree chat works in its repositories' primary checkouts here (the demo
            // makes no worktrees): the first repository's first.
            let primary_of = |repository: ot_client::domain::RepositoryId| {
                chat_state
                    .checkouts
                    .iter()
                    .find(|c| {
                        c.repository_id == repository
                            && c.kind == ot_client::domain::CheckoutKind::Primary
                    })
                    .map(|c| c.id)
            };
            let worktree_targets: Vec<CheckoutId> = settings
                .worktree
                .iter()
                .flat_map(|w| {
                    std::iter::once(w.repository_id)
                        .chain(w.additional_repositories.iter().map(|r| r.repository_id))
                })
                .filter_map(primary_of)
                .collect();
            let is_worktree = settings.worktree.is_some();
            let record = match chat_id {
                Some(chat_id) => chat_state
                    .chats
                    .iter_mut()
                    .find(|c| c.id == chat_id && c.deleted_at.is_none())
                    .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?,
                None => {
                    let targets = targets
                        .clone()
                        .or_else(|| Some(worktree_targets.clone()).filter(|t| !t.is_empty()))
                        .or_else(|| chat_state.checkouts.first().map(|c| vec![c.id]))
                        .unwrap_or_default();
                    chat_state.chats.push(Chat {
                        id: ChatId::new_v7(),
                        title: derive_title(prompt),
                        title_set_by_user: false,
                        pinned: false,
                        pin_order: None,
                        driver: caps.id.clone(),
                        model: None,
                        effort: None,
                        access: ChatAccess::Supervised,
                        targets,
                        resume_session_id: None,
                        automation_id: None,
                        deleted_at: None,
                        archived_at: None,
                        settled_at: None,
                        settled_by: None,
                        snoozed_at: None,
                        snoozed_until: None,
                        woke_at: None,
                        resume_at: None,
                        auto_settle: true,
                        browser: settings.browser == Some(true),
                        browser_profile_id: None,
                        devices: settings.devices == Some(true),
                        unread: false,
                        forked_from_chat_id: None,
                        parent_chat_id: None,
                        command_run_id: None,
                        native_subagent: false,
                        imported: None,
                        plan_id: settings.plan_id,
                        pull_requests: Vec::new(),
                        pending_repository_ids: Vec::new(),
                        thread_folder: (is_worktree && worktree_targets.len() > 1)
                            .then(|| "/Users/demo/.openthrottle/worktrees/threads/new".to_owned()),
                        group_id: None,
                        created_at: now,
                        updated_at: now,
                    });
                    chat_state
                        .chats
                        .last_mut()
                        .ok_or_else(|| ClientFailure::new(FailureKind::Other, "chat not created"))?
                }
            };
            // An archived chat takes no sends: it has to be unarchived first.
            if record.archived_at.is_some() {
                return Err(ClientFailure::conflict(ot_client::Conflict::ChatArchived {
                    chat_id: record.id,
                }));
            }
            if let Some(model) = settings.model {
                record.model = Some(model);
            }
            if let Some(effort) = settings.effort {
                record.effort = Some(effort);
            }
            if let Some(access) = settings.access {
                record.access = access;
            }
            if let Some(targets) = targets {
                record.targets = targets;
            }
            // Repositories queued with `chat.addRepositories` join when the next turn starts.
            for repository in std::mem::take(&mut record.pending_repository_ids) {
                if let Some(checkout) = primary_of(repository)
                    && !record.targets.contains(&checkout)
                {
                    record.targets.push(checkout);
                }
            }
            record.updated_at = now;
            // A send brings a settled or snoozed chat back and reads it.
            record.settled_at = None;
            record.settled_by = None;
            record.snoozed_at = None;
            record.snoozed_until = None;
            record.unread = false;
            let seq = chat_state
                .turns
                .iter()
                .filter(|t| t.chat_id == record.id)
                .map(|t| t.seq)
                .max()
                .unwrap_or(0)
                + 1;
            // The first prompt names a chat still called by its default title.
            if seq == 1 && !record.title_set_by_user {
                record.title = derive_title(prompt);
            }
            let record = record.clone();
            let queued = chat_state.running(record.id);
            let mut turn = ChatTurn {
                kind: Default::default(),
                subject,
                id: ChatTurnId::new_v7(),
                chat_id: record.id,
                seq,
                prompt: prompt.to_owned(),
                model: record.model.clone(),
                effort: record.effort.clone(),
                access: record.access,
                targets: record.targets.clone(),
                status: if queued {
                    TurnStatus::Queued
                } else {
                    TurnStatus::Running
                },
                job_id: (!queued).then(JobId::new_v7),
                outcome: None,
                cost_usd: None,
                created_at: now,
                started_at: (!queued).then_some(now),
                finished_at: None,
                cancel_requested_at: None,
                agent_account: (!queued).then(super::demo_account),
                attachments: Vec::new(),
                app_sent: goal.is_some(),
                goal_step: goal.map(|_| 1),
                steering: false,
            };
            for id in attachments {
                let Some((attachment, _)) = chat_state.attachments.get_mut(id) else {
                    return Err(ClientFailure::new(
                        FailureKind::NotFound,
                        "unknown attachment",
                    ));
                };
                if attachment.turn_id.is_some() {
                    return Err(ClientFailure::new(
                        FailureKind::Other,
                        "attachment already sent",
                    ));
                }
                attachment.turn_id = Some(turn.id);
                turn.attachments.push(attachment.clone());
            }
            chat_state.turns.push(turn.clone());
            chat_state.append(
                record.id,
                Some(turn.id),
                "turnAdded",
                json!({ "turn": turn }),
            );
            if let Some(goal) = goal {
                let goal = ChatGoal {
                    criteria: prompt.to_owned(),
                    state: GoalState::Active,
                    reason: None,
                    turns_used: 1,
                    turn_limit: goal.turn_limit.unwrap_or(DEFAULT_GOAL_TURNS),
                };
                chat_state.set_goal(record.id, Some(goal));
            }
            chat_state.publish_chat(record.id);
            (
                ChatSent {
                    chat: record,
                    turn: turn.clone(),
                    queued,
                },
                (!queued).then_some(turn),
            )
        };
        if let Some(turn) = start {
            let daemon = self.clone();
            tokio::spawn(async move {
                daemon
                    .simulate_chat_turn(turn.chat_id, turn.id, false)
                    .await
            });
        }
        Ok(sent)
    }

    /// `chat.permission.respond`: the demo agent never waits on the answer, but "always allow"
    /// makes the rule its pending prompt would, so the thread's list shows it, and "allow on every
    /// run" also adds the entry to the automation that started `turn_id` (plan 01a2804e).
    pub(super) fn chat_permission_respond_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
        choice: PermissionChoice,
        rule: Option<RuleSpec>,
    ) -> Fallible<()> {
        if choice == PermissionChoice::AlwaysAllowInRepository {
            let offer = self.repository_offer_now(chat_id);
            let mut state = self.state();
            let picked = offer.and_then(|offer| {
                let spec = rule.or_else(|| offer.scopes.get(offer.default_scope as usize).cloned());
                spec.filter(|spec| offer.scopes.contains(spec))
                    .map(|spec| (offer.repository_id, spec))
            });
            let Some((repository_id, spec)) = picked else {
                return Err(ClientFailure::new(
                    FailureKind::Invalid,
                    "that rule is not one this request offers",
                ));
            };
            state.chat.repository_rules.push(RepositoryRule {
                id: RepositoryRuleId::new_v7(),
                repository_id,
                spec,
                created_at: UnixMillis::now(),
            });
            state.chat.publish_chat(chat_id);
            return Ok(());
        }
        if !matches!(
            choice,
            PermissionChoice::AlwaysAllow | PermissionChoice::AllowOnAutomation
        ) {
            return Ok(());
        }
        let mut state = self.state();
        if let Some(DemoAsk::Approval { tool, input }) = state.chat.asks.get(&chat_id).cloned() {
            // As the daemon: a picked scope counts only when the request offers it.
            let scopes = RuleSpec::scopes_for_request(&tool, &input, None);
            let spec = match rule {
                Some(picked) if scopes.contains(&picked) => Some(picked),
                Some(_) => {
                    return Err(ClientFailure::new(
                        FailureKind::Invalid,
                        "that rule is not one this request offers",
                    ));
                }
                None => RuleSpec::for_request(&tool, &input, None),
            };
            if choice == PermissionChoice::AllowOnAutomation {
                let invalid = |message: &str| ClientFailure::new(FailureKind::Invalid, message);
                let automation_id = state
                    .automation
                    .automation_of_turn(turn_id)
                    .map(|s| s.id)
                    .ok_or_else(|| {
                        invalid(
                            "only a turn the automation started can allow a command on every run",
                        )
                    })?;
                let entry = match spec.as_ref().and_then(super::automations::demo_entry) {
                    Some(Ok(entry)) => entry,
                    Some(Err(reason)) => return Err(invalid(&reason)),
                    None => {
                        return Err(invalid("only a shell command can be allowed on every run"));
                    }
                };
                state
                    .automation
                    .add_allowed_command(automation_id, &entry)?;
                Self::automation_changed(&mut state, automation_id);
            }
            if let Some(spec) = spec {
                state.chat.add_spec(chat_id, spec);
            }
            state.chat.publish_chat(chat_id);
        }
        Ok(())
    }

    /// `chat.permission.automationOffer`: the demo chat's pending shell prompt, on a turn an automation
    /// started.
    pub(super) fn automation_offer_now(
        &self,
        chat_id: ChatId,
        turn_id: ChatTurnId,
    ) -> Option<ot_client::AutomationGrantOffer> {
        let state = self.state();
        let Some(DemoAsk::Approval { tool, input }) = state.chat.asks.get(&chat_id) else {
            return None;
        };
        if tool != "Bash" {
            return None;
        }
        let automation = state.automation.automation_of_turn(turn_id)?;
        Some(super::automations::demo_offer(automation, tool, input))
    }

    /// `chat.permission.repositoryOffer`: the demo chat's pending prompt, in the repository of
    /// its checkouts.
    pub(super) fn repository_offer_now(
        &self,
        chat_id: ChatId,
    ) -> Option<ot_client::RepositoryGrantOffer> {
        let state = self.state();
        let Some(DemoAsk::Approval { tool, input }) = state.chat.asks.get(&chat_id) else {
            return None;
        };
        let checkouts = state.chat.thread_checkouts(chat_id);
        let found = RepositoryScopes::for_request(tool, input, None, &checkouts)?;
        Some(ot_client::RepositoryGrantOffer {
            repository_id: found.repository_id,
            repository_name: state
                .chat
                .repository_names
                .get(&found.repository_id)
                .cloned()
                .unwrap_or_default(),
            default_scope: u32::try_from(found.default_scope).unwrap_or_default(),
            scopes: found.scopes,
        })
    }

    /// `repository.rules.list`.
    pub(super) fn repository_rules_now(&self, repository_id: RepositoryId) -> Vec<RepositoryRule> {
        self.state()
            .chat
            .repository_rules
            .iter()
            .filter(|rule| rule.repository_id == repository_id)
            .cloned()
            .collect()
    }

    /// `repository.rules.revoke`.
    pub(super) fn repository_rules_revoke_now(
        &self,
        repository_id: RepositoryId,
        rule_id: RepositoryRuleId,
    ) -> Fallible<()> {
        let mut state = self.state();
        let rules = &mut state.chat.repository_rules;
        let before = rules.len();
        rules.retain(|rule| rule.id != rule_id || rule.repository_id != repository_id);
        if rules.len() == before {
            return Err(ClientFailure::new(FailureKind::NotFound, "rule not found"));
        }
        Ok(())
    }

    /// `chat.rules.revoke`.
    pub(super) fn chat_rules_revoke_now(
        &self,
        chat_id: ChatId,
        rule_id: ChatRuleId,
    ) -> Fallible<()> {
        let mut state = self.state();
        let rules = state.chat.rules.entry(chat_id).or_default();
        let before = rules.len();
        rules.retain(|rule| rule.id != rule_id);
        if rules.len() == before {
            return Err(ClientFailure::new(FailureKind::NotFound, "rule not found"));
        }
        state.chat.publish_chat(chat_id);
        Ok(())
    }

    pub(super) fn chat_cancel_now(&self, chat_id: ChatId) -> Fallible<Option<ChatTurn>> {
        let mut state = self.state();
        let Some(turn) = state
            .chat
            .turns
            .iter_mut()
            .find(|t| t.chat_id == chat_id && ChatState::is_open(t))
        else {
            return Ok(None);
        };
        if turn.status == TurnStatus::Queued {
            turn.status = TurnStatus::Cancelled;
        } else if turn.cancel_requested_at.is_none() {
            turn.cancel_requested_at = Some(UnixMillis::now());
        }
        let turn = turn.clone();
        state.chat.update_turn(&turn);
        state.chat.publish_chat(chat_id);
        Ok(Some(turn))
    }

    fn waiting_turn(chat: &mut ChatState, turn_id: ChatTurnId) -> Fallible<&mut ChatTurn> {
        chat.turn_mut(turn_id)
            .filter(|t| t.status == TurnStatus::Queued && t.job_id.is_none())
            .ok_or_else(|| {
                ClientFailure::new(FailureKind::Other, "the turn has started or is about to")
            })
    }

    pub(super) fn chat_queue_edit_now(
        &self,
        turn_id: ChatTurnId,
        edit: TurnEdit,
    ) -> Fallible<ChatTurn> {
        let mut state = self.state();
        let turn = Self::waiting_turn(&mut state.chat, turn_id)?;
        if let Some(prompt) = edit.prompt {
            turn.prompt = prompt;
        }
        let turn = turn.clone();
        state.chat.update_turn(&turn);
        Ok(turn)
    }

    pub(super) fn chat_queue_remove_now(&self, turn_id: ChatTurnId) -> Fallible<()> {
        let mut state = self.state();
        let chat_id = Self::waiting_turn(&mut state.chat, turn_id)?.chat_id;
        state.chat.turns.retain(|t| t.id != turn_id);
        state
            .chat
            .append(chat_id, None, "turnRemoved", json!({ "turnId": turn_id }));
        Ok(())
    }

    /// Mark the waiting message as going into the running turn. No agent runs here to take it.
    pub(super) fn chat_steer_now(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        let mut state = self.state();
        let turn = Self::waiting_turn(&mut state.chat, turn_id)?;
        turn.steering = true;
        Ok(turn.clone())
    }

    pub(super) fn chat_queue_send_now_now(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        let (turn, chat_id, idle) = {
            let mut state = self.state();
            let turn = Self::waiting_turn(&mut state.chat, turn_id)?;
            turn.job_id = Some(JobId::new_v7());
            let turn = turn.clone();
            let chat_id = turn.chat_id;
            // Ask the turn in flight to stop; the next one then runs.
            let mut idle = true;
            if let Some(open) = state
                .chat
                .turns
                .iter_mut()
                .find(|t| t.chat_id == chat_id && t.id != turn_id && ChatState::is_open(t))
            {
                idle = false;
                if open.cancel_requested_at.is_none() {
                    open.cancel_requested_at = Some(UnixMillis::now());
                }
                let open = open.clone();
                state.chat.update_turn(&open);
            }
            state.chat.update_turn(&turn);
            state.chat.publish_chat(chat_id);
            (turn, chat_id, idle)
        };
        if idle {
            self.start_next(chat_id);
        }
        Ok(turn)
    }

    pub(super) fn subscribe_chat_now(
        &self,
        chat_id: ChatId,
        since: Option<i64>,
    ) -> Fallible<ChatStream> {
        let (tx, rx) = mpsc::unbounded_channel();
        let live = {
            let mut state = self.state();
            let chat = &mut state.chat;
            if !chat.chats.iter().any(|c| c.id == chat_id) {
                return Err(ClientFailure::new(FailureKind::NotFound, "chat not found"));
            }
            if let Some(since) = since {
                for event in chat
                    .events
                    .iter()
                    .filter(|e| e.chat_id == chat_id && e.id > since)
                {
                    let _ = tx.send(ChatStreamEvent::Event {
                        event: event.clone(),
                    });
                }
            }
            if let Some((turn_id, text)) = chat
                .turns
                .iter()
                .filter(|t| t.chat_id == chat_id && t.status == TurnStatus::Running)
                .find_map(|t| chat.live_text.get(&t.id).map(|text| (t.id, text.clone())))
            {
                let _ = tx.send(ChatStreamEvent::Snapshot {
                    chat_id,
                    turn_id,
                    text,
                });
            }
            chat.chat_watchers.push((chat_id, tx));
            chat.turns
                .iter()
                .find(|t| t.chat_id == chat_id && chat.pending_live.contains(&t.id))
                .map(|t| t.id)
        };
        if let Some(turn_id) = live {
            self.state().chat.pending_live.remove(&turn_id);
            let daemon = self.clone();
            tokio::spawn(async move { daemon.simulate_chat_turn(chat_id, turn_id, true).await });
        }
        Ok(rx)
    }

    pub(super) fn subscribe_chat_list_now(&self) -> ChatListStream {
        let (tx, rx) = mpsc::unbounded_channel();
        self.state().chat.list_watchers.push(tx);
        rx
    }

    /// End the live streams (the daemon went unreachable).
    pub(super) fn drop_chat_watchers(&self) {
        let mut state = self.state();
        state.chat.list_watchers.clear();
        state.chat.chat_watchers.clear();
    }

    /// Run the chat's next turn: one sent with Send now, else the oldest waiting one if the last
    /// turn completed (a failed or stopped one pauses the queue).
    fn start_next(&self, chat_id: ChatId) {
        let next = {
            let mut state = self.state();
            let chat = &mut state.chat;
            if chat.running(chat_id) {
                return;
            }
            let mut turns: Vec<&ChatTurn> =
                chat.turns.iter().filter(|t| t.chat_id == chat_id).collect();
            turns.sort_by_key(|t| t.seq);
            let forced = turns
                .iter()
                .find(|t| t.status == TurnStatus::Queued && t.job_id.is_some())
                .map(|t| t.id);
            let after_ok = turns
                .iter()
                .rev()
                .find(|t| t.status != TurnStatus::Queued)
                .is_none_or(|t| t.status == TurnStatus::Completed);
            let waiting = turns
                .iter()
                .find(|t| t.status == TurnStatus::Queued && t.job_id.is_none())
                .map(|t| t.id);
            forced
                .or_else(|| waiting.filter(|_| after_ok))
                .inspect(|turn_id| {
                    let turn_id = *turn_id;
                    if let Some(turn) = chat.turn_mut(turn_id) {
                        turn.job_id.get_or_insert_with(JobId::new_v7);
                        turn.status = TurnStatus::Running;
                        turn.started_at = Some(UnixMillis::now());
                        let turn = turn.clone();
                        chat.update_turn(&turn);
                    }
                    chat.publish_chat(chat_id);
                })
        };
        if let Some(turn_id) = next {
            let daemon = self.clone();
            tokio::spawn(async move { daemon.simulate_chat_turn(chat_id, turn_id, false).await });
        }
    }

    /// Whether the turn was asked to stop; if so, settle it `CANCELLED`.
    fn stop_if_asked(&self, chat_id: ChatId, turn_id: ChatTurnId) -> bool {
        let mut state = self.state();
        let chat = &mut state.chat;
        let Some(turn) = chat.turn_mut(turn_id) else {
            return true;
        };
        if turn.cancel_requested_at.is_none() {
            return false;
        }
        turn.status = TurnStatus::Cancelled;
        turn.finished_at = Some(UnixMillis::now());
        let turn = turn.clone();
        chat.live_text.remove(&turn_id);
        chat.update_turn(&turn);
        if let Some(c) = chat.chats.iter_mut().find(|c| c.id == chat_id) {
            c.updated_at = UnixMillis::now();
        }
        chat.publish_chat(chat_id);
        drop(state);
        self.start_next(chat_id);
        true
    }

    /// A simulated turn: thinking, tool calls, streamed text, the stored reply and a cost. With
    /// `continuing`, a seeded turn that was already mid-way picks up at its open tool call.
    async fn simulate_chat_turn(self, chat_id: ChatId, turn_id: ChatTurnId, continuing: bool) {
        let step = Duration::from_millis(self.inner.chat_step_ms.load(Ordering::SeqCst));
        let prompt = {
            let mut state = self.state();
            let chat = &mut state.chat;
            let Some(turn) = chat.turn_mut(turn_id) else {
                return;
            };
            turn.status = TurnStatus::Running;
            turn.started_at.get_or_insert_with(UnixMillis::now);
            let turn = turn.clone();
            if !continuing {
                chat.update_turn(&turn);
                chat.agent(
                    chat_id,
                    turn_id,
                    "sessionStarted",
                    json!({"sessionId": format!("demo-{turn_id}"), "model": "opus"}),
                );
            }
            chat.publish_chat(chat_id);
            turn.prompt
        };
        let reply = format!(
            "Here is a short take on **{}**.\n\n- It is a demo reply, streamed in pieces\n- Stop me any time with the Stop button\n\n```rust\nlet answer = 42;\n```",
            prompt.trim_end_matches('?')
        );
        if continuing {
            tokio::time::sleep(step * 4).await;
            if self.stop_if_asked(chat_id, turn_id) {
                return;
            }
            self.state().chat.agent(
                chat_id,
                turn_id,
                "toolResult",
                json!({"id": "live1", "output": "pub struct Cursor(String);", "isError": false}),
            );
        } else {
            let calls: [(&str, &str, Value); 2] = [
                (
                    "Read",
                    "t1",
                    json!({"file_path": "crates/app-core/src/lib.rs"}),
                ),
                ("Grep", "t2", json!({"pattern": "TODO", "path": "crates"})),
            ];
            self.state().chat.agent(
                chat_id,
                turn_id,
                "thinking",
                json!({"text": "Let me look at the code before answering."}),
            );
            for (name, call, input) in calls {
                tokio::time::sleep(step * 2).await;
                if self.stop_if_asked(chat_id, turn_id) {
                    return;
                }
                self.state().chat.agent(
                    chat_id,
                    turn_id,
                    "toolCall",
                    json!({"id": call, "name": name, "input": input}),
                );
                tokio::time::sleep(step * 2).await;
                if self.stop_if_asked(chat_id, turn_id) {
                    return;
                }
                self.state().chat.agent(
                    chat_id,
                    turn_id,
                    "toolResult",
                    json!({"id": call, "output": "ok", "isError": false}),
                );
            }
        }
        let already = self
            .state()
            .chat
            .live_text
            .get(&turn_id)
            .map_or(0, |text| text.chars().count());
        let chars: Vec<char> = reply.chars().collect();
        let mut at = already.min(chars.len());
        while at < chars.len() {
            tokio::time::sleep(step).await;
            if self.stop_if_asked(chat_id, turn_id) {
                return;
            }
            let end = (at + 14).min(chars.len());
            let piece: String = chars[at..end].iter().collect();
            self.state().chat.delta(chat_id, turn_id, &piece);
            at = end;
        }
        tokio::time::sleep(step).await;
        if self.stop_if_asked(chat_id, turn_id) {
            return;
        }
        {
            let mut state = self.state();
            let chat = &mut state.chat;
            chat.live_text.remove(&turn_id);
            chat.agent(chat_id, turn_id, "text", json!({"text": reply}));
            chat.agent(
                chat_id,
                turn_id,
                "finished",
                json!({"outcome": {"status": "success"}, "costUsd": 0.07, "turns": 3}),
            );
            if let Some(turn) = chat.turn_mut(turn_id) {
                turn.status = TurnStatus::Completed;
                turn.cost_usd = Some(0.07);
                turn.finished_at = Some(UnixMillis::now());
                let turn = turn.clone();
                chat.update_turn(&turn);
            }
            if let Some(c) = chat.chats.iter_mut().find(|c| c.id == chat_id) {
                c.updated_at = UnixMillis::now();
                c.unread = true;
            }
            chat.publish_chat(chat_id);
        }
        self.start_next(chat_id);
    }
}

#[cfg(test)]
impl MemoryDaemon {
    /// The demo's chat rows seeded at `now`, in list order, for grouping tests.
    pub(crate) fn demo_chat_items_at(now: i64) -> Vec<ChatListItem> {
        let daemon = Self::empty();
        daemon.seed_chats_at(now);
        let state = daemon.state();
        let chat = &state.chat;
        let mut chats: Vec<&Chat> = chat
            .chats
            .iter()
            .filter(|c| in_view(c, ChatListKind::Active))
            .collect();
        chats.sort_by_key(|c| sort_key(c, ChatListKind::Active, ChatSort::Updated));
        chats.iter().filter_map(|c| chat.item(c.id)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::Demo;

    fn session(title: &str) -> anyhow::Result<ChatSession> {
        let daemon = MemoryDaemon::new(Demo::default());
        let chat_id = daemon
            .state()
            .chat
            .chats
            .iter()
            .find(|c| c.title.starts_with(title))
            .map(|c| c.id)
            .ok_or_else(|| anyhow::anyhow!("no chat {title}"))?;
        daemon
            .chat_session_now(chat_id)
            .map_err(|e| anyhow::anyhow!("{e:?}"))
    }

    #[test]
    fn the_finished_chat_has_usage_a_big_window_and_a_cost_total() -> anyhow::Result<()> {
        let s = session("Plan the offline cache")?;
        let context = s.context.ok_or_else(|| anyhow::anyhow!("no context"))?;
        assert_eq!(context.window, Some(1_000_000));
        assert_eq!(context.used, Some(365_912));
        assert_eq!(context.usage.map(|u| u.output), Some(1_800));
        assert_eq!(s.cost.last_turn_usd, Some(0.04));
        let total = s
            .cost
            .total_usd
            .ok_or_else(|| anyhow::anyhow!("no total"))?;
        assert!((total - 0.31).abs() < 1e-9);
        assert!(!s.activity.running);
        assert!(s.activity.in_flight.is_empty());
        assert!(!s.settings.full_access_on_primary);
        Ok(())
    }

    #[test]
    fn the_demo_thread_has_rules_that_revoke_and_always_allow_adds_one() -> anyhow::Result<()> {
        let daemon = MemoryDaemon::new(Demo::default());
        let find = |title: &str| {
            daemon
                .state()
                .chat
                .chats
                .iter()
                .find(|c| c.title.starts_with(title))
                .map(|c| c.id)
                .ok_or_else(|| anyhow::anyhow!("no chat {title}"))
        };
        let fix = find("Fix the flaky run screen test")?;
        let session = |id| {
            daemon
                .chat_session_now(id)
                .map_err(|e| anyhow::anyhow!("{e:?}"))
        };
        let listed: Vec<String> = session(fix)?.allowed.iter().map(|r| r.subject()).collect();
        assert_eq!(listed, ["cargo check", "cargo nextest"]);
        // Another thread has none.
        assert!(session(find("Why does keyset paging")?)?.allowed.is_empty());

        let first = session(fix)?.allowed[0].id;
        daemon
            .chat_rules_revoke_now(fix, first)
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(session(fix)?.allowed.len(), 1);
        assert!(daemon.chat_rules_revoke_now(fix, first).is_err());

        // The demo's waiting prompt makes the rule its card shows.
        let asking = find("Run the sqlx migrations")?;
        daemon
            .chat_permission_respond_now(
                asking,
                ChatTurnId::new_v7(),
                PermissionChoice::AlwaysAllow,
                None,
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let rules: Vec<String> = session(asking)?
            .allowed
            .iter()
            .map(|r| r.subject())
            .collect();
        assert_eq!(rules, ["cargo xtask"]);
        Ok(())
    }

    #[test]
    fn the_automation_demo_prompt_offers_and_takes_allow_on_every_run() -> anyhow::Result<()> {
        let daemon = MemoryDaemon::new(Demo::default());
        let (asking, turn) = {
            let state = daemon.state();
            let chat = state
                .chat
                .chats()
                .iter()
                .find(|c| c.title.starts_with("Run the sqlx migrations"))
                .ok_or_else(|| anyhow::anyhow!("no waiting chat"))?;
            let turn = state
                .chat
                .turns()
                .iter()
                .find(|t| t.chat_id == chat.id)
                .ok_or_else(|| anyhow::anyhow!("no turn"))?;
            anyhow::ensure!(chat.automation_id.is_some(), "an automation made it");
            (chat.id, turn.id)
        };
        let offer = daemon
            .automation_offer_now(asking, turn)
            .ok_or_else(|| anyhow::anyhow!("no offer"))?;
        assert_eq!(offer.automation_name, "Release notes");
        let entries: Vec<&str> = offer.scopes.iter().map(|s| s.entry.as_str()).collect();
        assert_eq!(
            entries,
            [
                "cargo xtask sqlx-prepare",
                "cargo xtask sqlx-prepare *",
                "cargo xtask *"
            ]
        );
        // Another turn of the thread (the user's own) is offered nothing.
        assert!(
            daemon
                .automation_offer_now(asking, ChatTurnId::new_v7())
                .is_none()
        );

        let family = offer.scopes[2].rule.clone();
        daemon
            .chat_permission_respond_now(
                asking,
                turn,
                PermissionChoice::AllowOnAutomation,
                Some(family),
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let item = daemon
            .automation_get_now(offer.automation_id)
            .ok_or_else(|| anyhow::anyhow!("automation"))?;
        assert_eq!(item.automation.draft.allowed_commands, ["cargo xtask *"]);
        let rules: Vec<String> = daemon
            .chat_session_now(asking)
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
            .allowed
            .iter()
            .map(|r| r.subject())
            .collect();
        assert_eq!(rules, ["cargo xtask"]);
        Ok(())
    }

    #[test]
    fn the_running_chat_has_one_call_in_flight_since_two_minutes_ago() -> anyhow::Result<()> {
        let s = session("Why does keyset paging")?;
        assert!(s.activity.running);
        assert_eq!(s.activity.finished_tool_calls, 3);
        assert_eq!(s.activity.queued_turns, 1);
        let [call] = s.activity.in_flight.as_slice() else {
            anyhow::bail!("expected one call in flight");
        };
        assert_eq!(call.name, "Bash");
        let age = UnixMillis::now().0 - call.started_at.0;
        assert!((120_000..130_000).contains(&age), "{age}");
        assert!(s.context.and_then(|c| c.used).is_some());
        Ok(())
    }

    #[test]
    fn one_demo_chat_has_full_access_on_a_primary_checkout() -> anyhow::Result<()> {
        let s = session("Spike: sqlite-vec")?;
        assert_eq!(s.settings.access, ChatAccess::FullAccess);
        assert!(s.settings.full_access_on_primary);
        // Chats the demo gives no usage keep the plain window.
        let plain = session("Draft the release notes")?;
        assert_eq!(plain.context.and_then(|c| c.used), None);
        assert!(!plain.settings.full_access_on_primary);
        Ok(())
    }

    #[test]
    fn one_thread_was_compacted_and_a_clear_or_restart_begins_the_next_session()
    -> anyhow::Result<()> {
        let daemon = MemoryDaemon::new(Demo::default());
        let (compacted, sessions) = {
            let state = daemon.state();
            let (id, sessions) = state
                .chat
                .sessions
                .iter()
                .next()
                .ok_or_else(|| anyhow::anyhow!("no compacted thread"))?;
            (*id, sessions.clone())
        };
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].end_reason, Some(AgentSessionEnd::Compacted));
        assert!(sessions[1].summary.is_some());

        let change = daemon
            .chat_next_session_now(compacted, AgentSessionEnd::Cleared)
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        assert_eq!(change.started.seq, 3);
        assert_eq!(change.started.session_id, None);
        // With no session left, there is nothing to restart.
        assert!(
            daemon
                .chat_next_session_now(compacted, AgentSessionEnd::Restarted)
                .is_err()
        );
        Ok(())
    }
}
