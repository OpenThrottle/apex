//! Files dropped on Windows. There the webview's own drop handler, which would name their paths, is off,
//! as it swallows HTML drag and drop (`window_config` in the launcher). Dioxus then reports no files
//! but still says what the page saw; the page keeps the files themselves, and hands over the bytes of
//! one when asked. It knows no path, so a dropped folder has no content and cannot be mentioned.

use std::any::Any;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use base64::Engine as _;
use dioxus::CapturedError;
use dioxus::html::bytes::Bytes;
use dioxus::html::{FileData, NativeFileData};
use dioxus::prelude::*;

type Reading<T> = Pin<Box<dyn Future<Output = Result<T, CapturedError>>>>;

/// Keeps the files of the last drops. A file dropped where nothing takes it would replace the page.
const KEEP: &str = r"
if (!window.__otDropped) {
  window.__otDropped = [];
  const holdsFiles = (event) => event.dataTransfer && [...event.dataTransfer.types].includes('Files');
  window.addEventListener('drop', (event) => {
    if (!holdsFiles(event)) return;
    window.__otDropped = [...window.__otDropped, ...event.dataTransfer.files].slice(-100);
  }, true);
  window.addEventListener('dragover', (event) => {
    if (!holdsFiles(event) || event.defaultPrevented) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'none';
  });
  window.addEventListener('drop', (event) => {
    if (holdsFiles(event)) event.preventDefault();
  });
}
";

/// Sends the base64 of the newest dropped file that is this one, or null.
const READ: &str = r"
const [name, size, modified] = await dioxus.recv();
const files = window.__otDropped || [];
const at = files.findLastIndex((file) =>
  file.name === name && file.size === size && file.lastModified === modified);
if (at < 0) return dioxus.send(null);
const [file] = files.splice(at, 1);
const reader = new FileReader();
reader.onload = () => dioxus.send(reader.result.slice(reader.result.indexOf(',') + 1));
reader.onerror = () => dioxus.send(null);
reader.readAsDataURL(file);
await new Promise(() => {});
";

/// Have the page keep what is dropped on it. Nothing where the system names the files.
pub(crate) fn use_page_drops() {
    use_hook(|| {
        if cfg!(windows) {
            document::eval(KEEP);
        }
    });
}

/// The files of a drop, as the page saw them.
pub(crate) fn files(event: &Event<DragData>) -> Vec<FileData> {
    event
        .data_transfer()
        .files()
        .into_iter()
        .map(|file| {
            FileData::new(PageFile {
                name: file.path().to_string_lossy().into_owned(),
                size: file.size(),
                modified: file.last_modified(),
                mime: file.content_type().filter(|mime| !mime.is_empty()),
            })
        })
        .collect()
}

#[derive(Clone)]
struct PageFile {
    name: String,
    size: u64,
    modified: u64,
    mime: Option<String>,
}

impl PageFile {
    async fn read(self) -> Result<Vec<u8>, CapturedError> {
        let mut page = document::eval(READ);
        page.send((&self.name, self.size, self.modified))?;
        decode(page.recv().await?)
    }
}

fn decode(content: Option<String>) -> Result<Vec<u8>, CapturedError> {
    content
        .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
        .ok_or_else(|| CapturedError::msg("the page could not read the dropped file"))
}

impl NativeFileData for PageFile {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn last_modified(&self) -> u64 {
        self.modified
    }

    /// Unknown.
    fn path(&self) -> PathBuf {
        PathBuf::new()
    }

    fn content_type(&self) -> Option<String> {
        self.mime.clone()
    }

    fn read_bytes(&self) -> Reading<Bytes> {
        let file = self.clone();
        Box::pin(async move { file.read().await.map(Bytes::from) })
    }

    fn byte_stream(
        &self,
    ) -> Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, CapturedError>> + Send + 'static>>
    {
        // The page is asked on the UI thread only, and nothing here streams a file.
        Box::pin(futures_util::stream::once(async {
            Err(CapturedError::msg("a dropped file is read whole"))
        }))
    }

    fn read_string(&self) -> Reading<String> {
        let file = self.clone();
        Box::pin(async move { Ok(String::from_utf8(file.read().await?)?) })
    }

    fn inner(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_file_comes_whole_or_not_at_all() {
        assert_eq!(decode(Some("e30=".to_owned())).ok(), Some(b"{}".to_vec()));
        // An empty file has no content after the comma.
        assert_eq!(decode(Some(String::new())).ok(), Some(Vec::new()));
        assert!(decode(None).is_err());
    }
}
