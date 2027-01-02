//! The seam to the exporter of traces (OT plan 01a2d21b). The exporter itself lives in `otd`,
//! beside its logging, so its dependencies stay out of this crate.

use std::fmt;
use std::sync::Arc;

use jsonrpsee::core::RpcResult;
use ot_api::domain::{SettingKey, SettingsScope};
use ot_api::{ApiError, TraceExportState, TraceExportTest};

use crate::Service;

/// Sends otd's spans to the user's own receiver.
pub trait TraceExport: fmt::Debug + Send + Sync {
    /// The `diagnostics.otlpTracesUrl` setting is now `url`. Takes effect at once; never blocks.
    fn set_saved_url(&self, url: Option<String>);

    fn state(&self) -> TraceExportState;

    /// Send one span and wait for the answer. Blocks for up to the send's timeout.
    fn test(&self) -> TraceExportTest;
}

/// A daemon that exports nothing: tests' services.
#[derive(Debug, Default)]
pub struct NoTraceExport;

impl TraceExport for NoTraceExport {
    fn set_saved_url(&self, _url: Option<String>) {}

    fn state(&self) -> TraceExportState {
        TraceExportState::default()
    }

    fn test(&self) -> TraceExportTest {
        TraceExportTest {
            ok: false,
            error: Some("this daemon has no exporter".to_owned()),
        }
    }
}

impl Service {
    /// Hand the saved address to the exporter, at start and after the setting changed.
    pub(crate) async fn refresh_trace_export(&self) {
        let saved = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::DiagnosticsOtlpTracesUrl)
            .await;
        match saved {
            Ok(value) => self
                .config
                .trace_export
                .set_saved_url(value.as_ref().and_then(|v| v.as_str()).map(str::to_owned)),
            Err(err) => tracing::warn!(%err, "cannot read where to send traces"),
        }
    }

    pub(crate) async fn test_trace_export(&self) -> RpcResult<TraceExportTest> {
        let exporter = Arc::clone(&self.config.trace_export);
        tokio::task::spawn_blocking(move || exporter.test())
            .await
            .map_err(|err| ApiError::Internal(err.to_string()).into())
    }
}
