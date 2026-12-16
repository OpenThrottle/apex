//! A thread's Browser pane (plan 01a27bad): the pages the user opened beside a chat, which `otd`
//! opens in the dedicated profile's browser and streams to every client.
//!
//! The model holds the thread's tabs (`browser.tabs.subscribe`), the selected one, the address
//! bar's text, the selected page's navigation state, its latest frame (`browser.tabs.stream`) and
//! the bot-check flag. Every change is the daemon's: the model answers each input with
//! [`BrowserPaneCommand`]s, which a driver turns into calls, and shows the result when the list or
//! the stream says so. Opening, closing and selecting a tab show at once.
//!
//! **Only while it shows.** The pane follows the tabs and streams the selected one only between
//! [`BrowserPaneInput::Show`] and [`BrowserPaneInput::Hide`]: hiding it stops both, so the browser
//! stops sending frames no one looks at, and showing it again starts them.
//!
//! **Coordinates.** The frame is drawn at the pane's size ([`BrowserViewport`]), so input in pane
//! points, from the frame's top-left corner, is what `browser.tabs.input` takes as it is.
//!
//! **Addresses.** The user may open any http or https address (the site allowlist limits agents,
//! not the user). A bare host gets `https://`, a local one (`localhost:3000`) `http://`.
//!
//! **Find on page.** ⌘F while the pane has the keyboard opens a find bar over the page
//! ([`BrowserPaneInput::OpenFind`]). Each change to the query searches again from the first match
//! (`browser.tabs.find`), Enter and ⇧Enter step through them, and Esc closes the bar, clearing the
//! highlights. An answer for an older query or another tab is dropped. Switching tabs or hiding the
//! pane closes the bar; a navigation resets its count (the daemon clears the highlights).
//!
//! **Bot checks.** A page that lands on a bot check (Cloudflare's "Just a moment...") loops forever
//! in this browser, so the pane says so and offers **Open in sign-in window** (`browser.open`).

use ot_client::domain::{BrowserTabId, ChatId};
use ot_client::{BrowserFound, BrowserTab, BrowserTabLive, BrowserTabStream, BrowserTabs};
pub use ot_client::{
    BrowserInput, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind, BrowserViewport,
};

/// What the user can do in the Browser pane.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneInput {
    /// The pane is on screen, at `viewport`: follow the tabs and stream the selected one.
    Show {
        viewport: BrowserViewport,
    },
    /// The pane left the screen (another pane, another thread, the window closed): stop both.
    Hide,
    /// The pane's area changed size or scale.
    Resize {
        viewport: BrowserViewport,
    },
    /// The address bar's text changed.
    SetAddress {
        text: String,
    },
    /// Enter in the address bar: open the address in the selected tab, or in a new one.
    CommitAddress,
    /// Esc in the address bar: back to the page's address.
    CancelAddress,
    /// Focus the address bar (⌘L).
    FocusAddress,
    /// A new tab (⌘T, the strip's +): the address bar, empty and focused; the tab opens when an
    /// address is committed.
    NewTab,
    /// Open `url` in a new tab (a running dev server's Open, a link). Not an address: nothing.
    OpenUrl {
        url: String,
    },
    /// A tab by its id (`BrowserTabView::id`); one that does not parse is ignored.
    SelectTab {
        tab_id: String,
    },
    CloseTab {
        tab_id: String,
    },
    /// Close the selected tab (⌘W while the pane has the keyboard).
    CloseSelected,
    Back,
    Forward,
    Reload,
    Stop,
    /// Mouse, wheel, key or text input on the frame, in pane points.
    Page {
        input: BrowserInput,
    },
    /// ⌘F: open the find bar over the page, or put the keyboard back in it.
    OpenFind,
    /// The find bar's text changed: search again from the first match.
    SetFindQuery {
        text: String,
    },
    /// Enter in the find bar, or its down arrow: the next match, after the last the first.
    FindNext,
    /// ⇧Enter, or its up arrow: the match before, before the first the last.
    FindPrevious,
    /// Esc in the find bar, or its ×: close it and clear the highlights.
    CloseFind,
    /// The bot-check banner's **Open in sign-in window**.
    OpenSignInWindow,
    /// Close the error banner.
    DismissError,
}

// `Intent` and `Effect` are `Eq`; the floats here are sizes and points, never NaN.
impl Eq for BrowserPaneInput {}
impl Eq for BrowserPaneCommand {}

/// What the daemon answered.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneEvent {
    Input(BrowserPaneInput),
    /// The thread's tabs, from `browser.tabs.list` or `.subscribe`, or a change's answer.
    Tabs(BrowserTabs),
    /// `browser.tabs.open` answered.
    TabOpened(BrowserTab),
    /// `browser.tabs.find` answered the search for `query` on tab `tab_id`.
    Found {
        tab_id: BrowserTabId,
        query: String,
        found: BrowserFound,
    },
    /// An item of the stream started with `generation`.
    Stream {
        generation: u64,
        item: BrowserTabStream,
    },
    /// The stream started with `generation` could not start or broke off, with the reason.
    StreamFailed {
        generation: u64,
        message: String,
    },
    /// A call failed: the banner says so.
    Failed {
        message: String,
    },
}

/// What the model asks the driver to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum BrowserPaneCommand {
    /// Follow the thread's tabs (`browser.tabs.subscribe`), replacing any earlier follow; each
    /// list comes back as [`BrowserPaneEvent::Tabs`].
    SubscribeTabs {
        chat_id: ChatId,
    },
    UnsubscribeTabs,
    /// Stream a tab (`browser.tabs.stream`), replacing any earlier stream; each item comes back
    /// as [`BrowserPaneEvent::Stream`] with `generation`.
    Stream {
        tab_id: BrowserTabId,
        generation: u64,
        viewport: BrowserViewport,
    },
    /// Stop the stream (`browser.tabs.unstream`).
    Unstream,
    /// `browser.tabs.resize` for the stream's `viewer`.
    Resize {
        tab_id: BrowserTabId,
        viewer: u64,
        viewport: BrowserViewport,
    },
    Open {
        chat_id: ChatId,
        url: String,
    },
    Close {
        tab_id: BrowserTabId,
    },
    Select {
        tab_id: BrowserTabId,
    },
    Navigate {
        tab_id: BrowserTabId,
        url: String,
    },
    Back {
        tab_id: BrowserTabId,
    },
    Forward {
        tab_id: BrowserTabId,
    },
    Reload {
        tab_id: BrowserTabId,
    },
    Stop {
        tab_id: BrowserTabId,
    },
    Input {
        tab_id: BrowserTabId,
        viewport: BrowserViewport,
        input: BrowserInput,
    },
    /// `browser.tabs.find`: highlight `query` on the page and mark match `index`; an empty query
    /// clears. The answer comes back as [`BrowserPaneEvent::Found`].
    Find {
        tab_id: BrowserTabId,
        query: String,
        index: u32,
    },
    /// `browser.open`: the profile in a visible window, where a bot check can be passed.
    OpenSignInWindow,
}

/// One screencast frame: a base64 JPEG of a page whose viewport is `page_width` × `page_height`
/// CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserFrame {
    pub data: String,
    pub page_width: f64,
    pub page_height: f64,
}

/// A tab in the pane's strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserTabView {
    pub id: String,
    /// The page's title, else its host, else "New tab".
    pub title: String,
    pub url: String,
    pub selected: bool,
    pub loading: bool,
}

/// The banner over a page that is a bot check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotCheckView {
    pub message: String,
    /// "Open in sign-in window": sends [`BrowserPaneInput::OpenSignInWindow`].
    pub action_label: String,
}

/// The find bar over the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserFindView {
    pub query: String,
    /// "2 of 7", "No matches", or empty before the first answer.
    pub count_label: String,
    /// There are matches to step through.
    pub can_step: bool,
    /// Bumped each time the field should take the keyboard (each ⌘F).
    pub focus: u64,
    pub placeholder: String,
    pub next_label: String,
    pub previous_label: String,
    pub close_label: String,
}

/// What the Browser pane draws.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowserPaneView {
    pub tabs: Vec<BrowserTabView>,
    pub selected: Option<String>,
    /// The address bar's text: what the user is typing, else the selected page's address.
    pub address: String,
    /// Why the typed address cannot open.
    pub address_error: Option<String>,
    /// Bumped each time the address bar should take the focus (⌘L, a new tab).
    pub focus_address: u64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page is loading, or its first frame has not come yet: the bar's Stop shows in place of
    /// Reload while the page itself loads.
    pub loading: bool,
    /// The page itself is loading (Stop, not Reload).
    pub can_stop: bool,
    /// The selected page's latest frame, drawn at the pane's size.
    pub frame: Option<BrowserFrame>,
    pub bot_check: Option<BotCheckView>,
    /// The find bar, while it is open.
    pub find: Option<BrowserFindView>,
    /// No tabs yet: what to do.
    pub empty_message: Option<String>,
    pub error: Option<String>,
}

/// The stream of the selected tab.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Streaming {
    tab_id: BrowserTabId,
    generation: u64,
    /// The viewport the daemon lays the page out to.
    viewport: BrowserViewport,
    /// From the stream's `attached`; `browser.tabs.resize` needs it.
    viewer: Option<u64>,
}

/// The open find bar: its query, on which tab, and the daemon's last answer for that query.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Finding {
    query: String,
    tab_id: BrowserTabId,
    found: Option<BrowserFound>,
}

/// The Browser pane's model, one per thread.
#[derive(Debug, Default)]
pub struct BrowserPaneModel {
    chat_id: Option<ChatId>,
    tabs: Vec<BrowserTab>,
    /// The pane is on screen at this size.
    viewport: Option<BrowserViewport>,
    generation: u64,
    stream: Option<Streaming>,
    frame: Option<BrowserFrame>,
    /// What the user typed, while they edit the address bar.
    typed: Option<String>,
    address_error: Option<String>,
    focus_address: u64,
    /// The next committed address opens a new tab.
    new_tab: bool,
    error: Option<String>,
    find: Option<Finding>,
    focus_find: u64,
}

/// The label of a bot check's way out.
pub const OPEN_SIGN_IN_WINDOW: &str = "Open in sign-in window";

impl BrowserPaneModel {
    /// The pane of thread `chat_id` (none for a thread not started yet: it has no tabs).
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    /// The thread whose tabs these are.
    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        self.chat_id
    }

    /// Follow thread `chat_id` instead: the pane of the thread before is hidden (what that takes
    /// is returned) and forgotten. Stream generations keep counting, so an item of the old stream
    /// that arrives late is never taken for the new one's.
    pub fn retarget(&mut self, chat_id: Option<ChatId>) -> Vec<BrowserPaneCommand> {
        if chat_id == self.chat_id {
            return Vec::new();
        }
        let commands = self.hide();
        *self = Self {
            chat_id,
            generation: self.generation,
            ..Self::default()
        };
        commands
    }

    /// The pane shows.
    #[must_use]
    pub const fn visible(&self) -> bool {
        self.viewport.is_some()
    }

    fn selected(&self) -> Option<&BrowserTab> {
        self.tabs.iter().find(|tab| tab.selected)
    }

    fn selected_id(&self) -> Option<BrowserTabId> {
        self.selected().map(|tab| tab.id)
    }

    /// Apply an input or an answer; what to call, in order.
    pub fn update(&mut self, event: BrowserPaneEvent) -> Vec<BrowserPaneCommand> {
        match event {
            BrowserPaneEvent::Input(input) => self.input(input),
            BrowserPaneEvent::Tabs(tabs) => {
                if Some(tabs.chat_id) != self.chat_id {
                    return Vec::new();
                }
                self.tabs = tabs.tabs;
                self.follow_selected()
            }
            BrowserPaneEvent::TabOpened(tab) => {
                if Some(tab.chat_id) != self.chat_id {
                    return Vec::new();
                }
                // The daemon selects a new tab; the list that follows says so too.
                for other in &mut self.tabs {
                    other.selected = false;
                }
                let tab = BrowserTab {
                    selected: true,
                    ..tab
                };
                match self.tabs.iter_mut().find(|t| t.id == tab.id) {
                    Some(known) => *known = tab,
                    None => self.tabs.push(tab),
                }
                self.follow_selected()
            }
            BrowserPaneEvent::Found {
                tab_id,
                query,
                found,
            } => {
                if let Some(find) = self
                    .find
                    .as_mut()
                    .filter(|find| find.tab_id == tab_id && find.query == query)
                {
                    find.found = Some(found);
                }
                Vec::new()
            }
            BrowserPaneEvent::Stream { generation, item } => self.stream_item(generation, item),
            BrowserPaneEvent::StreamFailed {
                generation,
                message,
            } => {
                if self.stream.is_some_and(|s| s.generation == generation) {
                    self.stream = None;
                    self.error = Some(message);
                }
                Vec::new()
            }
            BrowserPaneEvent::Failed { message } => {
                self.error = Some(message);
                Vec::new()
            }
        }
    }

    fn input(&mut self, input: BrowserPaneInput) -> Vec<BrowserPaneCommand> {
        match input {
            BrowserPaneInput::Show { viewport } => self.show(viewport),
            BrowserPaneInput::Hide => self.hide(),
            BrowserPaneInput::Resize { viewport } => self.resize(viewport),
            BrowserPaneInput::SetAddress { text } => {
                self.typed = Some(text);
                self.address_error = None;
                Vec::new()
            }
            BrowserPaneInput::CommitAddress => self.commit_address(),
            BrowserPaneInput::CancelAddress => {
                self.typed = None;
                self.address_error = None;
                self.new_tab = false;
                Vec::new()
            }
            BrowserPaneInput::FocusAddress => {
                self.focus_address += 1;
                Vec::new()
            }
            BrowserPaneInput::NewTab => {
                if self.chat_id.is_none() {
                    return Vec::new();
                }
                self.new_tab = true;
                self.typed = Some(String::new());
                self.address_error = None;
                self.focus_address += 1;
                Vec::new()
            }
            BrowserPaneInput::OpenUrl { url } => match (self.chat_id, normalize_address(&url)) {
                (Some(chat_id), Ok(url)) => {
                    self.new_tab = false;
                    self.typed = None;
                    vec![BrowserPaneCommand::Open { chat_id, url }]
                }
                (_, Err(message)) => {
                    self.error = Some(message);
                    Vec::new()
                }
                (None, Ok(_)) => Vec::new(),
            },
            BrowserPaneInput::SelectTab { tab_id } => match tab_id.parse() {
                Ok(tab_id) => self.select(tab_id),
                Err(_) => Vec::new(),
            },
            BrowserPaneInput::CloseTab { tab_id } => match tab_id.parse() {
                Ok(tab_id) => self.close(tab_id),
                Err(_) => Vec::new(),
            },
            BrowserPaneInput::CloseSelected => match self.selected_id() {
                Some(tab_id) => self.close(tab_id),
                None => Vec::new(),
            },
            BrowserPaneInput::Back => {
                self.on_selected(|tab_id| BrowserPaneCommand::Back { tab_id })
            }
            BrowserPaneInput::Forward => {
                self.on_selected(|tab_id| BrowserPaneCommand::Forward { tab_id })
            }
            BrowserPaneInput::Reload => {
                let mut commands = self.on_selected(|tab_id| BrowserPaneCommand::Reload { tab_id });
                // A tab the browser closed opens again when it is streamed again.
                if self.stream.is_none() {
                    commands.extend(self.follow_selected());
                }
                commands
            }
            BrowserPaneInput::Stop => {
                self.on_selected(|tab_id| BrowserPaneCommand::Stop { tab_id })
            }
            BrowserPaneInput::Page { input } => {
                // Input needs the tab open in the browser: a stream that is attached.
                match (self.stream, self.viewport) {
                    (Some(stream), Some(viewport)) if stream.viewer.is_some() => {
                        vec![BrowserPaneCommand::Input {
                            tab_id: stream.tab_id,
                            viewport,
                            input,
                        }]
                    }
                    _ => Vec::new(),
                }
            }
            BrowserPaneInput::OpenFind => {
                let Some(tab_id) = self.stream.map(|stream| stream.tab_id) else {
                    return Vec::new();
                };
                match &mut self.find {
                    Some(find) if find.tab_id == tab_id => {}
                    _ => {
                        self.find = Some(Finding {
                            query: String::new(),
                            tab_id,
                            found: None,
                        });
                    }
                }
                self.focus_find += 1;
                Vec::new()
            }
            BrowserPaneInput::SetFindQuery { text } => {
                let Some(find) = self.find.as_mut() else {
                    return Vec::new();
                };
                if find.query == text {
                    return Vec::new();
                }
                find.query = text;
                find.found = None;
                vec![BrowserPaneCommand::Find {
                    tab_id: find.tab_id,
                    query: find.query.clone(),
                    index: 0,
                }]
            }
            BrowserPaneInput::FindNext => self.step_find(true),
            BrowserPaneInput::FindPrevious => self.step_find(false),
            BrowserPaneInput::CloseFind => self.end_find(),
            BrowserPaneInput::OpenSignInWindow => vec![BrowserPaneCommand::OpenSignInWindow],
            BrowserPaneInput::DismissError => {
                self.error = None;
                Vec::new()
            }
        }
    }

    /// The next or previous match of the open find, wrapping; before any answer, the first.
    fn step_find(&mut self, next: bool) -> Vec<BrowserPaneCommand> {
        let Some(find) = self.find.as_mut().filter(|find| !find.query.is_empty()) else {
            return Vec::new();
        };
        let index = match find.found {
            Some(BrowserFound { count: 0, .. }) => return Vec::new(),
            Some(BrowserFound {
                count,
                current: Some(current),
            }) => {
                if next {
                    (current + 1) % count
                } else {
                    (current + count - 1) % count
                }
            }
            _ => 0,
        };
        vec![BrowserPaneCommand::Find {
            tab_id: find.tab_id,
            query: find.query.clone(),
            index,
        }]
    }

    /// Close the find bar, clearing its highlights from the page.
    fn end_find(&mut self) -> Vec<BrowserPaneCommand> {
        match self.find.take() {
            Some(find) if !find.query.is_empty() => vec![BrowserPaneCommand::Find {
                tab_id: find.tab_id,
                query: String::new(),
                index: 0,
            }],
            _ => Vec::new(),
        }
    }

    fn on_selected(
        &self,
        command: impl FnOnce(BrowserTabId) -> BrowserPaneCommand,
    ) -> Vec<BrowserPaneCommand> {
        self.selected_id().map(command).into_iter().collect()
    }

    fn show(&mut self, viewport: BrowserViewport) -> Vec<BrowserPaneCommand> {
        if self.visible() {
            return self.resize(viewport);
        }
        self.viewport = Some(viewport);
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let mut commands = vec![BrowserPaneCommand::SubscribeTabs { chat_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn hide(&mut self) -> Vec<BrowserPaneCommand> {
        if !self.visible() {
            return Vec::new();
        }
        self.viewport = None;
        let mut commands = self.end_find();
        if self.stream.take().is_some() {
            commands.push(BrowserPaneCommand::Unstream);
        }
        if self.chat_id.is_some() {
            commands.push(BrowserPaneCommand::UnsubscribeTabs);
        }
        commands
    }

    fn resize(&mut self, viewport: BrowserViewport) -> Vec<BrowserPaneCommand> {
        if !self.visible() || self.viewport == Some(viewport) {
            return Vec::new();
        }
        self.viewport = Some(viewport);
        self.resize_stream()
    }

    /// Tell an attached stream the pane's size when the daemon lays the page out to another.
    fn resize_stream(&mut self) -> Vec<BrowserPaneCommand> {
        let (Some(stream), Some(viewport)) = (self.stream.as_mut(), self.viewport) else {
            return Vec::new();
        };
        let Some(viewer) = stream.viewer else {
            // Sent once it is attached.
            return Vec::new();
        };
        if stream.viewport == viewport {
            return Vec::new();
        }
        stream.viewport = viewport;
        vec![BrowserPaneCommand::Resize {
            tab_id: stream.tab_id,
            viewer,
            viewport,
        }]
    }

    /// Stream the selected tab while the pane shows: start, switch or stop the stream.
    fn follow_selected(&mut self) -> Vec<BrowserPaneCommand> {
        let selected = self.selected_id();
        let Some(viewport) = self.viewport else {
            return Vec::new();
        };
        if self.stream.is_some() && self.stream.map(|s| s.tab_id) == selected {
            return Vec::new();
        }
        self.frame = None;
        // The find bar was for the page before.
        let mut commands = self.end_find();
        match selected {
            Some(tab_id) => {
                self.generation += 1;
                self.stream = Some(Streaming {
                    tab_id,
                    generation: self.generation,
                    viewport,
                    viewer: None,
                });
                commands.push(BrowserPaneCommand::Stream {
                    tab_id,
                    generation: self.generation,
                    viewport,
                });
            }
            None => {
                if self.stream.take().is_some() {
                    commands.push(BrowserPaneCommand::Unstream);
                }
            }
        }
        commands
    }

    fn select(&mut self, tab_id: BrowserTabId) -> Vec<BrowserPaneCommand> {
        if !self.tabs.iter().any(|tab| tab.id == tab_id) {
            return Vec::new();
        }
        self.new_tab = false;
        self.typed = None;
        self.address_error = None;
        if self.selected_id() == Some(tab_id) {
            return Vec::new();
        }
        for tab in &mut self.tabs {
            tab.selected = tab.id == tab_id;
        }
        let mut commands = vec![BrowserPaneCommand::Select { tab_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn close(&mut self, tab_id: BrowserTabId) -> Vec<BrowserPaneCommand> {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Vec::new();
        };
        let closed = self.tabs.remove(index);
        // As the daemon does: the next tab, else the one before, takes the selection.
        let next = index.min(self.tabs.len().saturating_sub(1));
        if closed.selected
            && let Some(next) = self.tabs.get_mut(next)
        {
            next.selected = true;
            self.typed = None;
        }
        let mut commands = vec![BrowserPaneCommand::Close { tab_id }];
        commands.extend(self.follow_selected());
        commands
    }

    fn commit_address(&mut self) -> Vec<BrowserPaneCommand> {
        let Some(chat_id) = self.chat_id else {
            return Vec::new();
        };
        let text = self.typed.clone().unwrap_or_else(|| {
            self.selected()
                .map(|tab| tab.url.clone())
                .unwrap_or_default()
        });
        let url = match normalize_address(&text) {
            Ok(url) => url,
            Err(message) => {
                self.address_error = Some(message);
                return Vec::new();
            }
        };
        self.typed = None;
        self.address_error = None;
        match self.selected_id().filter(|_| !self.new_tab) {
            Some(tab_id) => {
                // The bar shows the address at once; the page's own follows from the stream.
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.url.clone_from(&url);
                }
                vec![BrowserPaneCommand::Navigate { tab_id, url }]
            }
            None => {
                self.new_tab = false;
                vec![BrowserPaneCommand::Open { chat_id, url }]
            }
        }
    }

    fn stream_item(&mut self, generation: u64, item: BrowserTabStream) -> Vec<BrowserPaneCommand> {
        let Some(stream) = self.stream.as_mut().filter(|s| s.generation == generation) else {
            return Vec::new();
        };
        let tab_id = stream.tab_id;
        match item {
            BrowserTabStream::Attached { viewer } => {
                stream.viewer = Some(viewer);
                // The pane may have changed size while the stream was starting.
                self.resize_stream()
            }
            BrowserTabStream::State { url, title, live } => {
                // A navigation cleared the highlights: the bar keeps its query, with no count.
                if let Some(find) = self.find.as_mut().filter(|find| find.tab_id == tab_id)
                    && self
                        .tabs
                        .iter()
                        .find(|tab| tab.id == tab_id)
                        .is_some_and(|tab| tab.url != url)
                {
                    find.found = None;
                }
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.url = url;
                    tab.title = title;
                    tab.live = Some(live);
                }
                Vec::new()
            }
            BrowserTabStream::Frame {
                data,
                page_width,
                page_height,
                ..
            } => {
                self.frame = Some(BrowserFrame {
                    data,
                    page_width,
                    page_height,
                });
                Vec::new()
            }
            BrowserTabStream::Closed => {
                self.stream = None;
                self.frame = None;
                self.find = None;
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.live = None;
                }
                Vec::new()
            }
        }
    }

    /// What the pane draws.
    #[must_use]
    pub fn view(&self) -> BrowserPaneView {
        let selected = self.selected();
        let live = selected.and_then(|tab| tab.live).unwrap_or_default();
        let address = match (&self.typed, selected) {
            (Some(typed), _) => typed.clone(),
            (None, Some(tab)) if !self.new_tab => tab.url.clone(),
            _ => String::new(),
        };
        let waiting = self.stream.is_some() && self.frame.is_none();
        BrowserPaneView {
            tabs: self.tabs.iter().map(tab_view).collect(),
            selected: selected.map(|tab| tab.id.to_string()),
            address,
            address_error: self.address_error.clone(),
            focus_address: self.focus_address,
            can_go_back: live.can_go_back,
            can_go_forward: live.can_go_forward,
            loading: live.loading || waiting,
            can_stop: live.loading,
            frame: self.frame.clone(),
            bot_check: live.bot_check.then(|| BotCheckView {
                message: "This site checks that you are human, which never finishes in this \
                          pane. Pass the check in the sign-in window, then reload."
                    .to_owned(),
                action_label: OPEN_SIGN_IN_WINDOW.to_owned(),
            }),
            find: self.find.as_ref().map(|find| self.find_view(find)),
            empty_message: (self.chat_id.is_some() && self.tabs.is_empty())
                .then(|| "Type an address above to open a page beside this thread.".to_owned()),
            error: self.error.clone(),
        }
    }
}

impl BrowserPaneModel {
    fn find_view(&self, find: &Finding) -> BrowserFindView {
        let count_label = match find.found {
            _ if find.query.is_empty() => String::new(),
            None => String::new(),
            Some(BrowserFound { count: 0, .. }) => "No matches".to_owned(),
            Some(BrowserFound {
                count,
                current: Some(current),
            }) => format!("{} of {count}", current + 1),
            Some(BrowserFound { count, .. }) => format!("{count} matches"),
        };
        BrowserFindView {
            query: find.query.clone(),
            count_label,
            can_step: find.found.is_some_and(|found| found.count > 0),
            focus: self.focus_find,
            placeholder: "Find on page".to_owned(),
            next_label: "Next match (\u{21a9})".to_owned(),
            previous_label: "Previous match (\u{21e7}\u{21a9})".to_owned(),
            close_label: "Close (Esc)".to_owned(),
        }
    }
}

fn tab_view(tab: &BrowserTab) -> BrowserTabView {
    let title = if !tab.title.trim().is_empty() {
        tab.title.trim().to_owned()
    } else if let Some(host) = host_of(&tab.url).filter(|host| !host.is_empty()) {
        host.to_owned()
    } else {
        "New tab".to_owned()
    };
    BrowserTabView {
        id: tab.id.to_string(),
        title,
        url: tab.url.clone(),
        selected: tab.selected,
        loading: tab.live.is_some_and(|live: BrowserTabLive| live.loading),
    }
}

/// The host (with any port) of an http or https address.
pub(crate) fn host_of(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    Some(
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host),
    )
}

/// The host of `authority` without its port.
pub(crate) fn host_name(authority: &str) -> &str {
    if let Some(end) = authority.strip_prefix('[').and_then(|rest| rest.find(']')) {
        return &authority[..end + 2];
    }
    authority.split(':').next().unwrap_or_default()
}

/// A host on this machine, where dev servers listen over plain http.
pub(crate) fn is_local(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.starts_with("127.")
        || host == "0.0.0.0"
        || host == "[::1]"
}

/// What the address bar opens for `text`: an http or https address as typed, or a bare host with
/// `https://` (`http://` for a local one, such as `localhost:3000`). Anything else, a reason.
pub fn normalize_address(text: &str) -> Result<String, String> {
    const ONLY_WEB: &str = "Only http and https addresses open here";
    let text = text.trim();
    if text.is_empty() {
        return Err("Type an address".to_owned());
    }
    if text.chars().any(char::is_whitespace) {
        return Err("Not an address: type one such as example.com".to_owned());
    }
    let lower = text.to_ascii_lowercase();
    if let Some((scheme, rest)) = lower.split_once("://") {
        if scheme != "http" && scheme != "https" {
            return Err(ONLY_WEB.to_owned());
        }
        if host_name(host_of(text).unwrap_or_default()).is_empty() || rest.is_empty() {
            return Err("The address has no host".to_owned());
        }
        return Ok(text.to_owned());
    }
    // `mailto:…`, `about:blank`, `javascript:…`: a scheme, not a host with a port.
    if let Some((scheme, rest)) = lower.split_once(':')
        && !scheme.contains('.')
        && !scheme.starts_with('[')
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-".contains(c))
        && !rest.starts_with(|c: char| c.is_ascii_digit())
    {
        return Err(ONLY_WEB.to_owned());
    }
    let authority = text.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host_name(authority);
    if is_local(host) {
        return Ok(format!("http://{text}"));
    }
    if host.is_empty() || !(host.contains('.') || host.starts_with('[')) {
        return Err("Not an address: type one such as example.com".to_owned());
    }
    Ok(format!("https://{text}"))
}

#[cfg(test)]
mod tests;
