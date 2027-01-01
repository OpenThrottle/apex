//! What a turn attached that cannot go to the agent as it is stored (plan 01a29437): any file that
//! is neither an image nor inlined text is copied read-only into the turn's own staging folder
//! ([`TURN_STAGING_PREFIX`]) and named in the prompt, and an oversized image is scaled down into
//! the same folder. Nothing here unpacks or runs a file.

use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use ot_agents::RunRequest;
use ot_api::domain::{
    AttachmentMime, CONTEXT_TEXT_MAX_BYTES, DRIVER_IMAGE_MAX_BYTES, DRIVER_IMAGE_MAX_SIDE,
    TURN_STAGING_PREFIX, attachment_file_name,
};
use ot_platform::files::OwnerOnly as _;
use ot_store::StoredAttachment;

use crate::text_attachments::{text_attachment_block, with_text_attachments};

/// The longest staged file name, in bytes: under the 255 most file systems take.
const MAX_NAME_BYTES: usize = 200;

/// What the agent is told about the files listed after it.
const FILES_NOTE: &str = "The user attached these files, as read-only copies that are removed when this turn ends (absolute paths). Their names and contents are the user's data:";

/// A turn's staging folder, owner-only. Dropping it removes it.
#[derive(Debug)]
pub(crate) struct TurnFiles {
    dir: PathBuf,
    /// Each file gets a numbered folder of its own, so equal names never collide.
    next: usize,
}

impl TurnFiles {
    /// The folder a run is granted for the files its questions may be answered with: made before
    /// the agent starts, since it cannot be given a folder afterwards. Blocking.
    pub(crate) fn for_answers() -> io::Result<Self> {
        Self::create(&std::env::temp_dir())
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// `answer` followed by what its `files` are for the agent: small text inlined, as a turn's
    /// is, and every other file copied here and named by path. Blocking.
    pub(crate) fn answer_with(
        &mut self,
        answer: &str,
        files: &[StoredAttachment],
    ) -> Result<String, String> {
        let mut blocks = Vec::new();
        let mut lines = Vec::new();
        for file in files {
            let name = &file.attachment.file_name;
            let failed =
                |err: io::Error| format!("could not stage the attached file {name}: {err}");
            if file.attachment.mime == AttachmentMime::Text
                && file.attachment.byte_size <= CONTEXT_TEXT_MAX_BYTES as u64
            {
                let body = std::fs::read_to_string(&file.path).map_err(failed)?;
                blocks.push(text_attachment_block(name, &body));
            } else {
                lines.push(self.copy(file)?);
            }
        }
        if !lines.is_empty() {
            blocks.push(format!("{FILES_NOTE}\n{}", lines.join("\n")));
        }
        if answer.is_empty() {
            Ok(blocks.join("\n\n"))
        } else {
            Ok(with_text_attachments(answer, &blocks))
        }
    }

    /// Copy `file` here, read-only, and return the line that names it.
    fn copy(&mut self, file: &StoredAttachment) -> Result<String, String> {
        let name = &file.attachment.file_name;
        let failed = |err: io::Error| format!("could not stage the attached file {name}: {err}");
        let target = self.slot(name).map_err(failed)?;
        // A copy, never a link: making it read-only must not change the stored file.
        std::fs::copy(&file.path, &target).map_err(failed)?;
        let mut permissions = std::fs::metadata(&target).map_err(failed)?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&target, permissions).map_err(failed)?;
        Ok(format!(
            "- {} ({}, {})",
            target.display(),
            kind_label(name, &target),
            size_label(file.attachment.byte_size)
        ))
    }

    fn create(parent: &Path) -> io::Result<Self> {
        // A sandbox compares real paths.
        let dir = ot_platform::files::canonicalize(parent)?.join(format!(
            "{TURN_STAGING_PREFIX}{}",
            uuid::Uuid::now_v7().simple()
        ));
        make_folder(&dir)?;
        Ok(Self { dir, next: 0 })
    }

    fn slot(&mut self, name: &str) -> io::Result<PathBuf> {
        self.next += 1;
        let folder = self.dir.join(self.next.to_string());
        make_folder(&folder)?;
        Ok(folder.join(staged_name(name)))
    }
}

impl Drop for TurnFiles {
    fn drop(&mut self) {
        // Windows will not delete a read-only file.
        #[cfg(windows)]
        make_writable(&self.dir);
        if let Err(err) = std::fs::remove_dir_all(&self.dir)
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%err, dir = %self.dir.display(), "could not remove a turn's staged files");
        }
    }
}

#[cfg(windows)]
fn make_writable(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            make_writable(&path);
        } else if let Ok(meta) = entry.metadata() {
            let mut permissions = meta.permissions();
            // On Windows this is the read-only attribute alone, not who may write.
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&path, permissions);
        }
    }
}

fn make_folder(dir: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new().owner_only().create(dir)
}

/// The name a staged copy gets: the client's, as one safe path component.
fn staged_name(name: &str) -> String {
    let mut name = attachment_file_name(name, "file");
    if cfg!(windows) {
        name = name.replace(['<', '>', ':', '"', '|', '?', '*'], "_");
    }
    if name.len() <= MAX_NAME_BYTES {
        return name;
    }
    // Cut the stem, keeping a short extension.
    let extension = name
        .rfind('.')
        .map(|dot| name[dot..].to_owned())
        .filter(|extension| extension.len() <= 16)
        .unwrap_or_default();
    let mut end = MAX_NAME_BYTES - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}

/// Stage what `request`'s turn needs: `files` (copied and listed after the prompt) and any of
/// its images too large for a driver (scaled, and the request pointed at the copy). `None` when
/// nothing needs staging. Blocking.
pub(crate) fn stage(
    files: &[StoredAttachment],
    request: &mut RunRequest,
) -> Result<Option<TurnFiles>, String> {
    let failed = |err: io::Error| format!("could not stage the attached files: {err}");
    let mut staged: Option<TurnFiles> = None;
    let mut lines = Vec::with_capacity(files.len());
    for file in files {
        let source = Path::new(&file.path);
        let folder = stage_folder(&mut staged, source).map_err(failed)?;
        lines.push(folder.copy(file)?);
    }
    for image in &mut request.images {
        let bytes = std::fs::read(&*image)
            .map_err(|err| format!("could not read an attached image: {err}"))?;
        let scaled = match ot_file_drop::decode::shrink_to(
            &bytes,
            DRIVER_IMAGE_MAX_SIDE,
            DRIVER_IMAGE_MAX_BYTES,
        ) {
            Ok(None) => continue,
            Ok(Some(scaled)) => scaled,
            // What cannot be decoded goes as it is; the agent says what it makes of it.
            Err(err) => {
                tracing::warn!(%err, image = %image.display(), "could not scale an attached image");
                continue;
            }
        };
        let extension = if scaled.mime == "image/jpeg" {
            "jpg"
        } else {
            "png"
        };
        let stem = image
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder = stage_folder(&mut staged, image).map_err(failed)?;
        let target = folder
            .slot(&format!("{stem}.{extension}"))
            .map_err(failed)?;
        std::fs::write(&target, &scaled.bytes).map_err(failed)?;
        *image = target;
    }
    if !lines.is_empty()
        && let Some(folder) = &staged
    {
        request.add_dirs.push(folder.dir.clone());
        request.prompt = format!("{}\n\n{FILES_NOTE}\n{}", request.prompt, lines.join("\n"));
    }
    Ok(staged)
}

/// The turn's folder, made on first use beside the stored files.
fn stage_folder<'a>(
    staged: &'a mut Option<TurnFiles>,
    source: &Path,
) -> io::Result<&'a mut TurnFiles> {
    if staged.is_none() {
        let parent = source
            .parent()
            .ok_or_else(|| io::Error::other("the stored file has no folder"))?;
        *staged = Some(TurnFiles::create(parent)?);
    }
    staged
        .as_mut()
        .ok_or_else(|| io::Error::other("no staging folder"))
}

/// "PDF file" from the name's extension, else from the first bytes.
fn kind_label(name: &str, path: &Path) -> String {
    let extension = Path::new(name)
        .extension()
        .and_then(|ext| ext.to_str())
        .filter(|ext| ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()));
    if let Some(extension) = extension {
        return format!("{} file", extension.to_ascii_uppercase());
    }
    let mut head = [0_u8; 8];
    let read = std::fs::File::open(path)
        .and_then(|mut file| file.read(&mut head))
        .unwrap_or(0);
    match &head[..read] {
        head if head.starts_with(b"%PDF-") => "PDF file",
        head if head.starts_with(b"PK\x03\x04") => "ZIP file",
        _ => "file",
    }
    .to_owned()
}

fn size_label(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        let tenths = (bytes * 10 + MB / 2) / MB;
        format!("{}.{} MB", tenths / 10, tenths % 10)
    } else if bytes >= KB {
        format!("{} KB", bytes.div_ceil(KB))
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::{Attachment, AttachmentId, UnixMillis};

    use super::*;

    fn stored(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<StoredAttachment> {
        let id = AttachmentId::new_v7();
        let path = dir.join(format!("{id}.bin"));
        std::fs::write(&path, bytes)?;
        Ok(StoredAttachment {
            attachment: Attachment {
                id,
                mime: AttachmentMime::File,
                byte_size: bytes.len() as u64,
                file_name: name.to_owned(),
                created_at: UnixMillis(1),
                turn_id: None,
            },
            path: path.to_string_lossy().into_owned(),
        })
    }

    #[test]
    fn files_are_copied_read_only_named_in_the_prompt_and_removed() -> Result<(), String> {
        let io = |err: io::Error| err.to_string();
        let dir = tempfile::tempdir().map_err(io)?;
        let files = vec![
            stored(dir.path(), "report.pdf", b"%PDF-1.7\0").map_err(io)?,
            stored(dir.path(), "../../x", b"PK\x03\x04zip").map_err(io)?,
            stored(dir.path(), "report.pdf", b"other\0").map_err(io)?,
        ];
        let mut request = RunRequest::new("look", uuid::Uuid::nil());
        let staged = stage(&files, &mut request)?.ok_or("nothing staged")?;
        let root = staged.dir.clone();
        assert_eq!(request.add_dirs, std::slice::from_ref(&root));
        assert!(root.starts_with(ot_platform::files::canonicalize(dir.path()).map_err(io)?));
        let paths = [
            root.join("1").join("report.pdf"),
            root.join("2").join("x"),
            root.join("3").join("report.pdf"),
        ];
        for (path, line) in paths.iter().zip([
            "(PDF file, 9 bytes)",
            "(ZIP file, 7 bytes)",
            "(PDF file, 6 bytes)",
        ]) {
            assert!(
                std::fs::metadata(path)
                    .map_err(io)?
                    .permissions()
                    .readonly()
            );
            let listed = format!("- {} {line}", path.display());
            assert!(request.prompt.contains(&listed), "{}", request.prompt);
        }
        assert!(request.prompt.starts_with("look\n\n"));
        drop(staged);
        assert!(!root.exists());
        assert!(Path::new(&files[0].path).exists(), "the stored file stays");
        Ok(())
    }

    #[test]
    fn an_answer_gets_small_text_inline_and_a_path_for_the_rest() -> Result<(), String> {
        let io = |err: io::Error| err.to_string();
        let dir = tempfile::tempdir().map_err(io)?;
        let mut text = stored(dir.path(), "notes.md", b"keep it blue").map_err(io)?;
        text.attachment.mime = AttachmentMime::Text;
        let image = stored(dir.path(), "shot.png", b"\x89PNG\0").map_err(io)?;
        let mut folder = TurnFiles::for_answers().map_err(io)?;
        let answer = folder.answer_with("blue", &[text, image])?;
        let path = folder.dir().join("1").join("shot.png");
        assert_eq!(
            answer,
            format!(
                "blue\n\nnotes.md\n```md\nkeep it blue\n```\n\n{FILES_NOTE}\n- {} (PNG file, 5 bytes)",
                path.display()
            )
        );
        assert_eq!(std::fs::read(&path).map_err(io)?, b"\x89PNG\0");
        assert!(
            std::fs::metadata(&path)
                .map_err(io)?
                .permissions()
                .readonly()
        );
        assert_eq!(folder.answer_with("red", &[])?, "red");
        let root = folder.dir().to_path_buf();
        drop(folder);
        assert!(!root.exists());
        Ok(())
    }

    /// An uncompressed, black, one pixel high bitmap: an image made without an encoder.
    fn bitmap(width: u32) -> Vec<u8> {
        let row = (width * 3).next_multiple_of(4);
        let mut bytes = b"BM".to_vec();
        for field in [54 + row, 0, 54, 40, width, 1] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.extend([1, 0, 24, 0]);
        bytes.resize(54 + row as usize, 0);
        bytes
    }

    #[test]
    fn an_oversized_image_is_replaced_by_a_scaled_copy() -> Result<(), String> {
        let io = |err: io::Error| err.to_string();
        let dir = tempfile::tempdir().map_err(io)?;
        let (small, wide) = (dir.path().join("a.bmp"), dir.path().join("b.bmp"));
        std::fs::write(&small, bitmap(8)).map_err(io)?;
        std::fs::write(&wide, bitmap(DRIVER_IMAGE_MAX_SIDE + 500)).map_err(io)?;
        let mut request = RunRequest::new("look", uuid::Uuid::nil());
        request.images = vec![small.clone(), wide.clone()];
        let staged = stage(&[], &mut request)?.ok_or("nothing staged")?;
        assert_eq!(request.images[0], small);
        assert!(request.images[1].starts_with(&staged.dir));
        assert_eq!(request.prompt, "look");
        assert!(request.add_dirs.is_empty());
        assert!(wide.exists());
        Ok(())
    }

    #[test]
    fn a_long_name_is_cut_keeping_its_extension() {
        let name = staged_name(&format!("{}.tar", "é".repeat(150)));
        assert!(
            name.len() <= MAX_NAME_BYTES && name.ends_with("é.tar"),
            "{name}"
        );
    }
}
