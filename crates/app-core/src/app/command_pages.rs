//! A page a terminal's command opened (plan 01a2bf4e): what the app shows for it.
//!
//! otd opens the page as a selected tab of the terminal's thread and says so to every client
//! (`TerminalEvent::OpenedUrl`). It never steals the screen:
//!
//! - A wide window showing that thread shows its Browser pane on the page.
//! - Any other gets a toast naming the terminal, with **Open** to go to the thread and the page. So
//!   does a narrow one (a phone), where the pane would cover the chat. The toast is keyed by the
//!   terminal: several pages in a row are one toast, on the last.
//!
//! In a window group one window reacts (`WindowGroup::command_page`). That window first reads the
//! thread's tabs, so a page whose tab is already closed does nothing.

use ot_client::domain::{BrowserTabId, ChatId};
use ot_client::{BrowserTabs, TerminalId, TerminalKind, TerminalSummary};

use super::{App, Effect, Intent, Route, TabTarget};
use crate::WidthClass;
use crate::browser_pane::{BrowserPaneEvent, BrowserPaneInput};
use crate::terminal::TerminalViewModel;
use crate::toasts::{Toast, ToastLink};

/// A page a command opened, as `TerminalEvent::OpenedUrl` names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPage {
    pub terminal_id: TerminalId,
    /// The terminal's thread, whose tab the page is.
    pub chat_id: ChatId,
    pub tab_id: BrowserTabId,
    pub url: String,
}

/// The host a page is on, as its address has it: `github.com`, `localhost:5173`.
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() { "a page" } else { host }
}

/// What a shell is called before any program retitles it: `zsh · apex`. Its live title is often the
/// whole command line that opened the page.
fn shell_name(shell: &TerminalSummary) -> String {
    let last = |path: &str| path.rsplit('/').next().unwrap_or_default().to_owned();
    let program = last(shell.command.split_whitespace().next().unwrap_or_default());
    let folder = match shell.checkout_id {
        Some(_) => last(shell.cwd.trim_end_matches('/')),
        None => "~".to_owned(),
    };
    format!("{program} · {folder}")
}

impl App {
    /// The thread on screen whose Browser pane this window can show: not a plan's chat dock, which
    /// has none.
    pub(crate) fn pane_thread(&self) -> Option<ChatId> {
        let on_screen = match self.tab.stack.last() {
            Some(Route::Chat) => true,
            Some(Route::Chats) => self.width == WidthClass::Wide,
            _ => false,
        };
        on_screen.then(|| self.thread_on_show()).flatten().flatten()
    }

    /// `Event::CommandPageFound`: show the page when it is still one of the thread's `tabs`, or
    /// say where it is. `asked` is the answer to [`Self::open_command_page`].
    pub(super) fn command_page_found(
        &mut self,
        page: CommandPage,
        asked: bool,
        tabs: Option<BrowserTabs>,
    ) -> Vec<Effect> {
        let Some(tabs) = tabs.filter(|t| t.tabs.iter().any(|tab| tab.id == page.tab_id)) else {
            return Vec::new();
        };
        let here = self.pane_thread() == Some(page.chat_id);
        if asked {
            // The user may have moved on since.
            return if here {
                self.show_command_tab(tabs, page.tab_id)
            } else {
                Vec::new()
            };
        }
        if !here || self.width != WidthClass::Wide {
            return vec![Effect::Toast(self.command_page_toast(page))];
        }
        // Not `page`'s own tab: one opened after it is selected by now.
        let selected = tabs
            .tabs
            .iter()
            .find(|tab| tab.selected)
            .map_or(page.tab_id, |tab| tab.id);
        let mut effects = self.show_browser_pane();
        effects.extend(self.show_command_tab(tabs, selected));
        effects
    }

    /// The toast's Open: go to the page's thread, in the tab that shows it or this one, with its
    /// Browser pane shown, then select the page's tab if it is still there.
    pub(super) fn open_command_page(&mut self, page: CommandPage) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.pane_thread() != Some(page.chat_id) {
            let chat_id = Some(page.chat_id.to_string());
            let target = TabTarget::Thread {
                chat_id: chat_id.clone(),
            };
            effects = match self.go_to_shown(&target) {
                Some(effects) => effects,
                None => self.intent(Intent::OpenChat { chat_id }),
            };
        }
        effects.extend(self.show_browser_pane());
        effects.push(Effect::FindCommandPage { page, asked: true });
        effects
    }

    /// Give the pane the thread's `tabs`, with `tab_id` selected.
    fn show_command_tab(&mut self, tabs: BrowserTabs, tab_id: BrowserTabId) -> Vec<Effect> {
        let mut commands = self.browser_pane.retarget(Some(tabs.chat_id));
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Tabs(tabs)));
        commands.extend(self.browser_pane.update(BrowserPaneEvent::Input(
            BrowserPaneInput::SelectTab {
                tab_id: tab_id.to_string(),
            },
        )));
        commands.into_iter().map(Effect::BrowserPane).collect()
    }

    /// "zsh · apex opened github.com", with the thread's title under it.
    fn command_page_toast(&self, page: CommandPage) -> Toast {
        let terminal = self
            .terminals
            .model(&page.terminal_id)
            .map(TerminalViewModel::summary)
            .map_or_else(
                || "A terminal".to_owned(),
                |t| match t.kind {
                    TerminalKind::Shell => shell_name(t),
                    TerminalKind::Action => self.terminal_title(t),
                },
            );
        let toast = Toast::info(format!("{terminal} opened {}", host_of(&page.url)))
            .with_key(format!("command-page-{}", page.terminal_id.0))
            .with_duration(super::watch::news_duration());
        let toast = match self.chat_list.chat(page.chat_id) {
            Some(item) => toast.with_body(item.chat.title.clone()),
            None => toast,
        };
        toast.with_link("Open", ToastLink::CommandPage(page))
    }
}

#[cfg(test)]
mod tests;
