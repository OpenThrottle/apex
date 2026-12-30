//! A file input whose files reach the app on every platform. Elsewhere Dioxus opens the system's file
//! dialog itself and hands over paths. On iOS it opens none and answers with no files, so there the input
//! keeps WebKit's own picker (Files, Photos, the camera), and the page reads what was chosen.

use dioxus::html::FileData;
use dioxus::prelude::*;
use serde::Deserialize;

/// Hides the input's events from Dioxus and sends the files as `[name, size, base64]`, with no
/// content for one over the limit or that cannot be read. Stops listening once the input is gone.
const PAGE_PICKER: &str = r"
const [id, limit] = await dioxus.recv();
const input = document.getElementById(id);
if (!input) return;
const mine = (event) => {
  if (!input.isConnected) {
    window.removeEventListener('click', mine, true);
    window.removeEventListener('input', mine, true);
    window.removeEventListener('change', mine, true);
    return;
  }
  if (event.target !== input) return;
  event.stopImmediatePropagation();
  if (event.type === 'change') take();
};
const read = (file) => new Promise((resolve) => {
  if (file.size > limit) return resolve([file.name, file.size, null]);
  const reader = new FileReader();
  reader.onload = () => resolve([file.name, file.size, reader.result.slice(reader.result.indexOf(',') + 1)]);
  reader.onerror = () => resolve([file.name, file.size, null]);
  reader.readAsDataURL(file);
});
const take = async () => {
  const files = await Promise.all([...input.files].map(read));
  // So that the same file can be chosen again.
  input.value = '';
  if (files.length) dioxus.send(files);
};
window.addEventListener('click', mine, true);
window.addEventListener('input', mine, true);
window.addEventListener('change', mine, true);
await new Promise(() => {});
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PickError {
    /// Its size in bytes. It was not read.
    TooLarge(usize),
    Unreadable(String),
}

/// A file the user chose, by its name without folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PickedFile {
    pub(crate) name: String,
    pub(crate) bytes: Result<Vec<u8>, PickError>,
}

/// A file as [`PAGE_PICKER`] sends it.
#[derive(Deserialize)]
struct PageFile(String, u64, Option<String>);

impl PageFile {
    fn picked(self, limit: usize) -> PickedFile {
        use base64::Engine as _;
        let Self(name, size, content) = self;
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let bytes = if size > limit {
            Err(PickError::TooLarge(size))
        } else {
            content
                .and_then(|text| base64::engine::general_purpose::STANDARD.decode(text).ok())
                .ok_or_else(|| PickError::Unreadable("the system did not hand it over".to_owned()))
        };
        PickedFile { name, bytes }
    }
}

async fn read(file: FileData, limit: usize) -> PickedFile {
    let size = usize::try_from(file.size()).unwrap_or(usize::MAX);
    let bytes = if size > limit {
        Err(PickError::TooLarge(size))
    } else {
        file.read_bytes()
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(|err| PickError::Unreadable(err.to_string()))
    };
    // The dialog's files are named by their whole path.
    let name = file.name();
    PickedFile {
        name: name.rsplit(['/', '\\']).next().unwrap_or(&name).to_owned(),
        bytes,
    }
}

/// The input. Put it in a `form`: the files of one outside a form do not reach the app. A file over
/// `limit` bytes is not read.
#[component]
pub(crate) fn FilePick(
    id: String,
    name: String,
    class: String,
    accept: String,
    #[props(default)] multiple: bool,
    limit: usize,
    onpick: EventHandler<Vec<PickedFile>>,
) -> Element {
    let listened = id.clone();
    rsx! {
        input {
            id: "{id}",
            r#type: "file",
            name: "{name}",
            class: "{class}",
            accept: "{accept}",
            multiple,
            onmounted: move |_| {
                let id = listened.clone();
                async move {
                    if !cfg!(target_os = "ios") {
                        return;
                    }
                    let mut page = document::eval(PAGE_PICKER);
                    let _ = page.send((id, limit));
                    while let Ok(files) = page.recv::<Vec<PageFile>>().await {
                        onpick.call(files.into_iter().map(|file| file.picked(limit)).collect());
                    }
                }
            },
            onchange: move |event| {
                let files = event.files();
                if !files.is_empty() {
                    spawn(async move {
                        let mut picked = Vec::with_capacity(files.len());
                        for file in files {
                            picked.push(read(file, limit).await);
                        }
                        onpick.call(picked);
                    });
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_the_page_read_arrives_whole_or_says_why_not() {
        let files: Vec<PageFile> = serde_json::from_str(
            r#"[["a.json", 2, "e30="], ["big.json", 9, null], ["gone.json", 2, null]]"#,
        )
        .expect("the page's message");
        let picked: Vec<_> = files.into_iter().map(|file| file.picked(8)).collect();
        assert_eq!(picked[0].bytes, Ok(b"{}".to_vec()));
        assert_eq!(picked[1].bytes, Err(PickError::TooLarge(9)));
        assert!(matches!(picked[2].bytes, Err(PickError::Unreadable(_))));
    }
}
