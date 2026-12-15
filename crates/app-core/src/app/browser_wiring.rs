//! The app's wiring of a repository page's Browser sites block (plan 01a2631d): which repository
//! it is for, what reaches it, and the view. The model is [`crate::repository_browser`].

use ot_client::domain::RepositoryId;

use super::{App, Route};
use crate::effect::Effect;
use crate::repositories::RepositoryTab;
use crate::repository_browser::{
    self, RepositoryBrowser, RepositoryBrowserInput, RepositoryBrowserView,
};

impl App {
    /// The block follows the repository page on top, and is read again each time that page is
    /// come back to: the file and the global Allowed sites list change without telling.
    pub(super) fn repository_browser_sync(&mut self) -> Vec<Effect> {
        let Some(Route::Repository(id)) = self.tab.stack.last().cloned() else {
            self.repository_browser_shown = false;
            if let Some(model) = self.repository_browser.as_mut() {
                model.left();
            }
            return Vec::new();
        };
        let online = self.online();
        let came = !std::mem::replace(&mut self.repository_browser_shown, true);
        match self.repository_browser.as_mut() {
            Some(model) if model.repository_id() == id => {
                if came {
                    model.refresh(online)
                } else {
                    model.want(online)
                }
            }
            _ => self
                .repository_browser
                .insert(RepositoryBrowser::new(id))
                .want(online),
        }
    }

    /// Open `id`'s page, on the tab with the block, and scroll to it.
    pub(super) fn open_browser_sites(&mut self, id: RepositoryId) -> Vec<Effect> {
        let mut effects = Vec::new();
        if !matches!(self.tab.stack.last(), Some(Route::Repository(top)) if *top == id) {
            self.tab.stack.push(Route::Repository(id));
            effects.extend(self.enter());
        }
        if let Some(screen) = self
            .repository
            .as_mut()
            .filter(|screen| screen.repository_id() == id)
        {
            effects.extend(screen.set_tab(RepositoryTab::AgentSetup));
        }
        // `repository_browser_sync` runs after this and asks for the list.
        if self
            .repository_browser
            .as_ref()
            .map(RepositoryBrowser::repository_id)
            != Some(id)
        {
            self.repository_browser = Some(RepositoryBrowser::new(id));
        }
        if let Some(model) = self.repository_browser.as_mut() {
            model.reveal();
        }
        effects
    }

    pub(super) fn repository_browser_event(
        &mut self,
        event: repository_browser::Event,
    ) -> Vec<Effect> {
        let online = self.online();
        self.repository_browser
            .as_mut()
            .map_or_else(Vec::new, |model| model.update(event, online))
    }

    /// Read the list, and so the file, again: Refresh, or a reconnect.
    pub(super) fn repository_browser_refresh(&mut self) -> Vec<Effect> {
        let online = self.online();
        self.repository_browser
            .as_mut()
            .map_or_else(Vec::new, |model| model.refresh(online))
    }

    /// The daemon says a repository's settings or approvals changed.
    pub(super) fn repository_browser_changed(
        &mut self,
        repository_id: RepositoryId,
    ) -> Vec<Effect> {
        if self
            .repository_browser
            .as_ref()
            .map(RepositoryBrowser::repository_id)
            != Some(repository_id)
        {
            return Vec::new();
        }
        self.repository_browser_refresh()
    }

    pub(super) fn repository_browser_input(
        &mut self,
        repository_id: RepositoryId,
        input: RepositoryBrowserInput,
    ) -> Vec<Effect> {
        let online = self.online();
        self.repository_browser
            .as_mut()
            .filter(|model| model.repository_id() == repository_id)
            .map_or_else(Vec::new, |model| model.input(input, online))
    }

    /// The block of a repository's page.
    pub(super) fn repository_browser_view(
        &self,
        repository_id: RepositoryId,
    ) -> RepositoryBrowserView {
        self.repository_browser
            .as_ref()
            .filter(|model| model.repository_id() == repository_id)
            .map_or_else(
                || RepositoryBrowser::new(repository_id).view(self.online()),
                |model| model.view(self.online()),
            )
    }
}
