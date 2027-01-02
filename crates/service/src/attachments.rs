//! `attachment.upload`, its chunked form `attachment.uploadBegin` … `uploadFinish` (plan
//! 01a29437) and `attachment.get` (plan b8f7f54e, ported from v1's attachment store), and the
//! pass that deletes the files no turn sent.
//!
//! The files live in the global `attachments.location` setting's folder,
//! `~/.openthrottle/attachments` unless changed, owner-only, one `<id>.<ext>` per file. Each row
//! keeps its file's absolute path, so moving the setting does not lose earlier images. A file is
//! written under a `.tmp-` name and renamed into place, so a reader never sees half of one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ot_api::domain::{
    ATTACHMENT_CHUNK_BYTES, Attachment, AttachmentId, AttachmentMime, DEFAULT_ATTACHMENTS_ROOT,
    DRIVER_IMAGE_MAX_BYTES, DRIVER_IMAGE_MAX_SIDE, MAX_ATTACHMENT_BYTES,
    MAX_INLINE_ATTACHMENT_BYTES, SettingKey, SettingsScope, TURN_STAGING_PREFIX, UnixMillis,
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

/// How long an upload may wait for its next chunk before a later `uploadBegin` drops it.
const UPLOAD_IDLE: Duration = Duration::from_secs(60 * 60);

/// The most uploads open at once: two full messages' worth.
const MAX_OPEN_UPLOADS: usize = 200;

/// The chunked uploads in flight, by the id each attachment will have.
#[derive(Debug, Default)]
pub(crate) struct Uploads(tokio::sync::Mutex<HashMap<AttachmentId, Upload>>);

#[derive(Debug)]
struct Upload {
    file_name: String,
    byte_size: u64,
    written: u64,
    /// The `.tmp-` file the pieces are appended to, in the folder the finished file stays in.
    temp: PathBuf,
    touched: Instant,
}

fn too_large(len: u64, max: usize) -> ApiError {
    ApiError::Conflict(Conflict::AttachmentTooLarge {
        len,
        max: max as u64,
    })
}

fn not_stored(err: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(format!("could not store the attachment: {err}"))
}

/// Run file work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> RpcResult<T> {
    Ok(tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(not_stored)?)
}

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
        if bytes.len() > MAX_INLINE_ATTACHMENT_BYTES {
            return Err(too_large(bytes.len() as u64, MAX_INLINE_ATTACHMENT_BYTES).into());
        }
        let attachment = new_attachment(AttachmentId::new_v7(), file_name, &bytes);
        let folder = self.attachments_folder().await?;
        let file = stored_path(&folder, &attachment);
        let target = file.clone();
        blocking(move || write_file(&folder, &target, &bytes)).await?;
        self.record_attachment(attachment, &file).await
    }

    pub(crate) async fn attachment_upload_begin_now(
        &self,
        file_name: String,
        byte_size: u64,
    ) -> RpcResult<AttachmentId> {
        if byte_size == 0 {
            return Err(ApiError::Invalid("an attachment cannot be empty".to_owned()).into());
        }
        if byte_size > MAX_ATTACHMENT_BYTES as u64 {
            return Err(too_large(byte_size, MAX_ATTACHMENT_BYTES).into());
        }
        let folder = self.attachments_folder().await?;
        let id = AttachmentId::new_v7();
        let temp = folder.join(format!("{TEMP_PREFIX}{id}.upload"));
        let mut uploads = self.uploads.0.lock().await;
        uploads.retain(|_, upload| {
            let live = upload.touched.elapsed() < UPLOAD_IDLE;
            if !live {
                let _ = std::fs::remove_file(&upload.temp);
            }
            live
        });
        if uploads.len() >= MAX_OPEN_UPLOADS {
            return Err(ApiError::Invalid(
                "too many uploads are in progress: wait for one to finish".to_owned(),
            )
            .into());
        }
        let created = temp.clone();
        blocking(move || {
            create_folder(&folder)?;
            new_file().open(&created).map(drop)
        })
        .await?;
        uploads.insert(
            id,
            Upload {
                file_name,
                byte_size,
                written: 0,
                temp,
                touched: Instant::now(),
            },
        );
        Ok(id)
    }

    pub(crate) async fn attachment_upload_chunk_now(
        &self,
        id: AttachmentId,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        let bytes = data.0;
        if bytes.is_empty() || bytes.len() > ATTACHMENT_CHUNK_BYTES {
            return Err(ApiError::Invalid(format!(
                "a chunk holds 1 to {ATTACHMENT_CHUNK_BYTES} bytes"
            ))
            .into());
        }
        let len = bytes.len() as u64;
        // Held while writing, so two chunks of one upload never interleave.
        let mut uploads = self.uploads.0.lock().await;
        let upload = uploads
            .get_mut(&id)
            .ok_or_else(|| ApiError::NotFound("upload".to_owned()))?;
        if offset != upload.written || len > upload.byte_size - upload.written {
            return Err(ApiError::Invalid(format!(
                "this chunk does not follow the {} bytes received of {}",
                upload.written, upload.byte_size
            ))
            .into());
        }
        let temp = upload.temp.clone();
        blocking(move || {
            use std::io::{Seek as _, Write as _};
            let mut file = std::fs::OpenOptions::new().write(true).open(temp)?;
            // Writing at the offset: a chunk that failed half way is overwritten on a retry.
            file.seek(std::io::SeekFrom::Start(offset))?;
            file.write_all(&bytes)
        })
        .await?;
        upload.written += len;
        upload.touched = Instant::now();
        Ok(())
    }

    pub(crate) async fn attachment_upload_finish_now(
        &self,
        id: AttachmentId,
    ) -> RpcResult<Attachment> {
        let upload = {
            let mut uploads = self.uploads.0.lock().await;
            let upload = uploads
                .get(&id)
                .ok_or_else(|| ApiError::NotFound("upload".to_owned()))?;
            if upload.written != upload.byte_size {
                return Err(ApiError::Invalid(format!(
                    "only {} of {} bytes were sent",
                    upload.written, upload.byte_size
                ))
                .into());
            }
            uploads
                .remove(&id)
                .ok_or_else(|| ApiError::NotFound("upload".to_owned()))?
        };
        let temp = upload.temp.clone();
        let (attachment, file) = blocking(move || {
            let bytes = std::fs::read(&temp)?;
            let attachment = new_attachment(id, &upload.file_name, &bytes);
            let folder = temp
                .parent()
                .ok_or_else(|| std::io::Error::other("no folder"))?;
            let file = stored_path(folder, &attachment);
            // Windows flushes only a file opened to write.
            std::fs::File::options()
                .write(true)
                .open(&temp)?
                .sync_all()?;
            std::fs::rename(&temp, &file)?;
            Ok((attachment, file))
        })
        .await?;
        self.record_attachment(attachment, &file).await
    }

    pub(crate) async fn attachment_upload_cancel_now(&self, id: AttachmentId) -> RpcResult<()> {
        if let Some(upload) = self.uploads.0.lock().await.remove(&id) {
            let _ = tokio::fs::remove_file(&upload.temp).await;
        }
        Ok(())
    }

    /// A new, unsent attachment with a copy of `id`'s file.
    pub(crate) async fn copy_attachment(&self, id: AttachmentId) -> RpcResult<AttachmentId> {
        let stored = self
            .store
            .get_attachment(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound(format!("attachment {id}")))?;
        let attachment = Attachment {
            id: AttachmentId::new_v7(),
            created_at: UnixMillis::now(),
            turn_id: None,
            ..stored.attachment
        };
        let folder = self.attachments_folder().await?;
        let file = stored_path(&folder, &attachment);
        let (from, target) = (PathBuf::from(stored.path), file.clone());
        blocking(move || {
            create_folder(&folder)?;
            std::io::copy(
                &mut std::fs::File::open(from)?,
                &mut new_file().open(target)?,
            )
            .map(drop)
        })
        .await?;
        Ok(self.record_attachment(attachment, &file).await?.id)
    }

    /// Record the attachment whose file is at `file`, removing the file when it cannot be.
    async fn record_attachment(
        &self,
        attachment: Attachment,
        file: &Path,
    ) -> RpcResult<Attachment> {
        if let Err(err) = self
            .store
            .insert_attachment(&attachment, &file.to_string_lossy())
            .await
        {
            let _ = tokio::fs::remove_file(file).await;
            return Err(store_error(err));
        }
        Ok(attachment)
    }

    /// One piece of a file as it was uploaded, unscaled: at most [`ATTACHMENT_CHUNK_BYTES`] from
    /// `offset`, with the attachment (its `byte_size` is the whole). Past the end it is empty.
    pub(crate) async fn attachment_read_now(
        &self,
        id: AttachmentId,
        offset: u64,
    ) -> RpcResult<AttachmentData> {
        let stored = self
            .store
            .get_attachment(id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("attachment".to_owned()))?;
        let path = stored.path.clone();
        let read = tokio::task::spawn_blocking(move || {
            use std::io::{Read as _, Seek as _};
            let mut file = std::fs::File::open(path)?;
            file.seek(std::io::SeekFrom::Start(offset))?;
            let mut piece = Vec::new();
            file.take(ATTACHMENT_CHUNK_BYTES as u64)
                .read_to_end(&mut piece)?;
            Ok::<_, std::io::Error>(piece)
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?;
        match read {
            Ok(piece) => Ok(AttachmentData {
                attachment: stored.attachment,
                data: Base64Bytes(piece),
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Err(ApiError::NotFound("attachment file".to_owned()).into())
            }
            Err(err) => {
                Err(ApiError::Internal(format!("could not read attachment {id}: {err}")).into())
            }
        }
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
        let mut attachment = stored.attachment;
        let data = if data.len() <= MAX_INLINE_ATTACHMENT_BYTES {
            data
        } else if !attachment.mime.is_image() {
            return Err(too_large(data.len() as u64, MAX_INLINE_ATTACHMENT_BYTES).into());
        } else {
            let scaled = tokio::task::spawn_blocking(move || {
                ot_file_drop::decode::shrink_to(
                    &data,
                    DRIVER_IMAGE_MAX_SIDE,
                    DRIVER_IMAGE_MAX_BYTES,
                )
            })
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(ApiError::Internal)?
            .ok_or_else(|| ApiError::Internal("the image was not scaled".to_owned()))?;
            attachment.mime =
                scaled
                    .mime
                    .parse()
                    .map_err(|err: ot_api::domain::AttachmentMimeError| {
                        ApiError::Internal(err.to_string())
                    })?;
            scaled.bytes
        };
        Ok(AttachmentData {
            attachment,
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

/// The record of a new attachment holding `bytes`.
fn new_attachment(id: AttachmentId, file_name: &str, bytes: &[u8]) -> Attachment {
    let mime = AttachmentMime::classify(bytes);
    Attachment {
        id,
        mime,
        byte_size: bytes.len() as u64,
        file_name: attachment_file_name(file_name, if mime.is_image() { "image" } else { "file" }),
        created_at: UnixMillis::now(),
        turn_id: None,
    }
}

/// Where an attachment's file goes: `<id>.<ext>`, never a name the client chose.
fn stored_path(folder: &Path, attachment: &Attachment) -> PathBuf {
    folder.join(format!("{}.{}", attachment.id, attachment.mime.extension()))
}

/// Create `folder`, owner-only.
fn create_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

/// Options creating a new owner-only file.
fn new_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Write `bytes` to `file` in `folder` (created owner-only): to a `.tmp-` file first, renamed
/// into place.
pub(crate) fn write_file(folder: &Path, file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    create_folder(folder)?;
    let name = file
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let temp = folder.join(format!("{TEMP_PREFIX}{}", name.to_string_lossy()));
    let written = new_file().open(&temp).and_then(|mut out| {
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
