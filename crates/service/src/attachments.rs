//! `attachment.upload` and `attachment.get` (plan b8f7f54e, ported from v1's attachment store),
//! and the pass that deletes the images no turn sent.
//!
//! The files live in the global `attachments.location` setting's folder,
//! `~/.openthrottle/attachments` unless changed, owner-only, one `<id>.<ext>` per image. Each row
//! keeps its file's absolute path, so moving the setting does not lose earlier images. A file is
//! written under a `.tmp-` name and renamed into place, so a reader never sees half of one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ot_api::domain::{
    Attachment, AttachmentId, AttachmentMime, CONTEXT_TEXT_MAX_BYTES, DEFAULT_ATTACHMENTS_ROOT,
    MAX_ATTACHMENT_BYTES, SettingKey, SettingsScope, TURN_STAGING_PREFIX, UnixMillis,
    attachment_file_name, expand_home,
};
use ot_api::{ApiError, AttachmentData, Base64Bytes, Conflict, RpcResult};
use tokio::sync::watch;

use crate::Service;
use crate::rpc::store_error;

/// The prefix of a file still being written. One left by a crash is deleted by the cleanup pass.
const TEMP_PREFIX: &str = ".tmp-";

/// How many rows the cleanup pass reads at a time.
const SWEEP_BATCH: u32 = 100;

/// How old a leftover `.tmp-` file must be before the cleanup pass deletes it: far longer than
/// any write takes.
const TEMP_MAX_AGE: Duration = Duration::from_secs(60 * 60);

/// How old a turn's staging folder ([`TURN_STAGING_PREFIX`]) must be before the cleanup pass
/// deletes it: a run removes its own when it ends, so one this old was left by a crash.
const STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

impl Service {
    /// The attachments folder: the stored location, else the default, `~` expanded.
    async fn attachments_folder(&self) -> RpcResult<PathBuf> {
        let stored = self
            .store
            .get_setting(SettingsScope::Global, SettingKey::AttachmentsLocation)
            .await
            .map_err(store_error)?
            .and_then(|value| value.as_str().map(str::to_owned));
        let location = stored.unwrap_or_else(|| DEFAULT_ATTACHMENTS_ROOT.to_owned());
        let home = crate::path_env::home();
        Ok(expand_home(&location, home.as_deref()))
    }

    pub(crate) async fn attachment_upload_now(
        &self,
        file_name: &str,
        data: Base64Bytes,
    ) -> RpcResult<Attachment> {
        let bytes = data.0;
        if bytes.is_empty() {
            return Err(ApiError::Invalid("an attachment cannot be empty".to_owned()).into());
        }
        let mime =
            AttachmentMime::classify(&bytes).ok_or(ApiError::Conflict(Conflict::AttachmentType))?;
        let max = if mime.is_image() {
            MAX_ATTACHMENT_BYTES
        } else {
            CONTEXT_TEXT_MAX_BYTES
        };
        if bytes.len() > max {
            return Err(ApiError::Conflict(Conflict::AttachmentTooLarge {
                len: bytes.len() as u64,
                max: max as u64,
            })
            .into());
        }
        let attachment = Attachment {
            id: AttachmentId::new_v7(),
            mime,
            byte_size: bytes.len() as u64,
            file_name: attachment_file_name(
                file_name,
                if mime.is_image() { "image" } else { "file" },
            ),
            created_at: UnixMillis::now(),
            turn_id: None,
        };
        let folder = self.attachments_folder().await?;
        let file = folder.join(format!("{}.{}", attachment.id, mime.extension()));
        let target = file.clone();
        tokio::task::spawn_blocking(move || write_file(&folder, &target, &bytes))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(|err| ApiError::Internal(format!("could not store the attachment: {err}")))?;
        if let Err(err) = self
            .store
            .insert_attachment(&attachment, &file.to_string_lossy())
            .await
        {
            let _ = tokio::fs::remove_file(&file).await;
            return Err(store_error(err));
        }
        Ok(attachment)
    }

    pub(crate) async fn attachment_get_now(&self, id: AttachmentId) -> RpcResult<AttachmentData> {
        let stored = self
            .store
            .get_attachment(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("attachment".to_owned()))?;
        let data = match tokio::fs::read(&stored.path).await {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ApiError::NotFound("attachment file".to_owned()).into());
            }
            Err(err) => {
                return Err(
                    ApiError::Internal(format!("could not read attachment {id}: {err}")).into(),
                );
            }
        };
        Ok(AttachmentData {
            attachment: stored.attachment,
            data: Base64Bytes(data),
        })
    }

    /// Delete the images no turn references that are older than `attachment_max_age`, rows first
    /// (so an image sent meanwhile keeps its file), and the current folder's leftover `.tmp-`
    /// files. Returns how many images it deleted.
    pub async fn sweep_attachments(&self) -> RpcResult<usize> {
        let max_age = i64::try_from(self.config.attachment_max_age.as_millis()).unwrap_or(i64::MAX);
        let before = UnixMillis(UnixMillis::now().0.saturating_sub(max_age));
        let mut deleted = 0;
        loop {
            let batch = self
                .store
                .unreferenced_attachments(before, SWEEP_BATCH)
                .await
                .map_err(store_error)?;
            let full = batch.len() == SWEEP_BATCH as usize;
            let mut progressed = false;
            for stored in batch {
                if !self
                    .store
                    .delete_unreferenced_attachment(stored.attachment.id)
                    .await
                    .map_err(store_error)?
                {
                    continue;
                }
                progressed = true;
                deleted += 1;
                match tokio::fs::remove_file(&stored.path).await {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => {
                        tracing::warn!(%err, path = %stored.path, "could not delete an attachment's file");
                    }
                }
            }
            if !full || !progressed {
                break;
            }
        }
        let folder = self.attachments_folder().await?;
        let _ = tokio::task::spawn_blocking(move || remove_stale_temps(&folder)).await;
        Ok(deleted)
    }

    /// Run the attachment cleanup pass now and then every `attachment_sweep_every`.
    pub(crate) async fn attachment_sweep_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let every = self
            .config
            .attachment_sweep_every
            .max(Duration::from_millis(1));
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    match self.sweep_attachments().await {
                        Ok(0) => {}
                        Ok(deleted) => tracing::info!(deleted, "deleted unsent attachments"),
                        Err(err) => tracing::warn!(%err, "the attachment cleanup pass failed"),
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }
}

/// Write `bytes` to `file` in `folder` (created owner-only): to a `.tmp-` file first, renamed
/// into place.
pub(crate) fn write_file(folder: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    let name = file
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let temp = folder.join(format!("{TEMP_PREFIX}{}", name.to_string_lossy()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&temp).and_then(|mut out| {
        out.write_all(bytes)?;
        out.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&temp, file));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    renamed
}

/// Delete the `.tmp-` files in `folder` older than [`TEMP_MAX_AGE`] (writes a crash cut short)
/// and the turn staging folders older than [`STAGING_MAX_AGE`] (runs a crash cut short).
fn remove_stale_temps(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let staging = name.starts_with(TURN_STAGING_PREFIX);
        if !staging && !name.starts_with(TEMP_PREFIX) {
            continue;
        }
        let max_age = if staging {
            STAGING_MAX_AGE
        } else {
            TEMP_MAX_AGE
        };
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if !old {
            continue;
        }
        let _ = if staging {
            std::fs::remove_dir_all(entry.path())
        } else {
            std::fs::remove_file(entry.path())
        };
    }
}
