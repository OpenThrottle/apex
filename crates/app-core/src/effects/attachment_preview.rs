//! The attachment preview's effects (plan 01a29437): read the file in pieces and work out what to
//! draw, or copy it out to open it.

use std::path::PathBuf;

use ot_client::domain::{Attachment, AttachmentId, ChatId, CheckoutId, attachment_file_name};

use crate::attachment_preview::Loaded;
use crate::attachments::{AttachmentImage, AttachmentImages, size_label};
use crate::client::{AppClient, ClientFailure, FailureKind, Fallible};
use crate::composer::markup::markup_key;

/// The attachment `id` and the start of its file: at least `limit` bytes of it, or all of it.
async fn read<C: AppClient>(
    client: &C,
    id: AttachmentId,
    whole: bool,
) -> Fallible<(Attachment, Vec<u8>)> {
    let first = client.attachment_read(id, 0).await?;
    let attachment = first.attachment;
    let mut bytes = first.data.0;
    let limit = if whole {
        None
    } else {
        ot_preview::read_limit(&attachment.file_name, &bytes)
    };
    let wanted = limit.map_or(attachment.byte_size, |limit| {
        attachment.byte_size.min(limit as u64)
    });
    while (bytes.len() as u64) < wanted {
        let piece = client.attachment_read(id, bytes.len() as u64).await?.data.0;
        if piece.is_empty() {
            return Err(failure("the file is shorter than it was"));
        }
        bytes.extend(piece);
    }
    Ok((attachment, bytes))
}

fn failure(message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Other, message.into())
}

pub(super) async fn load<C: AppClient>(
    client: &C,
    images: &AttachmentImages,
    id: AttachmentId,
) -> Fallible<Loaded> {
    let (attachment, bytes) = read(client, id, false).await?;
    let name = attachment.file_name.clone();
    let total = attachment.byte_size;
    // Drawing PDF pages takes a while: keep it off the async threads.
    let preview = tokio::task::spawn_blocking(move || ot_preview::preview(&name, bytes, total))
        .await
        .map_err(|_| failure("the file could not be previewed"))?;
    let loaded = Loaded {
        file_name: attachment.file_name,
        detail: format!("{} · {}", preview.type_label, size_label(total)),
        note: preview.note.clone(),
        markdown: matches!(preview.content, ot_preview::Content::Markdown { .. }),
    };
    images.put_preview(id.to_string(), preview);
    Ok(loaded)
}

/// A file of a checkout (the Files view): read in pieces through `chat.files.bytes` and worked
/// out as an attachment is, kept in the cache under `key`.
pub(super) async fn load_file<C: AppClient>(
    client: &C,
    images: &AttachmentImages,
    key: String,
    chat_id: ChatId,
    checkout_id: CheckoutId,
    path: String,
) -> Fallible<Loaded> {
    // Bytes the preview would not read anyway are not fetched.
    let mut bytes = Vec::new();
    let mut total: u64;
    let mut limit: Option<usize> = None;
    let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
    loop {
        let piece = client
            .chat_files_bytes(chat_id, checkout_id, path.clone(), bytes.len() as u64)
            .await?;
        total = piece.size;
        if piece.data.0.is_empty() {
            break;
        }
        bytes.extend(piece.data.0);
        limit = limit.or_else(|| ot_preview::read_limit(&name, &bytes));
        let wanted = limit.map_or(total, |limit| total.min(limit as u64));
        if bytes.len() as u64 >= wanted {
            break;
        }
    }
    let preview_name = name.clone();
    let preview =
        tokio::task::spawn_blocking(move || ot_preview::preview(&preview_name, bytes, total))
            .await
            .map_err(|_| failure("the file could not be previewed"))?;
    let loaded = Loaded {
        file_name: name,
        detail: format!("{} · {}", preview.type_label, size_label(total)),
        note: preview.note.clone(),
        markdown: matches!(preview.content, ot_preview::Content::Markdown { .. }),
    };
    images.put_preview(key, preview);
    Ok(loaded)
}

/// The whole of the image `id` into the cache, under the Mark up editor's key and its own.
pub(super) async fn load_whole<C: AppClient>(
    client: &C,
    images: &AttachmentImages,
    id: AttachmentId,
) -> Fallible<()> {
    let (attachment, bytes) = read(client, id, true).await?;
    let image = AttachmentImage {
        mime: attachment.mime.as_str().to_owned(),
        bytes,
    };
    if !images.contains(&id.to_string()) {
        images.put(id.to_string(), image.clone());
    }
    images.put(markup_key(id), image);
    Ok(())
}

/// Copy the file under the temporary folder, by its own name, and hand it to the system.
pub(super) async fn open<C: AppClient>(client: &C, id: AttachmentId, reveal: bool) -> Fallible<()> {
    let (attachment, bytes) = read(client, id, true).await?;
    let name = attachment_file_name(&attachment.file_name, "file");
    let path = tokio::task::spawn_blocking(move || write_copy(id, &name, &bytes))
        .await
        .map_err(|_| failure("the file could not be copied"))?
        .map_err(|err| failure(format!("the file could not be copied: {err}")))?;
    let flags: &[&str] = if reveal { &["-R"] } else { &[] };
    crate::driver::open_with_system(flags, path.to_string_lossy().into_owned());
    Ok(())
}

/// The copy of `bytes` as `name`, readable and writable by the user alone and never executable,
/// quarantined on macOS so the system checks it as it does a download before running anything.
fn write_copy(id: AttachmentId, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write as _;

    let folder = std::env::temp_dir()
        .join("openthrottle-attachments")
        .join(id.to_string());
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    let path = folder.join(name);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&path)?.write_all(bytes)?;
    // Windows' form of a quarantine: the mark of a file from the internet.
    #[cfg(windows)]
    {
        let mut mark = path.clone().into_os_string();
        mark.push(":Zone.Identifier");
        std::fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
    }
    #[cfg(target_os = "macos")]
    std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", "0081;00000000;OpenThrottle;"])
        .arg(&path)
        .status()
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other("could not quarantine the copy"))
            }
        })?;
    Ok(path)
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn the_copy_is_the_users_alone_and_not_executable() -> std::io::Result<()> {
        let id = AttachmentId::new_v7();
        write_copy(id, "run.command", b"first")?;
        // Opening again replaces the copy.
        let path = write_copy(id, "run.command", b"echo hi")?;
        assert_eq!(std::fs::read(&path)?, b"echo hi");
        assert_eq!(
            ot_platform::files::mode(&std::fs::metadata(&path)?),
            cfg!(unix).then_some(0o600)
        );
        if let Some(folder) = path.parent() {
            std::fs::remove_dir_all(folder)?;
        }
        Ok(())
    }
}
