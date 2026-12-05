//! The demo daemon's embedding model and its download (`model.status`, `model.fetch`,
//! `model.fetchCancel`, `model.subscribeFetch`). The model is installed by default; a test or a
//! screenshot calls [`MemoryDaemon::set_model_present`] to take it away, and drives the download
//! by hand with `model_progress`, `finish_model_fetch` and `fail_model_fetch`.

use ot_client::{
    ModelFetchEvent, ModelFetchOutcome, ModelFetchProgress, ModelFetchStart, ModelFetchState,
    ModelStatus,
};
use tokio::sync::mpsc;

use super::MemoryDaemon;
use crate::client::ModelFetchStream;

/// The installed model's size in the demo, in bytes.
const SIZE: u64 = 138_400_000;

#[derive(Debug)]
pub(super) struct ModelState {
    pub(super) status: ModelStatus,
    watchers: Vec<mpsc::UnboundedSender<ModelFetchEvent>>,
    /// How many times `model.fetch` was called.
    fetch_calls: usize,
}

impl Default for ModelState {
    fn default() -> Self {
        Self {
            status: ModelStatus {
                dir: "~/.openthrottle/models/embedding".to_owned(),
                present: true,
                size_bytes: SIZE,
                loaded: true,
                revision: "demo".to_owned(),
                source: "https://huggingface.co".to_owned(),
                fetching: false,
                state: ModelFetchState::Idle,
                progress: None,
                error: None,
            },
            watchers: Vec::new(),
            fetch_calls: 0,
        }
    }
}

impl ModelState {
    fn emit(&mut self, event: &ModelFetchEvent) {
        self.watchers
            .retain(|watcher| watcher.send(event.clone()).is_ok());
    }

    /// Tell the followers how it ended and let go of them: the stream ends.
    fn end(&mut self, event: ModelFetchEvent) {
        self.emit(&event);
        self.watchers.clear();
    }
}

impl MemoryDaemon {
    /// The model is on disk (the default) or missing; a running download is dropped.
    pub fn set_model_present(&self, present: bool) {
        let mut state = self.state();
        let model = &mut state.model;
        model.status.present = present;
        model.status.size_bytes = if present { SIZE } else { 0 };
        model.status.fetching = false;
        model.status.state = ModelFetchState::Idle;
        model.status.progress = None;
        model.status.error = None;
        model.watchers.clear();
    }

    /// Stage the model for screenshots and demos (`OT_DEMO_MODEL`): `missing`, `downloading` (a
    /// download stuck at 42%) or `failed`. Searches then answer keyword-only, as without a model.
    pub(super) fn stage_model(&self, stage: Option<&str>) {
        if !matches!(stage, Some("missing" | "downloading" | "failed")) {
            return;
        }
        self.set_model_present(false);
        self.set_lexical(Some("the embedding model is not installed".to_owned()));
        let mut state = self.state();
        let status = &mut state.model.status;
        match stage {
            Some("downloading") => {
                status.fetching = true;
                status.state = ModelFetchState::Running;
                status.progress = Some(ModelFetchProgress {
                    phase: "downloading".to_owned(),
                    file: Some("onnx/model_quantized.onnx".to_owned()),
                    downloaded_bytes: 58_000_000,
                    total_bytes: 138_000_000,
                });
            }
            Some("failed") => {
                status.state = ModelFetchState::Failed;
                status.error = Some(
                    "Could not reach huggingface.co: the network connection was lost".to_owned(),
                );
            }
            _ => {}
        }
    }

    /// A running download moved: bytes on disk of `total`.
    pub fn model_progress(&self, phase: &str, downloaded_bytes: u64, total_bytes: u64) {
        let mut state = self.state();
        let progress = ModelFetchProgress {
            phase: phase.to_owned(),
            file: Some("onnx/model_quantized.onnx".to_owned()),
            downloaded_bytes,
            total_bytes,
        };
        state.model.status.state = ModelFetchState::Running;
        state.model.status.progress = Some(progress.clone());
        state.model.emit(&ModelFetchEvent::Progress { progress });
    }

    /// The download completed: the model is on disk.
    pub fn finish_model_fetch(&self) {
        let mut state = self.state();
        let status = &mut state.model.status;
        status.present = true;
        status.size_bytes = SIZE;
        status.fetching = false;
        status.state = ModelFetchState::Completed;
        status.progress = None;
        state.model.end(ModelFetchEvent::Finished);
    }

    /// The download failed with `message`.
    pub fn fail_model_fetch(&self, message: &str) {
        let mut state = self.state();
        let status = &mut state.model.status;
        status.fetching = false;
        status.state = ModelFetchState::Failed;
        status.progress = None;
        status.error = Some(message.to_owned());
        state.model.end(ModelFetchEvent::Failed {
            message: message.to_owned(),
        });
    }

    /// How many times `model.fetch` was called.
    #[must_use]
    pub fn model_fetch_calls(&self) -> usize {
        self.state().model.fetch_calls
    }

    pub(super) fn model_fetch_now(&self) -> crate::client::Fallible<ModelFetchStart> {
        let mut state = self.state();
        let model = &mut state.model;
        model.fetch_calls += 1;
        let outcome = if model.status.present {
            ModelFetchOutcome::AlreadyPresent
        } else if model.status.fetching {
            ModelFetchOutcome::Joined
        } else {
            model.status.fetching = true;
            model.status.state = ModelFetchState::Queued;
            model.status.error = None;
            model.status.progress = None;
            ModelFetchOutcome::Started
        };
        Ok(ModelFetchStart {
            outcome,
            status: model.status.clone(),
        })
    }

    pub(super) fn model_cancel_now(&self) -> ModelStatus {
        let mut state = self.state();
        if state.model.status.fetching {
            let status = &mut state.model.status;
            status.fetching = false;
            status.state = ModelFetchState::Cancelled;
            status.progress = None;
            state.model.end(ModelFetchEvent::Cancelled);
        }
        state.model.status.clone()
    }

    pub(super) fn model_subscribe_now(&self) -> ModelFetchStream {
        let mut state = self.state();
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(ModelFetchEvent::Snapshot {
            status: state.model.status.clone(),
        });
        if state.model.status.fetching {
            state.model.watchers.push(tx);
        }
        rx
    }
}
