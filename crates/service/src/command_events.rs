//! The event file of a command run (plan 735b50a9, C4): what started it, as JSON in
//! `<data dir>/command-events/<run id>.json`, whose path the command gets in `OT_EVENT_FILE`.
//!
//! Every trigger writes one, before the run itself is written. A webhook's body is in it exactly as
//! it was sent, and so is an issue's or a pull request's text: nothing is shortened, defanged or
//! redacted as a prompt's values are, since nothing here is read as instructions or by a shell. A
//! webhook's credential headers are blanked. Only the user can
//! read the file, and it goes [`KEEP_MILLIS`] after its run was made, once that run has ended.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ot_api::domain::{
    Automation, AutomationId, AutomationRun, AutomationRunId, AutomationRunTrigger, UnixMillis,
    former_names,
};
use ot_store::StoreError;
use ot_webhook::{ItemData, event_headers};
use serde::Serialize;
use serde_json::Value;

use crate::Service;
use crate::command_runs::{private_file, private_folder};

/// The folder of the files, beside the database.
const EVENTS_FOLDER: &str = "command-events";
const KEEP_MILLIS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The request behind a webhook run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct WebhookCall<'a> {
    /// None for a local fire, which is no request.
    method: Option<&'a str>,
    /// By lower-case name; the values of one sent twice are joined with ", ".
    headers: BTreeMap<String, String>,
    /// The body as it was sent.
    body: &'a str,
    /// The body parsed; absent when it is not JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<&'a Value>,
}

impl<'a> WebhookCall<'a> {
    /// `secrets` are the automation's own (its signing secret and URL token): a header holding one is
    /// blanked, as every credential header is.
    pub(crate) fn new(
        method: Option<&'a str>,
        headers: &[(String, String)],
        secrets: &[&str],
        body: &'a str,
        payload: Option<&'a Value>,
    ) -> Self {
        let mut by_name = BTreeMap::<String, String>::new();
        for (name, value) in event_headers(headers, secrets) {
            by_name
                .entry(name.to_ascii_lowercase())
                .and_modify(|sent| {
                    sent.push_str(", ");
                    sent.push_str(&value);
                })
                .or_insert(value);
        }
        Self {
            method,
            headers: by_name,
            body,
            payload,
        }
    }
}

/// What the file holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Event<'a> {
    trigger: AutomationRunTrigger,
    /// Under its former name too, as the next: a script written before plan 73054dd5 reads that.
    #[serde(flatten, serialize_with = "former_names::automation_id::serialize")]
    automation_id: AutomationId,
    #[serde(flatten, serialize_with = "former_names::automation_name::serialize")]
    automation_name: &'a str,
    pub(crate) run_id: AutomationRunId,
    /// ISO 8601 in UTC: the fire time, or when a delivery arrived.
    due_at: String,
    #[serde(flatten)]
    webhook: Option<WebhookCall<'a>>,
    /// The issue or pull request, as its service has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    item: Option<&'a ItemData>,
}

impl<'a> Event<'a> {
    pub(crate) fn new(
        automation: &'a Automation,
        run_id: AutomationRunId,
        trigger: AutomationRunTrigger,
        due: UnixMillis,
    ) -> Self {
        Self {
            trigger,
            automation_id: automation.id,
            automation_name: &automation.draft.name,
            run_id,
            due_at: due.to_iso(),
            webhook: None,
            item: None,
        }
    }

    pub(crate) fn webhook(mut self, call: WebhookCall<'a>) -> Self {
        self.webhook = Some(call);
        self
    }

    pub(crate) fn item(mut self, item: &'a ItemData) -> Self {
        self.item = Some(item);
        self
    }

    pub(crate) fn write(&self, path: &Path) -> io::Result<()> {
        if let Some(folder) = path.parent() {
            private_folder(folder)?;
        }
        let mut json = serde_json::to_vec_pretty(self)?;
        json.push(b'\n');
        private_file(path)?.write_all(&json)
    }
}

/// Write the event at `from` to `to` for the run `run_id`, which starts another one over. Only the
/// run's id differs.
fn copy(from: &Path, to: &Path, run_id: AutomationRunId) -> io::Result<()> {
    let mut event: serde_json::Map<String, Value> = serde_json::from_slice(&std::fs::read(from)?)?;
    event.insert("runId".to_owned(), Value::String(run_id.to_string()));
    let mut json = serde_json::to_vec_pretty(&event)?;
    json.push(b'\n');
    private_file(to)?.write_all(&json)
}

/// When `path` was last written, in unix milliseconds.
fn written_at(path: &Path) -> io::Result<i64> {
    let since = std::fs::metadata(path)?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok(i64::try_from(since.as_millis()).unwrap_or(i64::MAX))
}

impl Service {
    fn command_events(&self) -> PathBuf {
        self.db_path.with_file_name(EVENTS_FOLDER)
    }

    /// Where a run's event file is.
    pub(crate) fn command_event(&self, run_id: AutomationRunId) -> PathBuf {
        self.command_events().join(format!("{run_id}.json"))
    }

    /// Make sure the event file of a run that is to run again is there. A fire by the clock or by
    /// hand can be written again from what is stored; what came from outside cannot.
    ///
    /// # Errors
    /// Why there is none, for the user.
    pub(crate) fn keep_event(
        &self,
        automation: &Automation,
        run: &AutomationRun,
    ) -> Result<(), String> {
        let path = self.command_event(run.id);
        if path.exists() {
            return Ok(());
        }
        // A "run now" on an item came from outside too.
        if run.trigger.is_outside() || automation.draft.spec.watches_items() {
            return Err("its event file is gone: they are deleted after 7 days".to_owned());
        }
        Event::new(automation, run.id, run.trigger, run.scheduled_for)
            .write(&path)
            .map_err(|err| format!("could not write its event file: {err}"))
    }

    /// Give `to`, a new run that starts `from` over, the same event.
    pub(crate) fn copy_event(&self, from: AutomationRunId, to: AutomationRunId) -> io::Result<()> {
        copy(&self.command_event(from), &self.command_event(to), to)
    }

    /// Delete the event files past their time. One whose run is still open stays, however old: the run
    /// may yet be resumed.
    pub(crate) async fn delete_old_events(&self, now: UnixMillis) -> Result<(), StoreError> {
        // No folder: no command has run yet.
        let Ok(files) = std::fs::read_dir(self.command_events()) else {
            return Ok(());
        };
        for path in files.flatten().map(|file| file.path()) {
            let Some(run_id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<AutomationRunId>().ok())
            else {
                continue;
            };
            let since = match self.store.get_automation_run(run_id).await? {
                Some(run) if run.status.is_open() => continue,
                Some(run) => run.created_at.0,
                // About to be written, or otd went away before it was.
                None => match written_at(&path) {
                    Ok(at) => at,
                    Err(_) => continue,
                },
            };
            if now.0.saturating_sub(since) < KEEP_MILLIS {
                continue;
            }
            if let Err(err) = std::fs::remove_file(&path) {
                tracing::warn!(%err, path = %path.display(), "could not delete an old event file");
            }
        }
        Ok(())
    }
}
