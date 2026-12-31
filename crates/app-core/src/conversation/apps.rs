//! MCP Apps in a conversation (plan 01a2344c): which tool calls show an app, the app's state, and
//! the host side of its bridge.
//!
//! A finished MCP tool call (`mcp__<server>__<tool>`, not `show_visual`) is resolved once with
//! `chat.app.resolve`; a call whose tool has no app shows nothing more. An app's messages arrive
//! as [`Apps::message`] and are answered through its outbox, which the UI posts into the frame in
//! order. Visual replies have a surface too, for the links in them.
//!
//! **Asking first.** Whatever an app does beyond its own frame waits for the user, on the chat's
//! approval card below it: calling a tool its server does not mark read-only (`readOnlyHint`),
//! opening a link, sending a message as the user, and saving a file. A visual's links ask too. An
//! answer is the app's reply: the result on allow, a refusal on deny. Reading the tool's own input
//! and result, and calling read-only tools, need no answer.
//!
//! **Full screen.** An app may ask to be shown full screen (`ui/request-display-mode`), and the
//! user may expand an app or a visual ([`Apps::enter_fullscreen`]). At most one surface is full
//! screen at a time, so a second one takes it over and the first is told it is inline again. The
//! UI draws the surface named by [`Apps::fullscreen`] over the chat, with a way to close it
//! ([`Apps::leave_fullscreen`]), which tells an app too.

use std::collections::HashMap;

use ot_client::ChatAppResource;
use ot_client::domain::{ChatId, ChatTurnId, PermissionChoice};
use serde_json::{Map, Value, json};

use crate::conversation::PermissionOutcome;
use crate::effect::Effect;
use crate::sandbox::bridge::{self, AppRequest};

/// An app's state, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppSurfaceView {
    /// The daemon is starting the server and reading the app.
    Loading,
    /// Draw `html` in the sandboxed surface. `border`: the app asked for a frame around it.
    Ready { html: String, border: bool },
    /// The app could not be shown; `message` says why.
    Unavailable { message: String },
}

/// A link a surface asked to open: open `url` whenever `token` is new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenLinkView {
    pub token: u64,
    pub url: String,
}

/// Something a surface asked to do, waiting for the user (the chat's approval card).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppAskView {
    pub ask_id: u64,
    /// What it wants, to finish "Allow …?": `set_alarm`, `opening a link`.
    pub action: String,
    /// The tool's arguments, the URL, the message or the file, in a line or a few.
    pub summary: String,
    /// The full request, as pretty JSON, for "Show full input".
    pub input: String,
    /// Who asks: "The show_forecast app (demo) asks", "The visual asks".
    pub asker: String,
}

/// An ask the user answered, for the line that stays in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDecidedView {
    pub action: String,
    pub summary: String,
    pub outcome: PermissionOutcome,
}

/// The longest summary line of an ask.
const SUMMARY_MAX: usize = 300;
/// How many answered asks a surface keeps showing.
const DECIDED_KEPT: usize = 20;

#[derive(Debug)]
enum Load {
    Resolving,
    Ready(Box<ChatAppResource>),
    Unavailable(String),
    /// The tool has no app.
    None,
    /// A visual reply's surface: no app, only its links.
    Visual,
}

/// What an ask does once allowed.
#[derive(Clone, Debug)]
enum Action {
    CallTool {
        name: String,
        arguments: Map<String, Value>,
    },
    OpenLink {
        url: String,
    },
    Message {
        text: String,
    },
    SaveFile {
        name: String,
        bytes: Vec<u8>,
    },
}

impl Action {
    fn words(&self) -> String {
        match self {
            Self::CallTool { name, .. } => name.clone(),
            Self::OpenLink { .. } => "opening a link".to_owned(),
            Self::Message { .. } => "sending a message as you".to_owned(),
            Self::SaveFile { .. } => "saving a file".to_owned(),
        }
    }

    fn summary(&self) -> String {
        let text = match self {
            Self::CallTool { arguments, .. } => {
                serde_json::to_string(arguments).unwrap_or_default()
            }
            Self::OpenLink { url } => url.clone(),
            Self::Message { text } => text.clone(),
            Self::SaveFile { name, bytes } => {
                format!("{name} ({}) to Downloads", size(bytes.len()))
            }
        };
        crate::common::clip(&text, SUMMARY_MAX)
    }

    fn input(&self) -> Value {
        match self {
            Self::CallTool { name, arguments } => json!({"tool": name, "arguments": arguments}),
            Self::OpenLink { url } => json!({ "url": url }),
            Self::Message { text } => json!({ "message": text }),
            Self::SaveFile { name, bytes } => json!({"file": name, "bytes": bytes.len()}),
        }
    }
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[derive(Debug)]
struct Ask {
    id: u64,
    /// The app's request this answers; `None` for a visual's link, which wants no reply.
    request_id: Option<Value>,
    action: Action,
}

#[derive(Debug)]
struct Surface {
    turn_id: ChatTurnId,
    load: Load,
    /// Replies and notifications for the app, oldest first.
    outbox: Vec<String>,
    asks: Vec<Ask>,
    decided: Vec<AppDecidedView>,
}

impl Surface {
    fn new(turn_id: ChatTurnId, load: Load) -> Self {
        Self {
            turn_id,
            load,
            outbox: Vec::new(),
            asks: Vec::new(),
            decided: Vec::new(),
        }
    }
}

/// What a tool call's app is told about the call it shows.
pub(super) struct CallContext<'a> {
    /// The call's turn.
    pub(super) turn_id: ChatTurnId,
    pub(super) input: &'a Value,
    /// The result's text and whether it is an error, once there is one.
    pub(super) result: Option<(&'a str, bool)>,
}

/// The conversation's apps, by tool call id.
#[derive(Debug, Default)]
pub(super) struct Apps {
    surfaces: HashMap<String, Surface>,
    /// The last link a surface asked to open, and its token.
    link: Option<OpenLinkView>,
    link_tokens: u64,
    asks: u64,
    /// The tool call whose app is full screen, if one is.
    fullscreen: Option<String>,
}

impl Apps {
    /// Resolve the app of each finished MCP call in `calls` that has not been asked about yet,
    /// all in one ask.
    pub(super) fn resolve_new(
        &mut self,
        chat_id: ChatId,
        generation: u64,
        calls: impl IntoIterator<Item = (ChatTurnId, String)>,
    ) -> Vec<Effect> {
        let mut asked = Vec::new();
        for (turn_id, call_id) in calls {
            if self.surfaces.contains_key(&call_id) {
                continue;
            }
            self.surfaces
                .insert(call_id.clone(), Surface::new(turn_id, Load::Resolving));
            asked.push((turn_id, call_id));
        }
        if asked.is_empty() {
            return Vec::new();
        }
        vec![Effect::ResolveApps {
            chat_id,
            calls: asked,
            generation,
        }]
    }

    /// Forget the apps that could not be shown, so the next load asks again.
    pub(super) fn retry_unavailable(&mut self) {
        self.surfaces
            .retain(|_, s| !matches!(s.load, Load::Unavailable(_) | Load::Resolving));
    }

    pub(super) fn resolved(&mut self, call_id: &str, app: Option<ChatAppResource>) {
        if let Some(surface) = self.surfaces.get_mut(call_id) {
            surface.load = app.map_or(Load::None, |app| Load::Ready(Box::new(app)));
        }
    }

    pub(super) fn failed(&mut self, call_id: &str, message: String) {
        if let Some(surface) = self.surfaces.get_mut(call_id) {
            surface.load = Load::Unavailable(message);
        }
    }

    /// The app `call_id` shows, ready to draw: `None` while there is no app to show.
    pub(super) fn view(&self, call_id: &str) -> Option<(AppSurfaceView, Vec<String>)> {
        let surface = self.surfaces.get(call_id)?;
        let view = match &surface.load {
            Load::Resolving => AppSurfaceView::Loading,
            Load::Ready(app) => AppSurfaceView::Ready {
                html: app.html.clone(),
                border: app.meta.get("prefersBorder") == Some(&Value::Bool(true)),
            },
            Load::Unavailable(message) => AppSurfaceView::Unavailable {
                message: message.clone(),
            },
            Load::None | Load::Visual => return None,
        };
        Some((view, surface.outbox.clone()))
    }

    /// The surface `call_id`'s answered asks, oldest first, then its pending ones. `who` names it.
    pub(super) fn asks(&self, call_id: &str, who: &str) -> (Vec<AppDecidedView>, Vec<AppAskView>) {
        let Some(surface) = self.surfaces.get(call_id) else {
            return (Vec::new(), Vec::new());
        };
        let pending = surface
            .asks
            .iter()
            .map(|ask| AppAskView {
                ask_id: ask.id,
                action: ask.action.words(),
                summary: ask.action.summary(),
                input: serde_json::to_string_pretty(&ask.action.input()).unwrap_or_default(),
                asker: format!("{who} asks"),
            })
            .collect();
        (surface.decided.clone(), pending)
    }

    /// Every ask waiting on the user, oldest first: its id and what a screen reader is told.
    pub(super) fn pending_asks(&self) -> Vec<(u64, String)> {
        let mut asks: Vec<(u64, String)> = self
            .surfaces
            .values()
            .flat_map(|surface| &surface.asks)
            .map(|ask| {
                (
                    ask.id,
                    format!("Allow {}? {}", ask.action.words(), ask.action.summary()),
                )
            })
            .collect();
        asks.sort_by_key(|(id, _)| *id);
        asks
    }

    /// The tool call whose app is shown full screen.
    pub(super) fn fullscreen(&self) -> Option<&str> {
        self.fullscreen.as_deref()
    }

    /// The host closed full screen (the user did): the app is inline again, and is told so.
    pub(super) fn leave_fullscreen(&mut self) {
        if let Some(call_id) = self.fullscreen.take()
            && let Some(surface) = self.surfaces.get_mut(&call_id)
        {
            surface.outbox.push(bridge::display_mode_changed(false));
        }
    }

    /// The user expanded surface `call_id` (an app or a visual): it is full screen now, and an
    /// app is told so. The surface full screen before it goes back inline, and is told too.
    pub(super) fn enter_fullscreen(&mut self, call_id: &str) {
        if self.fullscreen.as_deref() == Some(call_id) {
            return;
        }
        self.leave_fullscreen();
        self.fullscreen = Some(call_id.to_owned());
        if let Some(surface) = self.surfaces.get_mut(call_id)
            && matches!(surface.load, Load::Ready(_))
        {
            surface.outbox.push(bridge::display_mode_changed(true));
        }
    }

    /// App `call_id` asked, as its request `id`, to be shown in display `mode`: grant it when the
    /// host offers that mode, answer with the mode it is in, and tell it (and an app it takes full
    /// screen from) when that changed.
    fn request_display_mode(&mut self, call_id: &str, id: &Value, mode: &str) {
        let fullscreen = match mode {
            bridge::FULLSCREEN => true,
            bridge::INLINE => false,
            _ => {
                if let Some(surface) = self.surfaces.get_mut(call_id) {
                    surface.outbox.push(bridge::error(
                        id,
                        bridge::INVALID_PARAMS,
                        &format!("OpenThrottle does not offer display mode {mode}"),
                    ));
                }
                return;
            }
        };
        let was = self.fullscreen.as_deref() == Some(call_id);
        if fullscreen && !was {
            self.leave_fullscreen();
            self.fullscreen = Some(call_id.to_owned());
        } else if !fullscreen && was {
            self.fullscreen = None;
        }
        if let Some(surface) = self.surfaces.get_mut(call_id) {
            surface.outbox.push(bridge::result(
                id,
                json!({ "mode": bridge::display_mode(fullscreen) }),
            ));
            if was != fullscreen {
                surface
                    .outbox
                    .push(bridge::display_mode_changed(fullscreen));
            }
        }
    }

    pub(super) fn link(&self) -> Option<OpenLinkView> {
        self.link.clone()
    }

    /// Open `url` if it is a link a surface may open (http, https or mailto).
    fn open(&mut self, url: &str) -> bool {
        if !crate::markdown::is_safe_link(url) {
            return false;
        }
        self.link_tokens += 1;
        self.link = Some(OpenLinkView {
            token: self.link_tokens,
            url: url.to_owned(),
        });
        true
    }

    fn ask(&mut self, call_id: &str, request_id: Option<Value>, action: Action) {
        self.asks += 1;
        let id = self.asks;
        if let Some(surface) = self.surfaces.get_mut(call_id) {
            surface.asks.push(Ask {
                id,
                request_id,
                action,
            });
        }
    }

    /// A surface's content sent `json`. `visual` is set for a visual reply's surface (which may
    /// only open links); `context` is the call the surface shows; `dark` is the UI's appearance.
    pub(super) fn message(
        &mut self,
        chat_id: ChatId,
        call_id: &str,
        json: &str,
        visual: bool,
        context: CallContext<'_>,
        dark: bool,
    ) -> Vec<Effect> {
        let Some(request) = bridge::parse(json) else {
            return Vec::new();
        };
        if visual {
            // A visual's link or download: asked about, done on allow. Nothing else it sends does
            // anything, and nothing is answered.
            let action = match request {
                AppRequest::OpenLink { url, .. } if crate::markdown::is_safe_link(&url) => {
                    Action::OpenLink { url }
                }
                AppRequest::SaveFile { name, bytes, .. } => Action::SaveFile { name, bytes },
                _ => return Vec::new(),
            };
            self.surfaces
                .entry(call_id.to_owned())
                .or_insert_with(|| Surface::new(context.turn_id, Load::Visual));
            self.ask(call_id, None, action);
            return Vec::new();
        }
        let Some(surface) = self.surfaces.get_mut(call_id) else {
            return Vec::new();
        };
        let Load::Ready(app) = &surface.load else {
            return Vec::new();
        };
        let read_only = |name: &str| app.read_only_tools.iter().any(|tool| tool == name);
        let fullscreen = self.fullscreen.as_deref() == Some(call_id);
        match request {
            AppRequest::Initialize { id } => {
                surface.outbox.push(bridge::result(
                    &id,
                    bridge::initialize_result(dark, cfg!(target_os = "ios"), fullscreen),
                ));
                Vec::new()
            }
            AppRequest::RequestDisplayMode { id, mode } => {
                self.request_display_mode(call_id, &id, &mode);
                Vec::new()
            }
            AppRequest::Initialized => {
                surface.outbox.push(bridge::notification(
                    "ui/notifications/tool-input",
                    json!({ "arguments": context.input }),
                ));
                if let Some((output, is_error)) = context.result {
                    surface.outbox.push(bridge::notification(
                        "ui/notifications/tool-result",
                        bridge::tool_result(output, is_error),
                    ));
                }
                Vec::new()
            }
            AppRequest::CallTool {
                id,
                name,
                arguments,
            } if read_only(&name) => {
                let turn_id = surface.turn_id;
                vec![Effect::CallAppTool {
                    chat_id,
                    turn_id,
                    call_id: call_id.to_owned(),
                    request_id: id,
                    tool: name,
                    arguments,
                }]
            }
            AppRequest::CallTool {
                id,
                name,
                arguments,
            } => {
                self.ask(call_id, Some(id), Action::CallTool { name, arguments });
                Vec::new()
            }
            AppRequest::OpenLink { id, url } => {
                if crate::markdown::is_safe_link(&url) {
                    self.ask(call_id, Some(id), Action::OpenLink { url });
                } else {
                    surface.outbox.push(bridge::error(
                        &id,
                        bridge::REFUSED,
                        "only http, https and mailto links open",
                    ));
                }
                Vec::new()
            }
            AppRequest::Message { id, text } => {
                self.ask(call_id, Some(id), Action::Message { text });
                Vec::new()
            }
            AppRequest::SaveFile { id, name, bytes } => {
                self.ask(call_id, Some(id), Action::SaveFile { name, bytes });
                Vec::new()
            }
            AppRequest::Unsupported {
                id,
                method,
                invalid,
            } => {
                surface.outbox.push(if invalid {
                    bridge::error(
                        &id,
                        bridge::INVALID_PARAMS,
                        &format!("bad params for {method}"),
                    )
                } else {
                    bridge::error(
                        &id,
                        bridge::METHOD_NOT_FOUND,
                        &format!("OpenThrottle does not support {method}"),
                    )
                });
                Vec::new()
            }
            AppRequest::SizeChanged | AppRequest::Ignored => Vec::new(),
        }
    }

    /// The user answered ask `ask_id` of surface `call_id`.
    pub(super) fn answer(
        &mut self,
        chat_id: ChatId,
        call_id: &str,
        ask_id: u64,
        choice: PermissionChoice,
    ) -> Vec<Effect> {
        let Some(surface) = self.surfaces.get_mut(call_id) else {
            return Vec::new();
        };
        let Some(at) = surface.asks.iter().position(|ask| ask.id == ask_id) else {
            return Vec::new();
        };
        let ask = surface.asks.remove(at);
        let outcome = match choice {
            PermissionChoice::Allow
            | PermissionChoice::AlwaysAllow
            | PermissionChoice::AllowOnAutomation
            | PermissionChoice::AlwaysAllowInRepository => PermissionOutcome::Allowed,
            PermissionChoice::Deny => PermissionOutcome::Denied,
        };
        surface.decided.push(AppDecidedView {
            action: ask.action.words(),
            summary: ask.action.summary(),
            outcome,
        });
        if surface.decided.len() > DECIDED_KEPT {
            surface.decided.remove(0);
        }
        let turn_id = surface.turn_id;
        if choice == PermissionChoice::Deny {
            if let Some(id) = &ask.request_id {
                surface
                    .outbox
                    .push(bridge::error(id, bridge::REFUSED, "the user declined"));
            }
            return Vec::new();
        }
        match ask.action {
            Action::CallTool { name, arguments } => ask
                .request_id
                .map(|request_id| Effect::CallAppTool {
                    chat_id,
                    turn_id,
                    call_id: call_id.to_owned(),
                    request_id,
                    tool: name,
                    arguments,
                })
                .into_iter()
                .collect(),
            Action::OpenLink { url } => {
                if let Some(id) = &ask.request_id {
                    surface.outbox.push(bridge::result(id, json!({})));
                }
                self.open(&url);
                Vec::new()
            }
            Action::Message { text } => {
                if let Some(id) = &ask.request_id {
                    surface.outbox.push(bridge::result(id, json!({})));
                }
                vec![super::app_message(chat_id, text)]
            }
            Action::SaveFile { name, bytes } => vec![Effect::SaveAppFile {
                call_id: call_id.to_owned(),
                request_id: ask.request_id,
                name,
                bytes,
            }],
        }
    }

    /// A request the app made finished (a tool call or a file save): reply to it.
    pub(super) fn answered(
        &mut self,
        call_id: &str,
        request_id: &Value,
        result: Result<Value, String>,
    ) {
        let reply = match result {
            Ok(result) => bridge::result(request_id, result),
            Err(message) => bridge::error(request_id, bridge::REFUSED, &message),
        };
        if let Some(surface) = self.surfaces.get_mut(call_id) {
            surface.outbox.push(reply);
        }
    }
}
