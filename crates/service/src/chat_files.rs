//! `chat.files.*`: the Files view of a thread (plan 01a29eaa, decisions 5, 10 to 14). Every path
//! is relative to one of the thread's checkouts and resolved here, inside it: no `..`, no absolute
//! path, no symlink that leaves the checkout. The client never touches the disk, so a paired phone
//! works the same.

use std::collections::HashSet;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Component, Path, PathBuf};

use ot_api::domain::{ATTACHMENT_CHUNK_BYTES, AttachmentMime, ChatId, CheckoutId};
use ot_api::{
    ApiError, CHAT_FILE_TEXT_MAX, ChatFileChunk, ChatFileContent, ChatFileEntry, ChatFileList,
    ChatFileWritten, Conflict, FileKind, RpcResult,
};
use ot_git::Git;
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::store_error;

/// How much of a file too large to open is looked at to tell what it is.
const SNIFF_BYTES: usize = 64 * 1024;

/// `relative` as `/`-separated normal components. Refuses an absolute path, `..`, `.git` and
/// anything that is not a plain relative path. The empty path is the root.
fn clean(relative: &str) -> Result<String, ApiError> {
    let mut parts = Vec::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name == ".git" || name.contains('\0') {
                    return Err(ApiError::Invalid(format!(
                        "{relative} is not a file of the checkout"
                    )));
                }
                parts.push(name.into_owned());
            }
            Component::CurDir => {}
            _ => {
                return Err(ApiError::Invalid(format!(
                    "{relative} is outside the checkout: use a path relative to it"
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

/// The real path of `relative` under `root`, which must exist and stay inside it once symlinks are
/// followed.
fn resolve(root: &Path, relative: &str) -> Result<(PathBuf, String), ApiError> {
    let relative = clean(relative)?;
    let root = ot_platform::files::canonicalize(root)
        .map_err(|_| ApiError::NotFound("folder of the checkout".to_owned()))?;
    let real = ot_platform::files::canonicalize(root.join(&relative)).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            ApiError::NotFound(relative.clone())
        } else {
            ApiError::Invalid(format!("cannot open {relative}: {err}"))
        }
    })?;
    if !real.starts_with(&root) {
        return Err(ApiError::Invalid(format!(
            "{relative} is outside the checkout"
        )));
    }
    Ok((real, relative))
}

fn fingerprint(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn io_error(path: &str, err: &std::io::Error) -> ApiError {
    ApiError::Internal(format!("could not access {path}: {err}"))
}

fn is_ignored(ignored: &HashSet<String>, relative: &str, dir: bool) -> bool {
    if dir && ignored.contains(&format!("{relative}/")) {
        return true;
    }
    if !dir && ignored.contains(relative) {
        return true;
    }
    let mut prefix = String::new();
    let parts: Vec<&str> = relative.split('/').collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        prefix.push_str(part);
        prefix.push('/');
        if ignored.contains(&prefix) {
            return true;
        }
    }
    false
}

fn read_content(real: &Path, name: &str) -> Result<ChatFileContent, ApiError> {
    let meta = std::fs::metadata(real).map_err(|err| io_error(name, &err))?;
    if !meta.is_file() {
        return Err(ApiError::Invalid(format!("{name} is not a file")));
    }
    let size = meta.len();
    if size > CHAT_FILE_TEXT_MAX {
        let mut head = Vec::new();
        std::fs::File::open(real)
            .and_then(|file| file.take(SNIFF_BYTES as u64).read_to_end(&mut head))
            .map_err(|err| io_error(name, &err))?;
        // A cut inside a character is still text.
        let head = match std::str::from_utf8(&head) {
            Err(err) if err.error_len().is_none() => &head[..err.valid_up_to()],
            _ => &head[..],
        };
        let mime = AttachmentMime::classify(head);
        return Ok(if mime.is_image() {
            ChatFileContent::Image { size, mime }
        } else {
            ChatFileContent::TooLarge { size, mime }
        });
    }
    let bytes = std::fs::read(real).map_err(|err| io_error(name, &err))?;
    let mime = AttachmentMime::classify(&bytes);
    if mime.is_image() {
        return Ok(ChatFileContent::Image { size, mime });
    }
    if mime == AttachmentMime::Text {
        let fingerprint = fingerprint(&bytes);
        if let Ok(text) = String::from_utf8(bytes) {
            return Ok(ChatFileContent::Text {
                text,
                fingerprint,
                size,
            });
        }
    }
    Ok(ChatFileContent::Binary {
        size,
        mime: AttachmentMime::File,
    })
}

impl Service {
    /// `chat.files.list`.
    pub(crate) async fn chat_files_list_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        dir: Option<String>,
        show_ignored: bool,
    ) -> RpcResult<ChatFileList> {
        let root = self.chat_checkout_dir(chat_id, checkout_id).await?;
        let ignored: HashSet<String> =
            ot_git::ignored_paths(&Git::new("git"), &root, &CancellationToken::new())
                .await
                .unwrap_or_default()
                .into_iter()
                .collect();
        let dir = dir.unwrap_or_default();
        tokio::task::spawn_blocking(move || {
            let (real, dir) = resolve(&root, &dir)?;
            let mut entries = Vec::new();
            for found in std::fs::read_dir(&real).map_err(|err| io_error(&dir, &err))? {
                let found = found.map_err(|err| io_error(&dir, &err))?;
                let name = found.file_name().to_string_lossy().into_owned();
                if name == ".git" {
                    continue;
                }
                let path = if dir.is_empty() {
                    name.clone()
                } else {
                    format!("{dir}/{name}")
                };
                // A symlink is what it points at; one that points nowhere is a file.
                let meta = std::fs::metadata(found.path()).ok();
                let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
                let hidden = is_ignored(&ignored, &path, is_dir);
                if hidden && !show_ignored {
                    continue;
                }
                entries.push(ChatFileEntry {
                    name,
                    path,
                    kind: if is_dir {
                        FileKind::Dir
                    } else {
                        FileKind::File
                    },
                    size: (!is_dir).then(|| meta.map_or(0, |meta| meta.len())),
                    ignored: hidden,
                });
            }
            entries.sort_by(|a, b| {
                (a.kind == FileKind::File, a.name.to_lowercase(), &a.name).cmp(&(
                    b.kind == FileKind::File,
                    b.name.to_lowercase(),
                    &b.name,
                ))
            });
            Ok::<_, ApiError>(ChatFileList { dir, entries })
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(Into::into)
    }

    /// `chat.files.read`.
    pub(crate) async fn chat_files_read_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    ) -> RpcResult<ChatFileContent> {
        let root = self.chat_checkout_dir(chat_id, checkout_id).await?;
        tokio::task::spawn_blocking(move || {
            let (real, name) = resolve(&root, &path)?;
            read_content(&real, &name)
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(Into::into)
    }

    /// `chat.files.write`: refused while a turn of the chat is queued or running, and when the
    /// file is not as it was read unless `overwrite`. The saved path is recorded so the agent's
    /// next turn hears of it.
    pub(crate) async fn chat_files_write_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        text: String,
        expected: String,
        overwrite: bool,
    ) -> RpcResult<ChatFileWritten> {
        let root = self.chat_checkout_dir(chat_id, checkout_id).await?;
        if self
            .store
            .chat_has_open_turn(chat_id)
            .await
            .map_err(store_error)?
        {
            return Err(ApiError::Conflict(Conflict::TurnRunning { chat_id }).into());
        }
        let written = tokio::task::spawn_blocking(move || {
            let (real, name) = resolve(&root, &path)?;
            if !std::fs::metadata(&real).is_ok_and(|meta| meta.is_file()) {
                return Err(ApiError::Invalid(format!("{name} is not a file")));
            }
            let current = std::fs::read(&real).map_err(|err| io_error(&name, &err))?;
            if !overwrite && fingerprint(&current) != expected {
                return Err(ApiError::Conflict(Conflict::ChangedOnDisk { path: name }));
            }
            std::fs::write(&real, text.as_bytes()).map_err(|err| io_error(&name, &err))?;
            Ok((
                name,
                ChatFileWritten {
                    fingerprint: fingerprint(text.as_bytes()),
                    size: text.len() as u64,
                },
            ))
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))??;
        self.store
            .record_chat_user_edit(chat_id, checkout_id, &written.0)
            .await
            .map_err(store_error)?;
        Ok(written.1)
    }

    /// `chat.files.bytes`: a piece of a file of any type, the way `attachment.read` serves one.
    pub(crate) async fn chat_files_bytes_now(
        &self,
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
        offset: u64,
    ) -> RpcResult<ChatFileChunk> {
        let root = self.chat_checkout_dir(chat_id, checkout_id).await?;
        tokio::task::spawn_blocking(move || {
            let (real, name) = resolve(&root, &path)?;
            let mut file = std::fs::File::open(&real).map_err(|err| io_error(&name, &err))?;
            let meta = file.metadata().map_err(|err| io_error(&name, &err))?;
            if !meta.is_file() {
                return Err(ApiError::Invalid(format!("{name} is not a file")));
            }
            file.seek(SeekFrom::Start(offset))
                .map_err(|err| io_error(&name, &err))?;
            let mut piece = Vec::new();
            file.take(ATTACHMENT_CHUNK_BYTES as u64)
                .read_to_end(&mut piece)
                .map_err(|err| io_error(&name, &err))?;
            Ok(ChatFileChunk {
                size: meta.len(),
                offset,
                data: ot_api::Base64Bytes(piece),
            })
        })
        .await
        .map_err(|err| ApiError::Internal(err.to_string()))?
        .map_err(Into::into)
    }
}
