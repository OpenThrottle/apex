//! Settings › Diagnostics' reads and actions (OT plan 01a2d21b). The log follow is the driver's
//! own, as it lives until it is ended.

use std::time::{SystemTime, UNIX_EPOCH};

use ot_client::TimeRange;
use ot_client::domain::{SettingKey, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::AppClient;
use crate::diagnostics::{DiagnosticsEffect, Event as Diagnostics, Loaded};
use crate::settings;

const KEY: SettingKey = SettingKey::DiagnosticsOtlpTracesUrl;

fn send(out: &Out, event: Diagnostics) {
    out.send(Event::Settings(settings::Event::Diagnostics(event)));
}

/// The last `ms` up to now.
fn last(ms: u64) -> TimeRange {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX));
    TimeRange {
        since_ms: Some(now.saturating_sub(ms)),
        until_ms: None,
    }
}

pub(super) async fn perform<C: AppClient>(client: &C, effect: DiagnosticsEffect, out: &Out) {
    match effect {
        DiagnosticsEffect::Load { range_ms } => {
            let history = client.diagnostics_history(last(range_ms)).await;
            send(out, Diagnostics::Loaded(Loaded::History(history)));
            let processes = client.diagnostics_processes().await;
            send(out, Diagnostics::Loaded(Loaded::Processes(processes)));
            let export = client.diagnostics_export_state().await;
            send(out, Diagnostics::Loaded(Loaded::Export(export)));
        }
        DiagnosticsEffect::LoadReports { range_ms } => {
            let failures = client.diagnostics_failures(last(range_ms)).await;
            send(out, Diagnostics::Loaded(Loaded::Failures(failures)));
            let traces = client.diagnostics_traces(last(range_ms)).await;
            send(out, Diagnostics::Loaded(Loaded::Traces(traces)));
        }
        DiagnosticsEffect::LoadLogDir => {
            let dir = client.log_dir().await.ok().flatten();
            send(out, Diagnostics::Loaded(Loaded::LogDir(dir)));
        }
        DiagnosticsEffect::LoadLogs { query, generation } => {
            let older = query.before.is_some();
            let result = client.diagnostics_logs(query).await;
            send(
                out,
                Diagnostics::Page {
                    generation,
                    older,
                    result,
                },
            );
        }
        DiagnosticsEffect::Tick { delay, generation } => {
            tokio::time::sleep(delay).await;
            send(out, Diagnostics::Tick { generation });
        }
        DiagnosticsEffect::Stop { pid, started_at_ms } => {
            let stopped = client.diagnostics_stop_process(pid, started_at_ms).await;
            send(out, Diagnostics::Stopped(stopped));
        }
        DiagnosticsEffect::SaveExportUrl { url } => {
            let saved = match url {
                Some(url) => {
                    client
                        .set_setting(SettingsScope::Global, KEY, url.into())
                        .await
                }
                None => client.clear_setting(SettingsScope::Global, KEY).await,
            };
            send(out, Diagnostics::ExportSaved(saved.map(|_| ())));
        }
        DiagnosticsEffect::TestExport => {
            let tested = client.diagnostics_export_test().await;
            send(out, Diagnostics::Tested(tested));
        }
        // The driver's own.
        DiagnosticsEffect::Follow { .. } | DiagnosticsEffect::Unfollow => {}
    }
}
