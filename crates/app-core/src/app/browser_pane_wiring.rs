//! The app's wiring of a thread's Browser pane (plan 01a27bad): which thread the one model
//! follows, what reaches it, and the view. The model is [`crate::browser_pane`].
//!
//! The UI says when the pane is on screen: `Show` from the thread it is drawn for moves the model
//! to that thread (hiding the one before), and `Hide` from a thread the model no longer follows is
//! dropped, so a pane drawn for the next thread before the last one's is gone keeps streaming.
//!
//! **Browser pages.** A standalone Browser page (`Route::Browser`) is the same pane outside any
//! thread: its page id stands where a thread's goes, so the one model follows it the same way.
//! ⌘K's New browser tab asks otd for a page (`Effect::CreateBrowserPage`) and opens it in a
//! window tab of its own once made.

use ot_client::domain::{ChatId, CheckoutId, OpenedLinkTarget, ProjectActionId};

use super::window_tabs::WindowTabInput;
use super::{App, Route};
use crate::WidthClass;
use crate::browser_pane::{
    BrowserPaneCommand, BrowserPaneEvent, BrowserPaneInput, BrowserPaneModel, BrowserPaneView,
};
use crate::chat_changes::{ChangesInput, SidePane, ThreadPane};
use crate::client::ClientFailure;
use crate::conversation;
use crate::effect::Effect;
use crate::link_prefs::OpenLinksIn;
use crate::link_router::{self, LinkContext, LinkDestination, LinkFeatures};
use crate::terminal::AwaitedPreview;
use crate::toasts::Toast;

/// The Browser page a preview opened in, for an action run from no thread (plan 01a2bf50): running
/// it again goes back to it.
#[derive(Clone, Debug)]
pub(super) struct PreviewPage {
    action_id: ProjectActionId,
    checkout_id: CheckoutId,
    url: String,
    /// None while otd makes it.
    page_id: Option<ChatId>,
}

impl App {
    /// Open the previews that answered since this app ran their actions: in the pane of the thread
    /// each was run from, once that is on screen, or as a Browser page with no thread.
    pub(super) fn previews_sync(&mut self) -> Vec<Effect> {
        // Only a desktop app: on a phone the page would cover the thread.
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return Vec::new();
        }
        let focused = self.focused_thread();
        self.terminals
            .take_previews(focused)
            .into_iter()
            .flat_map(|preview| match preview.chat_id {
                Some(chat_id) => {
                    let mut effects = self.show_browser_pane();
                    effects.extend(self.reveal_in_browser(chat_id, preview.url, preview.fresh));
                    effects
                }
                None => self.open_preview_page(preview),
            })
            .collect()
    }

    /// Show `url` among the tabs of thread or Browser page `chat_id`, in the one that has it.
    fn reveal_in_browser(&mut self, chat_id: ChatId, url: String, reload: bool) -> Vec<Effect> {
        let mut commands = self.browser_pane.retarget(Some(chat_id));
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Input(
            BrowserPaneInput::RevealUrl { url, reload },
        )));
        self.effects(commands)
    }

    fn open_preview_page(&mut self, preview: AwaitedPreview) -> Vec<Effect> {
        let known = self.preview_pages.iter().position(|page| {
            page.action_id == preview.action_id && page.checkout_id == preview.checkout_id
        });
        if let Some(at) = known {
            let Some(page_id) = self.preview_pages[at].page_id else {
                // On its way.
                return Vec::new();
            };
            let target = super::TabTarget::Browser {
                page_id: page_id.to_string(),
            };
            if let Some(mut effects) = self.go_to_shown(&target) {
                effects.extend(self.reveal_in_browser(page_id, preview.url, preview.fresh));
                return effects;
            }
            // Its tab was closed.
            self.preview_pages.remove(at);
        }
        self.preview_pages.push(PreviewPage {
            action_id: preview.action_id,
            checkout_id: preview.checkout_id,
            url: preview.url.clone(),
            page_id: None,
        });
        vec![Effect::CreateBrowserPage {
            url: Some(preview.url),
        }]
    }

    /// The pane's commands as effects; a picked element goes to the composer instead, when it is
    /// the pane's thread's.
    fn effects(&mut self, commands: Vec<BrowserPaneCommand>) -> Vec<Effect> {
        let mut effects = Vec::new();
        for command in commands {
            match command {
                BrowserPaneCommand::AttachPageChip(chip) => {
                    if self.composer.chat_id().is_some()
                        && self.composer.chat_id() == self.browser_pane.chat_id()
                    {
                        effects.extend(
                            self.composer
                                .update(crate::composer::Event::PageChipAdded(chip)),
                        );
                    }
                }
                BrowserPaneCommand::AttachRecording { chat_id, path } => {
                    if self.composer.chat_id() == Some(chat_id) {
                        effects.extend(
                            self.composer
                                .update(crate::composer::Event::PathMentioned(path)),
                        );
                    }
                }
                command => effects.push(Effect::BrowserPane(command)),
            }
        }
        effects
    }

    pub(super) fn browser_pane_intent(
        &mut self,
        chat_id: Option<String>,
        input: BrowserPaneInput,
    ) -> Vec<Effect> {
        let mut commands = Vec::new();
        // The page defaults are read the first time a pane shows, if Settings has not yet.
        let mut extra = Vec::new();
        if matches!(input, BrowserPaneInput::Show { .. })
            && !self.browser_pane.visible()
            && self.settings.browser_page_defaults().is_none()
        {
            extra.push(Effect::LoadBrowserPages);
        }
        // Where pages may be drawn holds for every thread's pane.
        if matches!(
            input,
            BrowserPaneInput::NativeEngine { .. } | BrowserPaneInput::TunnelEngine { .. }
        ) {
            let commands = self.browser_pane.update(BrowserPaneEvent::Input(input));
            return self.effects(commands);
        }
        if let Some(text) = chat_id {
            let Ok(chat_id) = text.parse::<ChatId>() else {
                return Vec::new();
            };
            if self.browser_pane.chat_id() != Some(chat_id) {
                if !matches!(input, BrowserPaneInput::Show { .. }) {
                    return Vec::new();
                }
                commands = self.browser_pane.retarget(Some(chat_id));
            }
        } else if !self.browser_pane.visible() {
            // A shortcut acts on the pane on screen only.
            return Vec::new();
        }
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Input(input)));
        let mut effects = self.effects(commands);
        effects.extend(extra);
        effects
    }

    /// `Event::BrowserPageCreated`: open the new page in a window tab of its own, selected, with
    /// `url` in its first tab or, with none, its address bar taking the keyboard.
    pub(super) fn browser_page_created(
        &mut self,
        url: Option<String>,
        outcome: Result<ChatId, ClientFailure>,
    ) -> Vec<Effect> {
        let awaited = self
            .preview_pages
            .iter()
            .position(|page| page.page_id.is_none() && Some(&page.url) == url.as_ref());
        match (awaited, &outcome) {
            (Some(at), Ok(page_id)) => self.preview_pages[at].page_id = Some(*page_id),
            (Some(at), Err(_)) => {
                self.preview_pages.remove(at);
            }
            (None, _) => {}
        }
        let page_id = match outcome {
            Ok(page_id) => page_id,
            Err(failure) if failure.is_unreachable() => return Vec::new(),
            Err(failure) => {
                return vec![Effect::Toast(Toast::error_from(
                    "Could not open a browser tab",
                    &failure,
                ))];
            }
        };
        let mut effects = self.window_tab_intent(WindowTabInput::Open {
            target: super::TabTarget::Browser {
                page_id: page_id.to_string(),
            },
            background: false,
        });
        let mut commands = self.browser_pane.retarget(Some(page_id));
        let input = match url {
            Some(url) => BrowserPaneInput::OpenUrl { url },
            None => BrowserPaneInput::NewTab,
        };
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Input(input)));
        effects.extend(self.effects(commands));
        effects
    }

    /// What Browser page `page_id` is called: its selected tab's page while the pane follows it,
    /// else [`super::BROWSER_PAGE_TITLE`].
    pub(super) fn browser_page_title(&self, page_id: ChatId) -> String {
        self.known_browser_page_title(page_id)
            .unwrap_or_else(|| super::BROWSER_PAGE_TITLE.to_owned())
    }

    /// Browser page `page_id`'s selected page title, while the pane follows the page.
    pub(super) fn known_browser_page_title(&self, page_id: ChatId) -> Option<String> {
        (self.browser_pane.chat_id() == Some(page_id))
            .then(|| self.browser_pane.selected_title())
            .flatten()
    }

    /// The Browser page on screen, when the active tab shows one.
    fn browser_page_on_screen(&self) -> Option<ChatId> {
        match self.tab.stack.last() {
            Some(Route::Browser(page_id)) => Some(*page_id),
            _ => None,
        }
    }

    /// `Intent::OpenInBrowserPane`: show the Browser pane of the thread on screen (beside the
    /// chat in a wide window, unless the pane already shows) and open `url` in a new tab there.
    /// On a Browser page it opens there; with neither, the system browser opens it, or a new
    /// Browser page when it is on the machine of a daemon reached from another one.
    pub(super) fn open_in_browser_pane(&mut self, url: String) -> Vec<Effect> {
        if let Some(page_id) = self.browser_page_on_screen() {
            let mut commands = self.browser_pane.retarget(Some(page_id));
            commands.extend(
                self.browser_pane
                    .update(BrowserPaneEvent::Input(BrowserPaneInput::OpenUrl { url })),
            );
            return self.effects(commands);
        }
        let Some(chat_id) = self.focused_thread() else {
            // The daemon's localhost is not this device's: only a page of the app's reaches it.
            if self.settings.is_remote() && crate::dev_servers::is_local_link(&url) {
                return vec![Effect::CreateBrowserPage { url: Some(url) }];
            }
            return if crate::markdown::is_safe_link(&url) {
                vec![Effect::OpenUrl { url }]
            } else {
                Vec::new()
            };
        };
        let mut effects = self.show_browser_pane();
        let mut commands = self.browser_pane.retarget(Some(chat_id));
        commands.extend(
            self.browser_pane
                .update(BrowserPaneEvent::Input(BrowserPaneInput::OpenUrl { url })),
        );
        effects.extend(self.effects(commands));
        effects
    }

    /// `Intent::OpenLink`: a link clicked in the app, where [`link_router::route`] sends it. A
    /// page opens in the Browser pane of the
    /// thread on screen, or the system browser with none, unless Settings › Browser says web
    /// links open in the system browser; another scheme the browser before OpenThrottle opens.
    pub(super) fn open_link(&mut self, url: &str) -> Vec<Effect> {
        let open_links_in = self.settings.open_links_in();
        // Asked only when it matters: the answer comes from the system.
        let default_browser = self
            .config
            .default_browser
            .filter(|_| open_links_in == OpenLinksIn::SystemBrowser)
            .map(|status| status());
        let destination = link_router::route(
            url,
            &LinkContext {
                repositories: self.catalog.repositories(),
                features: LinkFeatures::SHIPPED,
                engine_host: self.browser_pane.engine_host(),
                open_links_in,
                default_browser: default_browser.as_ref(),
            },
        );
        match destination {
            LinkDestination::Thread { chat_id } => self.intent(crate::Intent::OpenChat {
                chat_id: Some(chat_id.to_string()),
            }),
            LinkDestination::ThreadElsewhere { chat_id, machine } => {
                self.open_thread_elsewhere(chat_id, machine)
            }
            LinkDestination::PullRequest {
                repository_id,
                number,
                ..
            } => self.open_pull_request(&repository_id.to_string(), number),
            LinkDestination::BrowserTab { url, .. } => self.open_in_browser_pane(url),
            LinkDestination::SystemBrowser { url } if crate::markdown::is_safe_link(&url) => {
                vec![Effect::OpenUrl { url }]
            }
            // The browser before OpenThrottle (the default browser while it is not), for the
            // schemes it is safe to hand over.
            LinkDestination::PreviousBrowser { url } if crate::markdown::is_safe_link(&url) => {
                vec![Effect::OpenInPreviousBrowser { url }]
            }
            LinkDestination::Draft(link) => self.open_prompt_link(link, true),
            // A path a reply wrote (`src/lib.rs:42`, `/work/repo/a.rs`) opens in the Files view of
            // the thread on screen (plan 01a29eaa).
            LinkDestination::Nothing
                if self
                    .conversation
                    .as_ref()
                    .is_some_and(|c| c.chat_id().is_some())
                    && (url.starts_with('/')
                        || url.starts_with("file://")
                        || crate::chat_files::looks_like_path(url)) =>
            {
                self.intent(crate::Intent::OpenFilePath {
                    path: url.to_owned(),
                })
            }
            LinkDestination::SystemBrowser { .. }
            | LinkDestination::PreviousBrowser { .. }
            | LinkDestination::Nothing => Vec::new(),
        }
    }

    /// `Intent::OpenOpenedLink`: a link the system opened in OpenThrottle (as the default
    /// browser, or as the app for `openthrottle:` links, on macOS and iOS). A thread link opens
    /// its thread in the tab that shows it, else a new tab; a pull request of a known repository
    /// opens its page on the Pull requests list; any other page lands
    /// where Settings › Browser says (`browser.openedLinkTarget`): a Browser page (the one on
    /// screen, else a new one), or the focused thread's Browser pane, a Browser page when no
    /// thread is on screen. A prompt link opens its draft (`open_prompt_link`). It never goes to
    /// the system browser, which is this app; another
    /// scheme goes to the browser before OpenThrottle. Before otd answers, and before the page
    /// defaults are read, it waits ([`Self::open_waiting_links`]).
    pub(super) fn open_opened_link(&mut self, url: String) -> Vec<Effect> {
        if !self.online() || self.opened_links_await_pages {
            self.opened_links.push(url);
            return Vec::new();
        }
        // A thread opens wherever pages land: it need not wait for the page defaults.
        if let Some((chat_id, machine)) = crate::chat_ref::parse_linked_chat_link(&url) {
            return self.open_thread_link(chat_id, machine);
        }
        // So does a prompt link: it opens a draft, never a page.
        if LinkFeatures::SHIPPED.prompt_links
            && let Some(link) = link_router::parse_prompt_link(&url)
        {
            return self.open_prompt_link(link, false);
        }
        let Some(target) = self
            .settings
            .browser_page_defaults()
            .map(|d| d.opened_links)
        else {
            self.opened_links.push(url);
            self.opened_links_await_pages = true;
            return vec![Effect::LoadBrowserPages];
        };
        self.route_opened_link(url, target)
    }

    /// Open a link macOS opened, a page landing where `target` says.
    pub(super) fn route_opened_link(
        &mut self,
        url: String,
        target: OpenedLinkTarget,
    ) -> Vec<Effect> {
        let destination = link_router::route(
            &url,
            &LinkContext {
                repositories: self.catalog.repositories(),
                features: LinkFeatures::SHIPPED,
                engine_host: self.browser_pane.engine_host(),
                // macOS handed it over because this app opens links: sending it to the system
                // browser would bounce it back.
                open_links_in: OpenLinksIn::OpenThrottle,
                default_browser: None,
            },
        );
        match destination {
            // The tab that shows it, else a new tab (`thread_links`).
            LinkDestination::Thread { chat_id } => self.open_thread_link(chat_id, None),
            LinkDestination::ThreadElsewhere { chat_id, machine } => {
                self.open_thread_link(chat_id, Some(machine))
            }
            // The Pull requests page, not a page or pane: where pages land does not apply.
            LinkDestination::PullRequest {
                repository_id,
                number,
                ..
            } => self.open_pull_request(&repository_id.to_string(), number),
            LinkDestination::BrowserTab { url, .. } => {
                let in_pane =
                    target == OpenedLinkTarget::ThreadPane && self.focused_thread().is_some();
                if in_pane || self.browser_page_on_screen().is_some() {
                    self.open_in_browser_pane(url)
                } else {
                    vec![Effect::CreateBrowserPage { url: Some(url) }]
                }
            }
            LinkDestination::PreviousBrowser { url } if crate::markdown::is_safe_link(&url) => {
                vec![Effect::OpenInPreviousBrowser { url }]
            }
            LinkDestination::Draft(link) => self.open_prompt_link(link, false),
            // Never with `OpenLinksIn::OpenThrottle`.
            LinkDestination::SystemBrowser { .. }
            | LinkDestination::PreviousBrowser { .. }
            | LinkDestination::Nothing => Vec::new(),
        }
    }

    /// The thread on screen, whose Browser pane [`Self::open_in_browser_pane`] opens a page in.
    fn focused_thread(&self) -> Option<ChatId> {
        self.thread_on_screen()
            .then(|| self.conversation.as_ref()?.chat_id())
            .flatten()
    }

    /// The page defaults answered (read, or not): the links waiting for them land, where
    /// `browser.openedLinkTarget` says or by default when it could not be read.
    pub(super) fn opened_links_pages_answered(&mut self) -> Vec<Effect> {
        if !self.opened_links_await_pages {
            return Vec::new();
        }
        self.opened_links_await_pages = false;
        let target = self
            .settings
            .browser_page_defaults()
            .map(|defaults| defaults.opened_links)
            .unwrap_or_default();
        std::mem::take(&mut self.opened_links)
            .into_iter()
            .flat_map(|url| self.route_opened_link(url, target))
            .collect()
    }

    /// The links macOS opened before otd answered, in the order they came.
    pub(super) fn open_waiting_links(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.opened_links)
            .into_iter()
            .flat_map(|url| self.open_opened_link(url))
            .collect()
    }

    /// Show the Browser pane of the thread on screen, beside the chat in a wide window, unless it
    /// already shows.
    pub(super) fn show_browser_pane(&mut self) -> Vec<Effect> {
        self.show_side_pane(SidePane::Browser)
    }

    /// The same for any pane beside the chat.
    pub(super) fn show_side_pane(&mut self, side: SidePane) -> Vec<Effect> {
        let pane = self
            .conversation
            .as_ref()
            .map(conversation::ConversationScreen::changes_pane)
            .unwrap_or_default();
        if pane.side() == Some(side) {
            return Vec::new();
        }
        let beside = self.width == WidthClass::Wide && pane.shows_chat();
        self.set_thread_pane(if beside { side.split() } else { side.alone() })
    }

    pub(super) fn set_thread_pane(&mut self, pane: ThreadPane) -> Vec<Effect> {
        let effects = self.conversation_intent(conversation::Event::Changes {
            chat_id: None,
            event: crate::chat_changes::Event::Input(ChangesInput::SetPane { pane }),
        });
        self.remember_thread_pane();
        effects
    }

    pub(super) fn browser_pane_event(&mut self, event: BrowserPaneEvent) -> Vec<Effect> {
        let commands = self.browser_pane.update(event);
        self.effects(commands)
    }

    /// The pane of thread `chat_id`: the model's when it follows that thread, else an empty one
    /// (its tabs come once the pane shows).
    pub(super) fn browser_pane_view(&self, chat_id: Option<&str>) -> BrowserPaneView {
        let chat_id = chat_id.and_then(|id| id.parse::<ChatId>().ok());
        if chat_id.is_some() && self.browser_pane.chat_id() == chat_id {
            self.browser_pane.view()
        } else {
            BrowserPaneModel::new(chat_id).view()
        }
    }
}
