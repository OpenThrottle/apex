//! Shared by the headless integration tests: a sink that records frames, and waiting on them.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ot_app_core::driver::ViewSink;
use ot_app_core::{AppView, ScreenView};

#[derive(Default)]
pub(crate) struct Frames {
    views: Mutex<Vec<AppView>>,
    /// Every `terminal_bytes_ready` the driver raised, with when.
    ready: Mutex<Vec<(Instant, String)>>,
}

impl ViewSink for Frames {
    fn render(&self, view: AppView) {
        if let Ok(mut frames) = self.views.lock() {
            frames.push(view);
        }
    }

    fn terminal_bytes_ready(&self, terminal_id: &str) {
        if let Ok(mut ready) = self.ready.lock() {
            ready.push((Instant::now(), terminal_id.to_owned()));
        }
    }
}

impl Frames {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The newest frame, boxed: a view is some 25 KB, and a debug build keeps room for each one a
    /// test takes on its thread's 2 MB stack.
    pub(crate) fn last(&self) -> Option<Box<AppView>> {
        let frames = self.views.lock().ok()?;
        frames.last().cloned().map(Box::new)
    }

    pub(crate) fn count(&self) -> usize {
        self.views.lock().map(|f| f.len()).unwrap_or_default()
    }

    /// The `terminal_bytes_ready` calls so far, oldest first.
    pub(crate) fn ready(&self) -> Vec<(Instant, String)> {
        self.ready.lock().map(|r| r.clone()).unwrap_or_default()
    }

    /// Wait until the newest frame satisfies `ready`, up to five seconds.
    pub(crate) async fn until(
        &self,
        what: &str,
        ready: impl Fn(&AppView) -> bool,
    ) -> anyhow::Result<Box<AppView>> {
        let started = Instant::now();
        loop {
            if let Some(view) = self.last().filter(|v| ready(v)) {
                return Ok(view);
            }
            anyhow::ensure!(
                started.elapsed() < Duration::from_secs(5),
                "timed out waiting for {what}; last frame: {:?}",
                self.last().map(|v| v.screen)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

pub(crate) fn plans(view: &AppView) -> Option<&ot_app_core::PlansView> {
    match &view.screen {
        ScreenView::Plans { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn detail(view: &AppView) -> Option<&ot_app_core::PlanDetailView> {
    match &view.screen {
        ScreenView::PlanDetail { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn run(view: &AppView) -> Option<&ot_app_core::RunView> {
    match &view.screen {
        ScreenView::Run { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn search(view: &AppView) -> Option<&ot_app_core::SearchView> {
    match &view.screen {
        ScreenView::Search { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn projects(view: &AppView) -> Option<&ot_app_core::ProjectsView> {
    match &view.screen {
        ScreenView::Projects { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn project_detail(view: &AppView) -> Option<&ot_app_core::ProjectDetailView> {
    match &view.screen {
        ScreenView::ProjectDetail { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn editor(view: &AppView) -> Option<&ot_app_core::ProjectEditorView> {
    match &view.screen {
        ScreenView::ProjectEditor { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn repositories(view: &AppView) -> Option<&ot_app_core::RepositoriesView> {
    match &view.screen {
        ScreenView::Repositories { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn repository(view: &AppView) -> Option<&ot_app_core::RepositoryDetailView> {
    match &view.screen {
        ScreenView::RepositoryDetail { view } => Some(view),
        _ => None,
    }
}

pub(crate) fn usage(view: &AppView) -> Option<&ot_app_core::UsageScreenView> {
    match &view.screen {
        ScreenView::Usage { view } => Some(view),
        _ => None,
    }
}
