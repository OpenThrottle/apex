//! `triage.prepare` (plan 01a2c5bb): a thread for an agent that investigates a problem with
//! OpenThrottle, in a folder of its own with a masked report, a playbook and the source code.
//!
//! Nothing runs here. The thread has no turn; its composer draft holds the report and the playbook
//! as attachments, and waits for the user to say what went wrong, pick an agent and send.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jsonrpsee::core::RpcResult;
use ot_api::domain::{Chat, ChatAccess, NewChat, UnixMillis};
use ot_api::{ApiError, Base64Bytes, ComposerDraftItem, ComposerDraftTarget, TriagePrepared};
use ot_git::Git;
use ot_triage::{
    Build, PLAYBOOK, PLAYBOOK_FILE, REPORT_FILE, Report, SOURCE_CLONE, SOURCE_FOLDER, Source,
    SourceRequest,
};

use crate::Service;
use crate::rpc::{DEFAULT_CHAT_DRIVER, store_error};

/// How long fetching the source may take. A client waits a minute for an answer.
const SOURCE_LIMIT: Duration = Duration::from_secs(45);
const DOCTOR_LIMIT: Duration = Duration::from_secs(20);
/// How much of the end of the log goes in the report.
const LOG_LINES: usize = 150;
/// How long a triage no thread uses is kept.
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The title of a triage the user has not named a problem for.
const TITLE: &str = "Triage an issue";
/// The most of the problem's title that goes in the thread's.
const TITLE_CHARS: usize = 120;

fn failed(what: &str, err: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(format!("could not {what}: {err}"))
}

/// What the composer holds when the thread opens.
fn draft_text(title: &str, body: &str) -> String {
    let problem = match (title, body) {
        ("", "") => String::new(),
        ("", text) | (text, "") => text.to_owned(),
        (title, body) => format!("{title}\n\n{body}"),
    };
    format!(
        "Triage a problem with OpenThrottle: follow the attached {PLAYBOOK_FILE}, and start with \
         {REPORT_FILE}.\n\nWhat went wrong: {problem}"
    )
}

impl Service {
    fn triage_root(&self) -> PathBuf {
        ot_triage::root(self.db_path.parent().unwrap_or(Path::new(".")))
    }

    pub(crate) async fn triage_prepare_now(
        &self,
        title: Option<String>,
        body: Option<String>,
        driver: Option<String>,
    ) -> RpcResult<TriagePrepared> {
        self.local_only("prepare a triage")?;
        self.refuse_while_updating()?;
        let title = title.unwrap_or_default().trim().to_owned();
        let body = body.unwrap_or_default().trim().to_owned();
        let root = self.triage_root();
        let folder = ot_triage::new_folder(&root).map_err(|err| failed("make a folder", err))?;
        let made = async {
            let (source, report) = self.triage_report(&root, &folder, &title, &body).await;
            write(&folder.join(REPORT_FILE), &report)?;
            write(&folder.join(PLAYBOOK_FILE), PLAYBOOK)?;
            let chat = self.triage_chat(&folder, &title, driver).await?;
            if let Err(err) = self.triage_draft(&chat, &report, &title, &body).await {
                let _ = self.store.delete_chat(chat.id).await;
                return Err(err);
            }
            Ok(TriagePrepared {
                chat,
                folder: folder.to_string_lossy().into_owned(),
                source: source.note(),
                has_source: !matches!(source, Source::Missing { .. }),
            })
        }
        .await;
        if made.is_err() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        made
    }

    /// Gather the report and check the source out, at the same time.
    async fn triage_report(
        &self,
        root: &Path,
        folder: &Path,
        title: &str,
        body: &str,
    ) -> (Source, String) {
        let home = crate::path_env::home()
            .map(|home| home.to_string_lossy().into_owned())
            .unwrap_or_default();
        let track = ot_api::version::track();
        let version = ot_api::version::version_str();
        let doctor = async {
            match &self.config.hooks {
                Some(hooks) => {
                    ot_triage::doctor(&hooks.ot_bin, &hooks.socket, &home, DOCTOR_LIMIT).await
                }
                None => "(this daemon does not know where ot is)".to_owned(),
            }
        };
        let git = Git::new("git");
        let (clone, into) = (root.join(SOURCE_CLONE), folder.join(SOURCE_FOLDER));
        let source = async {
            // One at a time: they share the clone.
            let _clone = self.triage_clone.lock().await;
            SourceRequest {
                git: &git,
                url: &self.config.triage_source,
                version,
                dev: track == ot_api::version::Track::Dev,
                clone: &clone,
                into: &into,
                limit: SOURCE_LIMIT,
            }
            .fetch()
            .await
        };
        let (doctor, source, os) = tokio::join!(doctor, source, ot_triage::os_description());
        let log = match self.config.log_dir.clone() {
            Some(dir) => {
                let home = home.clone();
                tokio::task::spawn_blocking(move || ot_triage::log_tail(&dir, LOG_LINES, &home))
                    .await
                    .unwrap_or_default()
            }
            None => None,
        };
        let report = Report {
            summary: format!("{title}\n\n{body}"),
            build: Some(Build {
                version: version.to_owned(),
                track: format!("{track:?}").to_lowercase(),
                os,
            }),
            no_daemon: None,
            doctor,
            log,
            source: Some(source.clone()),
        }
        .markdown(&home);
        (source, report)
    }

    /// The thread: supervised, in `folder`, on `driver` when that offers supervised or less.
    async fn triage_chat(
        &self,
        folder: &Path,
        title: &str,
        driver: Option<String>,
    ) -> RpcResult<Chat> {
        let offered = self.drivers.capabilities();
        let caps = [driver.as_deref(), Some(DEFAULT_CHAT_DRIVER)]
            .into_iter()
            .flatten()
            .filter_map(|id| offered.iter().find(|caps| caps.id == id))
            .find_map(|caps| Some((caps, caps.access_for(ChatAccess::Supervised)?)));
        let Some((caps, access)) = caps else {
            return Err(ApiError::Invalid(
                "no agent here can work supervised, which a triage needs".to_owned(),
            )
            .into());
        };
        let new = NewChat {
            id: None,
            title: match title {
                "" => TITLE.to_owned(),
                title => format!("Triage: {}", ot_triage::head_chars(title, TITLE_CHARS)),
            },
            // An unnamed one is named after what the user writes.
            title_set_by_user: !title.is_empty(),
            driver: caps.id.clone(),
            model: caps.default_model().map(|model| model.id.clone()),
            effort: caps.preselected_effort(),
            access,
            targets: Vec::new(),
        };
        self.store
            .create_chat_in_folder(new, &folder.to_string_lossy())
            .await
            .map_err(store_error)
    }

    /// Put the report, the playbook and a prompt to finish in the thread's composer.
    async fn triage_draft(
        &self,
        chat: &Chat,
        report: &str,
        title: &str,
        body: &str,
    ) -> RpcResult<()> {
        let mut items = Vec::new();
        for (name, text) in [(REPORT_FILE, report), (PLAYBOOK_FILE, PLAYBOOK)] {
            let attachment = self
                .attachment_upload_now(name, Base64Bytes(text.as_bytes().to_vec()))
                .await?;
            items.push(ComposerDraftItem {
                attachment_id: Some(attachment.id),
                context: None,
                markup: None,
            });
        }
        self.store
            .save_composer_draft(
                ComposerDraftTarget::Chat { chat_id: chat.id },
                &draft_text(title, body),
                &items,
                None,
                UnixMillis::now(),
            )
            .await
            .map_err(store_error)
    }

    /// Why a turn cannot start in `chat`'s own folder: it was deleted, as a deleted thread's is.
    pub(crate) fn own_folder_gone(chat: &Chat) -> Option<String> {
        let folder = chat.own_folder()?;
        (!Path::new(folder).is_dir()).then(|| {
            "this thread's triage folder was deleted: start another with Triage an issue".to_owned()
        })
    }

    /// Delete the triages older than a week that no thread uses, and the shared clone with the last
    /// of them. Returns how many it deleted.
    pub async fn sweep_triages(&self, now: SystemTime) -> RpcResult<usize> {
        let root = self.triage_root();
        if !root.is_dir() {
            return Ok(0);
        }
        let in_use: HashSet<PathBuf> = self
            .store
            .thread_folders_in_use()
            .await
            .map_err(store_error)?
            .into_iter()
            .map(PathBuf::from)
            .collect();
        // Held so that a triage being prepared keeps the clone it is using.
        let _clone = self.triage_clone.lock().await;
        let clone = root.join(SOURCE_CLONE);
        let deleted = {
            let (root, clone) = (root.clone(), clone.clone());
            tokio::task::spawn_blocking(move || {
                let mut deleted = 0;
                for folder in ot_triage::expired(&root, &in_use, KEEP, now) {
                    match std::fs::remove_dir_all(&folder) {
                        Ok(()) => deleted += 1,
                        Err(err) => {
                            tracing::warn!(%err, folder = %folder.display(), "could not delete an old triage");
                        }
                    }
                }
                let others = std::fs::read_dir(&root)
                    .is_ok_and(|entries| entries.flatten().any(|entry| entry.path() != clone));
                if deleted > 0 && !others {
                    let _ = std::fs::remove_dir_all(&clone);
                }
                deleted
            })
            .await
            .map_err(|err| failed("delete old triages", err))?
        };
        if deleted > 0 {
            ot_triage::forget_removed(&Git::new("git"), &clone).await;
            tracing::info!(deleted, "deleted old triages");
        }
        Ok(deleted)
    }
}

/// Write a file of a triage folder, which only this user can enter.
fn write(path: &Path, text: &str) -> RpcResult<()> {
    std::fs::write(path, text).map_err(|err| failed("write the triage's files", err).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_ends_where_the_user_writes_or_carries_what_they_wrote() {
        assert!(draft_text("", "").ends_with("What went wrong: "));
        assert!(draft_text("It hangs", "").ends_with("What went wrong: It hangs"));
        assert!(draft_text("It hangs", "On resize.").ends_with(": It hangs\n\nOn resize."));
    }
}
