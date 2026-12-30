//! Save a copy of a file of a thread's checkout (`Effect::DownloadChatFile`): the platform says
//! where, then the bytes come from otd piece by piece (`chat.files.bytes`) and are written there.
//! [`deliver`] does the same with bytes the app has already (`Effect::SaveTextFile`).

use std::path::{Path, PathBuf};

use ot_client::domain::{ChatId, CheckoutId};

use crate::client::{AppClient, ClientFailure, FailureKind, Fallible};
use crate::toasts::{Platform, Toast, ToastAction};

/// How a download ended.
#[derive(Debug)]
pub enum Outcome {
    /// The save panel was cancelled: nothing was read or written.
    Cancelled,
    /// The copy is at this path.
    Saved(PathBuf),
    Failed(ClientFailure),
}

impl Outcome {
    /// The toast that says how it went; none for a cancelled panel.
    #[must_use]
    pub fn toast(&self, name: &str) -> Option<Toast> {
        match self {
            Self::Cancelled => None,
            // iOS shares the copy from its temporary folder: no folder to name.
            Self::Saved(_) if cfg!(target_os = "ios") => {
                Some(Toast::success(format!("{name} is ready to share")))
            }
            Self::Saved(path) => {
                let shown = path.to_string_lossy().into_owned();
                let toast = Toast::success(format!("Saved {name}")).with_body(shown.clone());
                // Finder is macOS's; elsewhere the toast only says where it went.
                Some(if cfg!(target_os = "macos") {
                    toast.with_action(
                        "Reveal in Finder",
                        ToastAction::Reveal { path: shown },
                        true,
                    )
                } else {
                    toast
                })
            }
            Self::Failed(failure) => {
                Some(Toast::error_from(format!("Could not save {name}"), failure))
            }
        }
    }
}

/// Every byte of `path` of a checkout, read piece by piece.
///
/// # Errors
/// The first piece that fails, or a file that ends sooner than its size said.
pub async fn read_all<C: AppClient>(
    client: &C,
    chat_id: ChatId,
    checkout_id: CheckoutId,
    path: &str,
) -> Fallible<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        let piece = client
            .chat_files_bytes(chat_id, checkout_id, path.to_owned(), bytes.len() as u64)
            .await?;
        if piece.data.0.is_empty() {
            if (bytes.len() as u64) < piece.size {
                return Err(ClientFailure::new(
                    FailureKind::Other,
                    "the file is shorter than it was".to_owned(),
                ));
            }
            return Ok(bytes);
        }
        bytes.extend(piece.data.0);
        if bytes.len() as u64 >= piece.size {
            return Ok(bytes);
        }
    }
}

/// The folder a copy goes to when the platform has no save panel.
fn fallback_folder() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Downloads"))
        .filter(|folder| !cfg!(target_os = "ios") && folder.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// Ask where, read the file and write it there.
pub async fn run<C: AppClient>(
    client: &C,
    platform: Option<&dyn Platform>,
    chat_id: ChatId,
    checkout_id: CheckoutId,
    path: &str,
    name: &str,
) -> Outcome {
    deliver(platform, name, read_all(client, chat_id, checkout_id, path)).await
}

/// Ask where, then get the bytes and write them there: `bytes` is not awaited when the panel is
/// cancelled.
pub async fn deliver(
    platform: Option<&dyn Platform>,
    name: &str,
    bytes: impl Future<Output = Fallible<Vec<u8>>>,
) -> Outcome {
    let panel = platform.and_then(|platform| platform.save_file(name));
    let (destination, panelled) = match panel {
        Some(panel) => match panel.await {
            Some(chosen) => (chosen, true),
            None => return Outcome::Cancelled,
        },
        None => (fallback_folder().join(name), false),
    };
    let bytes = match bytes.await {
        Ok(bytes) => bytes,
        Err(failure) => return Outcome::Failed(failure),
    };
    let target = destination.clone();
    let written = tokio::task::spawn_blocking(move || write(&target, &bytes)).await;
    match written {
        Ok(Ok(())) => {
            if !panelled && let Some(platform) = platform {
                // The share sheet, where there is one (iOS).
                platform.share_file(&destination);
            }
            Outcome::Saved(destination)
        }
        Ok(Err(err)) => Outcome::Failed(ClientFailure::new(
            FailureKind::Other,
            format!("{}: {err}", destination.display()),
        )),
        Err(_) => Outcome::Failed(ClientFailure::new(
            FailureKind::Other,
            "the file could not be written".to_owned(),
        )),
    }
}

fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Demo;
    use crate::memory::MemoryDaemon;
    use ot_client::domain::ATTACHMENT_CHUNK_BYTES;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Panel {
        choose: Option<PathBuf>,
        asked: AtomicBool,
    }

    impl Platform for Panel {
        fn copy_text(&self, _text: &str) {}
        fn open_url(&self, _url: &str) {}
        fn save_file(&self, _name: &str) -> Option<crate::SaveFuture> {
            self.asked.store(true, Ordering::SeqCst);
            let choose = self.choose.clone();
            Some(Box::pin(async move { choose }))
        }
    }

    fn ids() -> (ChatId, CheckoutId) {
        (ChatId::new_v7(), CheckoutId::new_v7())
    }

    #[tokio::test]
    async fn a_binary_file_of_several_pieces_saves_byte_identical() {
        let daemon = MemoryDaemon::new(Demo::default());
        let (chat, checkout) = ids();
        let bytes: Vec<u8> = (0..(ATTACHMENT_CHUNK_BYTES * 2 + 12_345))
            .map(|i| (i * 31 % 256) as u8)
            .collect();
        daemon.set_file_bytes(checkout, "assets/blob.bin", bytes.clone());
        let dir = tempfile::tempdir().expect("dir");
        let dest = dir.path().join("blob.bin");
        let platform = Panel {
            choose: Some(dest.clone()),
            asked: AtomicBool::new(false),
        };
        let outcome = run(
            &daemon,
            Some(&platform),
            chat,
            checkout,
            "assets/blob.bin",
            "blob.bin",
        )
        .await;
        assert!(
            matches!(&outcome, Outcome::Saved(p) if *p == dest),
            "{outcome:?}"
        );
        assert_eq!(std::fs::read(&dest).expect("saved"), bytes);
        assert!(outcome.toast("blob.bin").is_some());
    }

    #[tokio::test]
    async fn a_cancelled_panel_reads_and_writes_nothing() {
        let daemon = MemoryDaemon::new(Demo::default());
        let (chat, checkout) = ids();
        daemon.set_file_bytes(checkout, "a.bin", vec![1, 2, 3]);
        let platform = Panel {
            choose: None,
            asked: AtomicBool::new(false),
        };
        let outcome = run(&daemon, Some(&platform), chat, checkout, "a.bin", "a.bin").await;
        assert!(platform.asked.load(Ordering::SeqCst));
        assert!(matches!(outcome, Outcome::Cancelled));
        assert!(outcome.toast("a.bin").is_none());
    }

    #[tokio::test]
    async fn a_write_that_fails_says_why() {
        let daemon = MemoryDaemon::new(Demo::default());
        let (chat, checkout) = ids();
        daemon.set_file_bytes(checkout, "a.bin", vec![1]);
        let dir = tempfile::tempdir().expect("dir");
        // The destination's folder is a file.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").expect("file");
        let platform = Panel {
            choose: Some(blocker.join("a.bin")),
            asked: AtomicBool::new(false),
        };
        let outcome = run(&daemon, Some(&platform), chat, checkout, "a.bin", "a.bin").await;
        assert!(matches!(outcome, Outcome::Failed(_)));
        assert!(outcome.toast("a.bin").is_some());
    }
}
