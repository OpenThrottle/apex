//! Settings › Connected agents (OT plan 01a23a7f): the outside agents that reach OpenThrottle
//! through `ot-mcp`, each with its own token and access tier, and a guided setup for adding one.
//! A sub-model of the settings screen, built like [`crate::local_models_settings`].
//!
//! The setup guide covers Claude Code and Codex (`ot mcp install`, which issues and registers a
//! scoped token), MCP clients that connect over HTTP (`ot-mcp --http` and a browser sign-in), any
//! other client (a token made here and shown once), and says plainly that ChatGPT cannot connect.
//!
//! Each connected agent shows its tier (changed in place: its open connections close and come back
//! with the new tier), when it was last used, when its token lapses, a connection test, and revoke.
//! A token made here can be renewed here; Claude Code and Codex renew through `ot mcp install`, and
//! an HTTP client signs in again by itself.
//!
//! The connection test cannot sign in as the agent (otd keeps only a hash of its token), so it
//! watches for the agent to use its token: it rereads the list until the agent's "last used" falls
//! inside the test, or gives up after [`TEST_TIMEOUT`]. otd records a use at most once a minute, so
//! a use up to a minute before the test started also counts.
//!
//! Every method behind this page is local-only on otd: a phone shows why and loads nothing. A token
//! is shown once and never prints in `Debug` output.

use std::fmt;
use std::time::Duration;

use ot_client::domain::{AgentClient, AgentClientId, AgentClientKind, AgentTier};
use ot_client::{IssuedAgentClient, NewAgentClient};

use crate::app::toasts::copy_text_effects;
use crate::automations::relative_time;
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;

/// What the page is for, under its title.
const EXPLANATION: &str = "Agents outside OpenThrottle, such as Claude Code and Codex, can read and update your plans, tasks and chats. Each one signs in with its own token, and you choose what it may do.";

/// The section's id: what a deep link scrolls to.
pub const ANCHOR: &str = "settings-connected-agents";

/// Where `ot-mcp --http` is suggested to listen.
const HTTP_BIND: &str = "127.0.0.1:7422";

/// How often the list is reread while a connection test waits.
pub const TEST_POLL: Duration = Duration::from_secs(2);

/// How long a connection test waits for the agent to connect.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// otd rewrites "last used" at most this often, so a use this long before a test still counts.
const LAST_USED_GRANULARITY_MS: i64 = 60_000;

/// What the setup guide can set up. `id` is what [`AgentClientsInput::SetSetup`] takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Setup {
    #[default]
    ClaudeCode,
    Codex,
    Http,
    Other,
    ChatGpt,
}

impl Setup {
    const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Http,
        Self::Other,
        Self::ChatGpt,
    ];

    const fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claudeCode",
            Self::Codex => "codex",
            Self::Http => "http",
            Self::Other => "other",
            Self::ChatGpt => "chatgpt",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Http => "HTTP client",
            Self::Other => "Other",
            Self::ChatGpt => "ChatGPT",
        }
    }

    fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setup| setup.id() == id)
    }
}

/// What the user did on the page.
#[derive(Clone, PartialEq, Eq)]
pub enum AgentClientsInput {
    /// Read the list again.
    Refresh,
    /// A client was picked in the setup guide: `claudeCode`, `codex`, `http`, `other` or `chatgpt`.
    SetSetup { id: String },
    /// A tier was picked in the setup guide: `readOnly`, `launch` or `full`.
    SetSetupTier { tier: String },
    /// The name typed for another client.
    SetName { text: String },
    /// Copy the setup guide's command.
    CopyCommand,
    /// Make a token for the other client named in the guide.
    Create,
    /// Copy the token on show.
    CopyToken,
    /// Hide the token on show; it cannot be shown again.
    DismissToken,
    /// A connected agent's tier was changed.
    SetTier { id: String, tier: String },
    /// Give a connected agent a new token; the old one stops working.
    Renew { id: String },
    /// "Revoke" was tapped: ask first.
    Revoke { id: String },
    /// The revoke was confirmed.
    ConfirmRevoke,
    /// The revoke was called off.
    CancelRevoke,
    /// Wait for the agent to connect.
    Test { id: String },
    /// Stop waiting.
    StopTest,
    /// Copy a row's hint command (`ot mcp install …`).
    CopyHint { id: String },
}

// By hand so a typed name is the only text shown, never a token.
impl fmt::Debug for AgentClientsInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refresh => f.write_str("Refresh"),
            Self::SetSetup { id } => write!(f, "SetSetup({id})"),
            Self::SetSetupTier { tier } => write!(f, "SetSetupTier({tier})"),
            Self::SetName { text } => write!(f, "SetName({text:?})"),
            Self::CopyCommand => f.write_str("CopyCommand"),
            Self::Create => f.write_str("Create"),
            Self::CopyToken => f.write_str("CopyToken"),
            Self::DismissToken => f.write_str("DismissToken"),
            Self::SetTier { id, tier } => write!(f, "SetTier({id}, {tier})"),
            Self::Renew { id } => write!(f, "Renew({id})"),
            Self::Revoke { id } => write!(f, "Revoke({id})"),
            Self::ConfirmRevoke => f.write_str("ConfirmRevoke"),
            Self::CancelRevoke => f.write_str("CancelRevoke"),
            Self::Test { id } => write!(f, "Test({id})"),
            Self::StopTest => f.write_str("StopTest"),
            Self::CopyHint { id } => write!(f, "CopyHint({id})"),
        }
    }
}

/// What can happen to the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The page came on screen: read the list.
    Opened,
    /// The page went off screen: a connection test stops.
    Left,
    Input(AgentClientsInput),
    /// The list arrived, with the browser sign-in address (`None` when otd has it off).
    /// `generation` is the test poll it belongs to (0 for a plain load).
    Loaded {
        generation: u64,
        clients: Vec<AgentClient>,
        issuer: Option<String>,
    },
    LoadFailed(ClientFailure),
    /// A token was made for the other client.
    Created(IssuedAgentClient),
    /// A tier change was saved.
    TierSet(AgentClient),
    /// A token was renewed.
    Renewed(IssuedAgentClient),
    /// An agent was revoked.
    Revoked(AgentClientId),
    /// A change to `id` (or a create, when `None`) failed.
    ChangeFailed {
        id: Option<AgentClientId>,
        failure: ClientFailure,
    },
}

/// One choice in a picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChoiceView {
    pub id: String,
    pub label: String,
    /// What it means, under the label (tiers only).
    pub detail: Option<String>,
    pub selected: bool,
}

/// The setup guide for the client picked in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentSetupView {
    /// Claude Code, Codex, HTTP client, Other, ChatGPT.
    pub choices: Vec<AgentChoiceView>,
    /// The tiers to pick from; empty when the client picks its own (HTTP) or cannot connect.
    pub tiers: Vec<AgentChoiceView>,
    /// The steps, in order, as final copy.
    pub steps: Vec<String>,
    /// A command to run, with a Copy button.
    pub command: Option<String>,
    /// Why this client cannot connect, shown instead of steps.
    pub unavailable: Option<String>,
    /// The name field (other clients).
    pub show_name: bool,
    pub name: String,
    pub name_placeholder: String,
    /// "Create token" (other clients).
    pub show_create: bool,
    pub can_create: bool,
    pub creating: bool,
}

/// A token on show, once: just made or renewed.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedTokenView {
    /// "Token for Zed".
    pub title: String,
    pub token: String,
    /// What to do with it.
    pub note: String,
}

impl fmt::Debug for IssuedTokenView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedTokenView")
            .field("title", &self.title)
            .field("token", &"<redacted>")
            .field("note", &self.note)
            .finish()
    }
}

/// A connection test's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTestView {
    /// Still waiting.
    pub running: bool,
    /// It connected.
    pub ok: bool,
    pub text: String,
}

/// A connected agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentClientRowView {
    pub id: String,
    pub name: String,
    /// "Claude Code · Last used 2 h ago · Expires in 30 d".
    pub detail: String,
    pub expired: bool,
    pub tone: Tone,
    pub tiers: Vec<AgentChoiceView>,
    /// How to sign it in again, when its token has lapsed (or will not renew here).
    pub hint: Option<String>,
    /// A command in the hint, with a Copy button.
    pub hint_command: Option<String>,
    pub can_renew: bool,
    pub can_test: bool,
    pub can_change: bool,
    /// The revoke is waiting for a confirmation; this is the question.
    pub confirm_revoke: Option<String>,
    /// A change to it is in flight.
    pub busy: bool,
    pub test: Option<AgentTestView>,
    pub error: Option<String>,
}

/// The page, ready to draw. Every string is final copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentClientsSettingsView {
    /// The section's id ([`ANCHOR`]).
    pub anchor: String,
    pub title: String,
    pub explanation: String,
    /// Why nothing here can be shown or changed (a phone), shown instead of the page.
    pub unavailable: Option<String>,
    pub setup: AgentSetupView,
    pub issued: Option<IssuedTokenView>,
    pub loaded: bool,
    pub clients: Vec<AgentClientRowView>,
    /// Shown instead of an empty list.
    pub empty_message: String,
    pub refreshing: bool,
    pub can_refresh: bool,
    pub disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// A token, kept out of `Debug`.
#[derive(Clone)]
struct Issued {
    name: String,
    token: String,
    renewed: bool,
}

impl fmt::Debug for Issued {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Issued")
            .field("name", &self.name)
            .field("renewed", &self.renewed)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Waiting,
    Connected,
    TimedOut,
}

#[derive(Clone, Debug)]
struct Test {
    id: AgentClientId,
    generation: u64,
    started_ms: i64,
    outcome: Outcome,
}

#[derive(Debug, Default)]
pub struct AgentClientsSettings {
    clock: Clock,
    online: bool,
    read_only: Option<String>,
    clients: Option<Vec<AgentClient>>,
    /// The browser sign-in address; `None` until loaded, `Some(None)` when otd has it off.
    issuer: Option<Option<String>>,
    loading: bool,
    setup: Setup,
    setup_tier: Option<AgentTier>,
    name: String,
    creating: bool,
    issued: Option<Issued>,
    /// Agents with a change in flight.
    busy: Vec<AgentClientId>,
    confirming: Option<AgentClientId>,
    test: Option<Test>,
    generation: u64,
    /// The last failure, and the agent it was about.
    error: Option<(Option<AgentClientId>, String)>,
}

/// The tier the guide starts on: enough to work, not enough to delete.
const DEFAULT_TIER: AgentTier = AgentTier::Launch;

const fn tier_detail(tier: AgentTier) -> &'static str {
    match tier {
        AgentTier::ReadOnly => "Read plans, tasks, chats and notes. Change nothing.",
        AgentTier::Launch => "Also create and update plans, tasks and notes, and start chats.",
        AgentTier::Full => "Also create automations and delete things.",
    }
}

fn tiers(selected: AgentTier) -> Vec<AgentChoiceView> {
    AgentTier::ALL
        .into_iter()
        .map(|tier| AgentChoiceView {
            id: tier.as_str().to_owned(),
            label: tier.display_name().to_owned(),
            detail: Some(tier_detail(tier).to_owned()),
            selected: tier == selected,
        })
        .collect()
}

const fn kind_label(kind: AgentClientKind) -> &'static str {
    match kind {
        AgentClientKind::ClaudeCode => "Claude Code",
        AgentClientKind::Codex => "Codex",
        AgentClientKind::Http => "Signed in from the browser",
        AgentClientKind::Other => "Token made here",
    }
}

/// `ot mcp install`'s name for a client that it sets up.
const fn cli_client(kind: AgentClientKind) -> Option<&'static str> {
    match kind {
        AgentClientKind::ClaudeCode => Some("claude"),
        AgentClientKind::Codex => Some("codex"),
        AgentClientKind::Http | AgentClientKind::Other => None,
    }
}

fn install_command(client: &str, tier: AgentTier) -> String {
    let tier = match tier {
        AgentTier::ReadOnly => "read-only",
        AgentTier::Launch => "launch",
        AgentTier::Full => "full",
    };
    format!("ot mcp install --client {client} --tier {tier}")
}

impl AgentClientsSettings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.creating = false;
            self.busy.clear();
            self.stop_test();
        }
    }

    /// Nothing here works from this app, for `reason` (a phone: otd answers these locally only).
    pub(crate) fn set_read_only(&mut self, reason: Option<String>) {
        self.read_only = reason.map(|_| {
            "Connected agents are managed in OpenThrottle on the Mac that runs it.".to_owned()
        });
    }

    fn can_act(&self) -> bool {
        self.online && self.read_only.is_none()
    }

    fn find(&self, id: AgentClientId) -> Option<&AgentClient> {
        self.clients.as_ref()?.iter().find(|c| c.id == id)
    }

    fn parse_id(&self, id: &str) -> Option<AgentClientId> {
        let id = id.parse().ok()?;
        self.find(id).map(|c| c.id)
    }

    fn stop_test(&mut self) {
        self.generation += 1;
        if let Some(test) = &mut self.test
            && test.outcome == Outcome::Waiting
        {
            self.test = None;
        }
    }

    fn load(&mut self, delay: Duration, generation: u64) -> Vec<Effect> {
        if !self.can_act() {
            return Vec::new();
        }
        if generation == 0 {
            self.loading = true;
        }
        vec![Effect::LoadAgentClients { delay, generation }]
    }

    fn fail(&mut self, id: Option<AgentClientId>, failure: ClientFailure) {
        if let Some(id) = id {
            self.busy.retain(|b| *b != id);
        } else {
            self.creating = false;
        }
        if !failure.is_unreachable() {
            self.error = Some((id, failure.message));
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => self.load(Duration::ZERO, 0),
            Event::Left => {
                self.stop_test();
                self.confirming = None;
                Vec::new()
            }
            Event::Loaded {
                generation,
                clients,
                issuer,
            } => {
                if generation == 0 {
                    self.loading = false;
                }
                self.clients = Some(clients);
                self.issuer = Some(issuer);
                if generation == 0 && self.error.as_ref().is_some_and(|(id, _)| id.is_none()) {
                    self.error = None;
                }
                self.advance_test(generation)
            }
            Event::LoadFailed(failure) => {
                self.loading = false;
                if !failure.is_unreachable() {
                    self.error = Some((None, failure.message));
                }
                Vec::new()
            }
            Event::Created(issued) => {
                self.creating = false;
                self.name.clear();
                self.error = None;
                self.issued = Some(Issued {
                    name: issued.client.name.clone(),
                    token: issued.token,
                    renewed: false,
                });
                self.upsert(issued.client);
                Vec::new()
            }
            Event::TierSet(client) => {
                self.busy.retain(|b| *b != client.id);
                self.error = None;
                self.upsert(client);
                Vec::new()
            }
            Event::Renewed(issued) => {
                self.busy.retain(|b| *b != issued.client.id);
                self.error = None;
                self.issued = Some(Issued {
                    name: issued.client.name.clone(),
                    token: issued.token,
                    renewed: true,
                });
                self.upsert(issued.client);
                Vec::new()
            }
            Event::Revoked(id) => {
                self.busy.retain(|b| *b != id);
                if let Some(clients) = &mut self.clients {
                    clients.retain(|c| c.id != id);
                }
                if self.test.as_ref().is_some_and(|t| t.id == id) {
                    self.stop_test();
                    self.test = None;
                }
                Vec::new()
            }
            Event::ChangeFailed { id, failure } => {
                self.fail(id, failure);
                Vec::new()
            }
            Event::Input(input) => self.input(input),
        }
    }

    fn upsert(&mut self, client: AgentClient) {
        let clients = self.clients.get_or_insert_with(Vec::new);
        match clients.iter_mut().find(|c| c.id == client.id) {
            Some(row) => *row = client,
            None => clients.push(client),
        }
    }

    /// A list arrived while a test waits: did the agent connect?
    fn advance_test(&mut self, generation: u64) -> Vec<Effect> {
        let now = self.clock.now_ms();
        let Some(test) = &self.test else {
            return Vec::new();
        };
        if test.outcome != Outcome::Waiting || test.generation != generation || generation == 0 {
            return Vec::new();
        }
        let (id, started) = (test.id, test.started_ms);
        let connected = self
            .find(id)
            .and_then(|c| c.last_used_at)
            .is_some_and(|used| used.0 >= started - LAST_USED_GRANULARITY_MS);
        let outcome = if connected {
            Outcome::Connected
        } else if self.find(id).is_none() {
            // Revoked from somewhere else while the test waited.
            self.test = None;
            return Vec::new();
        } else if now - started >= i64::try_from(TEST_TIMEOUT.as_millis()).unwrap_or(i64::MAX) {
            Outcome::TimedOut
        } else {
            return self.load(TEST_POLL, generation);
        };
        if let Some(test) = &mut self.test {
            test.outcome = outcome;
        }
        Vec::new()
    }

    fn input(&mut self, input: AgentClientsInput) -> Vec<Effect> {
        match input {
            AgentClientsInput::Refresh => return self.load(Duration::ZERO, 0),
            AgentClientsInput::SetSetup { id } => {
                if let Some(setup) = Setup::parse(&id) {
                    self.setup = setup;
                }
            }
            AgentClientsInput::SetSetupTier { tier } => {
                if let Ok(tier) = tier.parse() {
                    self.setup_tier = Some(tier);
                }
            }
            AgentClientsInput::SetName { text } => self.name = text,
            AgentClientsInput::CopyCommand => {
                if let Some(text) = self.setup_command() {
                    return copy_text_effects(text, "command");
                }
            }
            AgentClientsInput::Create => {
                if !self.can_create() {
                    return Vec::new();
                }
                self.creating = true;
                self.error = None;
                return vec![Effect::IssueAgentClient {
                    client: NewAgentClient {
                        name: self.name.trim().to_owned(),
                        kind: AgentClientKind::Other,
                        tier: self.setup_tier(),
                    },
                }];
            }
            AgentClientsInput::CopyToken => {
                if let Some(issued) = &self.issued {
                    return copy_text_effects(issued.token.clone(), "token");
                }
            }
            AgentClientsInput::DismissToken => self.issued = None,
            AgentClientsInput::SetTier { id, tier } => {
                let (Some(id), Ok(tier)) = (self.parse_id(&id), tier.parse::<AgentTier>()) else {
                    return Vec::new();
                };
                if !self.can_act() || self.busy.contains(&id) {
                    return Vec::new();
                }
                if self.find(id).is_some_and(|c| c.tier == tier) {
                    return Vec::new();
                }
                self.busy.push(id);
                self.error = None;
                return vec![Effect::SetAgentClientTier { id, tier }];
            }
            AgentClientsInput::Renew { id } => {
                let Some(id) = self.parse_id(&id) else {
                    return Vec::new();
                };
                let renewable = self
                    .find(id)
                    .is_some_and(|c| c.kind == AgentClientKind::Other);
                if !self.can_act() || !renewable || self.busy.contains(&id) {
                    return Vec::new();
                }
                self.busy.push(id);
                self.error = None;
                return vec![Effect::RenewAgentClient { id }];
            }
            AgentClientsInput::Revoke { id } => {
                if self.can_act() {
                    self.confirming = self.parse_id(&id);
                }
            }
            AgentClientsInput::CancelRevoke => self.confirming = None,
            AgentClientsInput::ConfirmRevoke => {
                let Some(id) = self.confirming.take() else {
                    return Vec::new();
                };
                if !self.can_act() || self.busy.contains(&id) {
                    return Vec::new();
                }
                self.busy.push(id);
                self.error = None;
                return vec![Effect::RevokeAgentClient { id }];
            }
            AgentClientsInput::Test { id } => {
                let Some(id) = self.parse_id(&id) else {
                    return Vec::new();
                };
                if !self.can_act() {
                    return Vec::new();
                }
                self.generation += 1;
                self.test = Some(Test {
                    id,
                    generation: self.generation,
                    started_ms: self.clock.now_ms(),
                    outcome: Outcome::Waiting,
                });
                return self.load(Duration::ZERO, self.generation);
            }
            AgentClientsInput::StopTest => {
                self.stop_test();
                self.test = None;
            }
            AgentClientsInput::CopyHint { id } => {
                if let Some(text) = self
                    .parse_id(&id)
                    .and_then(|id| self.find(id))
                    .and_then(|c| Some(install_command(cli_client(c.kind)?, c.tier)))
                {
                    return copy_text_effects(text, "command");
                }
            }
        }
        Vec::new()
    }

    fn setup_tier(&self) -> AgentTier {
        self.setup_tier.unwrap_or(DEFAULT_TIER)
    }

    fn can_create(&self) -> bool {
        self.can_act()
            && self.setup == Setup::Other
            && !self.creating
            && !self.name.trim().is_empty()
            && self.name.trim().chars().count() <= ot_client::domain::AGENT_CLIENT_NAME_MAX
    }

    fn setup_command(&self) -> Option<String> {
        match self.setup {
            Setup::ClaudeCode => Some(install_command("claude", self.setup_tier())),
            Setup::Codex => Some(install_command("codex", self.setup_tier())),
            Setup::Http if self.sign_in_off() => None,
            Setup::Http => Some(format!("ot-mcp --http {HTTP_BIND}")),
            Setup::Other | Setup::ChatGpt => None,
        }
    }

    fn sign_in_off(&self) -> bool {
        matches!(self.issuer, Some(None))
    }

    fn setup_view(&self) -> AgentSetupView {
        let setup = self.setup;
        let choices = Setup::ALL
            .into_iter()
            .map(|s| AgentChoiceView {
                id: s.id().to_owned(),
                label: s.label().to_owned(),
                detail: None,
                selected: s == setup,
            })
            .collect();
        let (steps, unavailable): (Vec<String>, Option<String>) = match setup {
            Setup::ClaudeCode | Setup::Codex => {
                let name = setup.label();
                (
                    vec![
                        format!("Pick what {name} may do."),
                        format!("Run this command in Terminal. It gives {name} its own token and adds OpenThrottle to its MCP servers."),
                        format!("Start a new {name} session, then use Test connection on {name} below."),
                    ],
                    None,
                )
            }
            Setup::Http if self.sign_in_off() => (
                Vec::new(),
                Some("Browser sign-in is turned off for this daemon, so HTTP clients can't connect. Start otd without --sign-in off to use one.".to_owned()),
            ),
            Setup::Http => (
                vec![
                    "For MCP clients that connect over HTTP rather than starting ot-mcp themselves. Run this command in Terminal and keep it running.".to_owned(),
                    format!("Add http://{HTTP_BIND}/mcp to the client as an MCP server."),
                    "The client opens a page in your browser. Pick what it may do there, then allow it.".to_owned(),
                ],
                None,
            ),
            Setup::Other => (
                vec![
                    "Name the client and pick what it may do.".to_owned(),
                    "Create a token, then set OT_MCP_TOKEN to it where the client starts ot-mcp.".to_owned(),
                ],
                None,
            ),
            Setup::ChatGpt => (
                Vec::new(),
                Some("ChatGPT can't connect to OpenThrottle. It reaches MCP servers only over the internet, and OpenThrottle stays on this Mac.".to_owned()),
            ),
        };
        let picks_tier = matches!(setup, Setup::ClaudeCode | Setup::Codex | Setup::Other);
        AgentSetupView {
            choices,
            tiers: if picks_tier {
                tiers(self.setup_tier())
            } else {
                Vec::new()
            },
            steps,
            command: self.setup_command(),
            unavailable,
            show_name: setup == Setup::Other,
            name: self.name.clone(),
            name_placeholder: "Client name, e.g. Zed".to_owned(),
            show_create: setup == Setup::Other,
            can_create: self.can_create(),
            creating: self.creating,
        }
    }

    fn row(&self, client: &AgentClient, now: i64) -> AgentClientRowView {
        let expired = client.is_expired(ot_client::domain::UnixMillis(now));
        let kind = kind_label(client.kind);
        let mut parts = Vec::new();
        if client.name != kind {
            parts.push(kind.to_owned());
        }
        parts.push(match client.last_used_at {
            Some(used) => format!("Last used {}", relative_time(now, used.0)),
            None => "Never used".to_owned(),
        });
        parts.push(if expired {
            format!("Expired {}", relative_time(now, client.expires_at.0))
        } else {
            format!("Expires {}", relative_time(now, client.expires_at.0))
        });
        let (hint, hint_command) = match (expired, client.kind) {
            (true, AgentClientKind::ClaudeCode | AgentClientKind::Codex) => (
                Some(format!(
                    "Its token lapsed after 30 days unused. Run this in Terminal to sign {} in again:",
                    client.name
                )),
                cli_client(client.kind).map(|cli| install_command(cli, client.tier)),
            ),
            (true, AgentClientKind::Http) => (
                Some("Its token lapsed after 30 days unused. It signs in again in your browser the next time it connects.".to_owned()),
                None,
            ),
            (true, AgentClientKind::Other) => (
                Some("Its token lapsed after 30 days unused. Renew it and give the client the new token.".to_owned()),
                None,
            ),
            (false, _) => (None, None),
        };
        let busy = self.busy.contains(&client.id);
        let can_act = self.can_act() && !busy;
        let test = self
            .test
            .as_ref()
            .filter(|t| t.id == client.id)
            .map(|t| test_view(client, t, now));
        AgentClientRowView {
            id: client.id.to_string(),
            name: client.name.clone(),
            detail: parts.join(" · "),
            expired,
            tone: if expired {
                Tone::Warning
            } else {
                Tone::Neutral
            },
            tiers: tiers(client.tier),
            hint,
            hint_command,
            can_renew: can_act && client.kind == AgentClientKind::Other,
            can_test: can_act && !expired,
            can_change: can_act,
            confirm_revoke: (self.confirming == Some(client.id)).then(|| {
                format!(
                    "Revoke {}? It loses access to OpenThrottle at once.",
                    client.name
                )
            }),
            busy,
            test,
            error: self
                .error
                .as_ref()
                .filter(|(id, _)| *id == Some(client.id))
                .map(|(_, message)| message.clone()),
        }
    }

    /// The page.
    #[must_use]
    pub fn view(&self) -> AgentClientsSettingsView {
        let now = self.clock.now_ms();
        let clients: Vec<_> = self
            .clients
            .iter()
            .flatten()
            .map(|client| self.row(client, now))
            .collect();
        AgentClientsSettingsView {
            anchor: ANCHOR.to_owned(),
            title: "Connected agents".to_owned(),
            explanation: EXPLANATION.to_owned(),
            unavailable: self.read_only.clone(),
            setup: self.setup_view(),
            issued: self.issued.as_ref().map(|issued| IssuedTokenView {
                title: if issued.renewed {
                    format!("New token for {}", issued.name)
                } else {
                    format!("Token for {}", issued.name)
                },
                token: issued.token.clone(),
                note: format!(
                    "Copy it now: it is shown only once. Set OT_MCP_TOKEN to it where {} starts ot-mcp.{}",
                    issued.name,
                    if issued.renewed {
                        " The old token has stopped working."
                    } else {
                        ""
                    }
                ),
            }),
            loaded: self.clients.is_some(),
            clients,
            empty_message: if self.clients.is_none() {
                if self.loading { "Loading…" } else { "Not loaded" }.to_owned()
            } else {
                "No agents are connected yet. Set one up above.".to_owned()
            },
            refreshing: self.loading,
            can_refresh: self.can_act() && !self.loading,
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            error: self
                .error
                .as_ref()
                .filter(|(id, _)| id.is_none())
                .map(|(_, message)| message.clone()),
        }
    }
}

fn test_view(client: &AgentClient, test: &Test, now: i64) -> AgentTestView {
    let name = &client.name;
    match test.outcome {
        Outcome::Waiting => AgentTestView {
            running: true,
            ok: false,
            text: match client.kind {
                AgentClientKind::ClaudeCode | AgentClientKind::Codex => format!(
                    "Waiting for {name} to connect. Start a new {name} session and ask it about your plans."
                ),
                AgentClientKind::Http | AgentClientKind::Other => {
                    format!("Waiting for {name} to connect. Ask it to use an OpenThrottle tool.")
                }
            },
        },
        Outcome::Connected => AgentTestView {
            running: false,
            ok: true,
            text: match client.last_used_at {
                Some(used) => format!("{name} connected {}.", relative_time(now, used.0)),
                None => format!("{name} connected."),
            },
        },
        Outcome::TimedOut => AgentTestView {
            running: false,
            ok: false,
            text: match cli_client(client.kind) {
                Some(cli) => format!(
                    "{name} hasn't connected. Check that `{cli} mcp list` shows openthrottle-apex, or run `ot mcp status`."
                ),
                None => format!(
                    "{name} hasn't connected. Check that the client lists OpenThrottle in its MCP servers."
                ),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use ot_client::domain::{AGENT_CLIENT_IDLE_EXPIRY_MS, UnixMillis};

    use super::*;
    use crate::client::FailureKind;

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn client(name: &str, kind: AgentClientKind, last_used: Option<i64>) -> AgentClient {
        let issued_at = UnixMillis(NOW - 2 * DAY);
        let last_used_at = last_used.map(UnixMillis);
        AgentClient {
            id: AgentClientId::new_v7(),
            name: name.to_owned(),
            kind,
            tier: AgentTier::Launch,
            created_at: issued_at,
            issued_at,
            last_used_at,
            expires_at: AgentClient::expiry(issued_at, last_used_at),
        }
    }

    fn model(now: Arc<AtomicI64>) -> AgentClientsSettings {
        let mut model = AgentClientsSettings::new();
        model.set_clock(Clock::from_fn(move || now.load(Ordering::SeqCst)));
        model.set_online(true);
        model
    }

    fn loaded(clients: Vec<AgentClient>) -> (AgentClientsSettings, Arc<AtomicI64>) {
        let now = Arc::new(AtomicI64::new(NOW));
        let mut model = model(now.clone());
        assert_eq!(
            model.update(Event::Opened),
            [Effect::LoadAgentClients {
                delay: Duration::ZERO,
                generation: 0
            }]
        );
        model.update(Event::Loaded {
            generation: 0,
            clients,
            issuer: Some("http://127.0.0.1:7421".to_owned()),
        });
        (model, now)
    }

    fn input(model: &mut AgentClientsSettings, input: AgentClientsInput) -> Vec<Effect> {
        model.update(Event::Input(input))
    }

    #[test]
    fn rows_say_what_each_agent_is_when_it_was_used_and_when_it_lapses() {
        let claude = client(
            "Claude Code",
            AgentClientKind::ClaudeCode,
            Some(NOW - 2 * 3_600_000),
        );
        let zed = client("Zed", AgentClientKind::Other, None);
        let (model, _) = loaded(vec![claude, zed]);
        let view = model.view();
        assert_eq!(view.clients.len(), 2);
        assert_eq!(
            view.clients[0].detail,
            "Last used 2 h ago · Expires in 30 d"
        );
        assert_eq!(
            view.clients[1].detail,
            "Token made here · Never used · Expires in 28 d"
        );
        assert!(!view.clients[0].can_renew && view.clients[1].can_renew);
        let selected: Vec<_> = view.clients[0]
            .tiers
            .iter()
            .filter(|t| t.selected)
            .map(|t| t.label.as_str())
            .collect();
        assert_eq!(selected, ["Read and launch"]);
    }

    #[test]
    fn a_lapsed_claude_code_row_says_how_to_sign_it_in_again() {
        let mut stale = client("Claude Code", AgentClientKind::ClaudeCode, None);
        stale.issued_at = UnixMillis(NOW - 40 * DAY);
        stale.expires_at = stale.issued_at.plus_millis(AGENT_CLIENT_IDLE_EXPIRY_MS);
        let id = stale.id.to_string();
        let (mut model, _) = loaded(vec![stale]);
        let row = &model.view().clients[0];
        assert!(row.expired && !row.can_test);
        assert_eq!(row.detail, "Never used · Expired 10 d ago");
        assert_eq!(
            row.hint_command.as_deref(),
            Some("ot mcp install --client claude --tier launch")
        );
        assert_eq!(
            input(&mut model, AgentClientsInput::CopyHint { id }).first(),
            Some(&Effect::CopyText {
                text: "ot mcp install --client claude --tier launch".to_owned()
            })
        );
    }

    #[test]
    fn the_guide_gives_a_command_per_client_and_says_chatgpt_cannot_connect() {
        let (mut model, _) = loaded(Vec::new());
        assert_eq!(
            model.view().setup.command.as_deref(),
            Some("ot mcp install --client claude --tier launch")
        );
        input(
            &mut model,
            AgentClientsInput::SetSetup {
                id: "codex".to_owned(),
            },
        );
        input(
            &mut model,
            AgentClientsInput::SetSetupTier {
                tier: "readOnly".to_owned(),
            },
        );
        assert_eq!(
            input(&mut model, AgentClientsInput::CopyCommand).first(),
            Some(&Effect::CopyText {
                text: "ot mcp install --client codex --tier read-only".to_owned()
            })
        );
        input(
            &mut model,
            AgentClientsInput::SetSetup {
                id: "chatgpt".to_owned(),
            },
        );
        let setup = model.view().setup;
        assert!(setup.unavailable.is_some() && setup.command.is_none() && setup.tiers.is_empty());

        input(
            &mut model,
            AgentClientsInput::SetSetup {
                id: "http".to_owned(),
            },
        );
        let setup = model.view().setup;
        assert_eq!(
            setup.command.as_deref(),
            Some("ot-mcp --http 127.0.0.1:7422")
        );
        assert!(setup.tiers.is_empty());
        // With browser sign-in off, there is nothing to connect to.
        model.update(Event::Loaded {
            generation: 0,
            clients: Vec::new(),
            issuer: None,
        });
        let setup = model.view().setup;
        assert!(setup.unavailable.is_some() && setup.command.is_none());
    }

    #[test]
    fn another_client_gets_a_token_shown_once() {
        let (mut model, _) = loaded(Vec::new());
        input(
            &mut model,
            AgentClientsInput::SetSetup {
                id: "other".to_owned(),
            },
        );
        assert!(!model.view().setup.can_create);
        input(
            &mut model,
            AgentClientsInput::SetName {
                text: " Zed ".to_owned(),
            },
        );
        assert_eq!(
            input(&mut model, AgentClientsInput::Create),
            [Effect::IssueAgentClient {
                client: NewAgentClient {
                    name: "Zed".to_owned(),
                    kind: AgentClientKind::Other,
                    tier: AgentTier::Launch,
                }
            }]
        );
        assert!(model.view().setup.creating);
        let zed = client("Zed", AgentClientKind::Other, None);
        model.update(Event::Created(IssuedAgentClient {
            client: zed,
            token: "id.secret".to_owned(),
        }));
        let view = model.view();
        let issued = view.issued.as_ref().expect("a token on show");
        assert_eq!(issued.title, "Token for Zed");
        assert_eq!(issued.token, "id.secret");
        assert!(!format!("{view:?}").contains("secret"));
        assert_eq!(view.clients.len(), 1);
        assert_eq!(
            input(&mut model, AgentClientsInput::CopyToken).first(),
            Some(&Effect::CopyText {
                text: "id.secret".to_owned()
            })
        );
        input(&mut model, AgentClientsInput::DismissToken);
        assert!(model.view().issued.is_none());
    }

    #[test]
    fn tier_changes_and_revokes_go_to_the_daemon() {
        let claude = client("Claude Code", AgentClientKind::ClaudeCode, None);
        let id = claude.id;
        let (mut model, _) = loaded(vec![claude.clone()]);
        // Picking the tier it has is not a change.
        assert!(
            input(
                &mut model,
                AgentClientsInput::SetTier {
                    id: id.to_string(),
                    tier: "launch".to_owned()
                }
            )
            .is_empty()
        );
        assert_eq!(
            input(
                &mut model,
                AgentClientsInput::SetTier {
                    id: id.to_string(),
                    tier: "full".to_owned()
                }
            ),
            [Effect::SetAgentClientTier {
                id,
                tier: AgentTier::Full
            }]
        );
        assert!(model.view().clients[0].busy);
        model.update(Event::TierSet(AgentClient {
            tier: AgentTier::Full,
            ..claude
        }));
        assert!(model.view().clients[0].tiers[2].selected);

        // Revoking asks first.
        assert!(input(&mut model, AgentClientsInput::Revoke { id: id.to_string() }).is_empty());
        assert!(model.view().clients[0].confirm_revoke.is_some());
        input(&mut model, AgentClientsInput::CancelRevoke);
        assert!(model.view().clients[0].confirm_revoke.is_none());
        input(&mut model, AgentClientsInput::Revoke { id: id.to_string() });
        assert_eq!(
            input(&mut model, AgentClientsInput::ConfirmRevoke),
            [Effect::RevokeAgentClient { id }]
        );
        model.update(Event::Revoked(id));
        assert!(model.view().clients.is_empty());
    }

    #[test]
    fn a_failed_change_is_shown_on_its_row() {
        let zed = client("Zed", AgentClientKind::Other, None);
        let id = zed.id;
        let (mut model, _) = loaded(vec![zed]);
        assert_eq!(
            input(&mut model, AgentClientsInput::Renew { id: id.to_string() }),
            [Effect::RenewAgentClient { id }]
        );
        model.update(Event::ChangeFailed {
            id: Some(id),
            failure: ClientFailure::new(FailureKind::Invalid, "nope"),
        });
        let row = &model.view().clients[0];
        assert_eq!(row.error.as_deref(), Some("nope"));
        assert!(!row.busy);
    }

    #[test]
    fn a_connection_test_waits_for_the_agent_to_use_its_token() {
        let claude = client("Claude Code", AgentClientKind::ClaudeCode, None);
        let id = claude.id;
        let (mut model, now) = loaded(vec![claude.clone()]);
        let effects = input(&mut model, AgentClientsInput::Test { id: id.to_string() });
        let [Effect::LoadAgentClients { generation, delay }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let generation = *generation;
        assert_eq!(*delay, Duration::ZERO);
        assert!(
            model.view().clients[0]
                .test
                .as_ref()
                .is_some_and(|t| t.running)
        );

        // Not yet: poll again.
        assert_eq!(
            model.update(Event::Loaded {
                generation,
                clients: vec![claude.clone()],
                issuer: None,
            }),
            [Effect::LoadAgentClients {
                delay: TEST_POLL,
                generation
            }]
        );
        // It connected.
        now.store(NOW + 5_000, Ordering::SeqCst);
        let used = AgentClient {
            last_used_at: Some(UnixMillis(NOW + 4_000)),
            ..claude
        };
        assert!(
            model
                .update(Event::Loaded {
                    generation,
                    clients: vec![used],
                    issuer: None,
                })
                .is_empty()
        );
        let test = model.view().clients[0].test.clone().expect("a test");
        assert!(test.ok && !test.running);
        assert_eq!(test.text, "Claude Code connected just now.");
    }

    #[test]
    fn a_connection_test_gives_up_and_stops_when_the_page_goes() {
        let codex = client("Codex", AgentClientKind::Codex, Some(NOW - 10 * DAY));
        let id = codex.id;
        let (mut model, now) = loaded(vec![codex.clone()]);
        let effects = input(&mut model, AgentClientsInput::Test { id: id.to_string() });
        let [Effect::LoadAgentClients { generation, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let generation = *generation;
        now.store(
            NOW + i64::try_from(TEST_TIMEOUT.as_millis()).expect("fits"),
            Ordering::SeqCst,
        );
        assert!(
            model
                .update(Event::Loaded {
                    generation,
                    clients: vec![codex.clone()],
                    issuer: None,
                })
                .is_empty()
        );
        let test = model.view().clients[0].test.clone().expect("a test");
        assert!(!test.ok && !test.running);
        assert!(test.text.contains("codex mcp list"), "{}", test.text);

        // A second test, then the page goes: its poll chain stops.
        let effects = input(&mut model, AgentClientsInput::Test { id: id.to_string() });
        let [Effect::LoadAgentClients { generation, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let generation = *generation;
        model.update(Event::Left);
        assert!(model.view().clients[0].test.is_none());
        assert!(
            model
                .update(Event::Loaded {
                    generation,
                    clients: vec![codex],
                    issuer: None,
                })
                .is_empty()
        );
    }

    #[test]
    fn a_phone_shows_why_and_loads_nothing() {
        let now = Arc::new(AtomicI64::new(NOW));
        let mut model = model(now);
        model.set_read_only(Some("phone".to_owned()));
        assert!(model.update(Event::Opened).is_empty());
        let view = model.view();
        assert!(view.unavailable.is_some() && !view.can_refresh);
    }
}
