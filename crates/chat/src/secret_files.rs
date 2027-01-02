//! The private files a thread's secrets are in (plan 01a2c5bb, decision 2): one file per secret, for
//! the shell commands of the thread's agent, deleted after 24 hours, or sooner when the thread is
//! archived or deleted, or the user removes it.
//!
//! The value is only ever in the file and in memory ([`ot_store::LiveSecrets`]), which keeps it out
//! of what otd stores, publishes and logs. The agent can still read the file, and what it reads
//! goes to its model provider and into its CLI's own session files.

use std::collections::HashSet;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ot_platform::files::{self, OwnerOnly as _};
use ot_store::domain::{
    ChatId, ChatSecretFile, ChatSecretId, MAX_SECRET_BYTES, SECRET_FILE_LIFE_MS, UnixMillis,
    is_secret_name,
};
use ot_store::{Store, StoreError};
use tokio::sync::Mutex;

/// The longest [`SecretFiles::sweep`] says to wait, so a Mac that slept past a file's end deletes
/// it within a minute of waking.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// Why a secret's file was not made or not deleted. Never says the value.
#[derive(Debug, thiserror::Error)]
pub enum SecretFileError {
    #[error("a secret's name is 1 to 64 letters, digits and underscores")]
    Name,
    #[error("a secret needs a value, of at most {} KiB", MAX_SECRET_BYTES / 1024)]
    Value,
    #[error("two of the secrets are called {0}")]
    Twice(String),
    #[error("this thread already has a secret called {0}: rename the new one, or replace it")]
    Taken(String),
    #[error("the secret's file: {0}")]
    File(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// A secret to put in a file ([`SecretFiles::add`]).
#[derive(Clone, Copy)]
pub struct GivenSecret<'a> {
    pub name: &'a str,
    pub value: &'a str,
    /// Take the place of a live one of that name.
    pub replace: bool,
}

impl std::fmt::Debug for GivenSecret<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GivenSecret")
            .field("name", &self.name)
            .field("replace", &self.replace)
            .finish_non_exhaustive()
    }
}

/// Whether the name and the value can be a secret's.
fn check(name: &str, value: &str) -> Result<(), SecretFileError> {
    if !is_secret_name(name) {
        return Err(SecretFileError::Name);
    }
    if value.trim().is_empty() || value.len() > MAX_SECRET_BYTES {
        return Err(SecretFileError::Value);
    }
    Ok(())
}

/// Makes, deletes and sweeps the files. Clones share the lock that keeps those apart.
#[derive(Clone, Debug)]
pub struct SecretFiles {
    store: Store,
    root: PathBuf,
    changing: Arc<Mutex<()>>,
}

impl SecretFiles {
    /// Keep the files under `root`, a folder of this store's alone: whatever else is in it is
    /// deleted.
    #[must_use]
    pub fn new(store: Store, root: PathBuf) -> Self {
        Self {
            store,
            root,
            changing: Arc::default(),
        }
    }

    /// Write `value` to a file only its owner can read, for the agent of `chat`. One of the same
    /// name in that thread is replaced.
    ///
    /// # Errors
    ///
    /// When the name or value cannot be one, the chat is unknown, archived or deleted, or the
    /// file cannot be written. Nothing is left behind.
    pub async fn create(
        &self,
        chat: ChatId,
        name: &str,
        value: &str,
        now: UnixMillis,
    ) -> Result<ChatSecretFile, SecretFileError> {
        check(name, value)?;
        let _changing = self.changing.lock().await;
        self.create_held(chat, name, value, now).await
    }

    /// Write several for the agent of `chat`, in order. Checked before any is written; when one then
    /// cannot be, those already made are deleted.
    ///
    /// # Errors
    ///
    /// As [`Self::create`], and when two have one name or a live one has it and `replace` is not set.
    pub async fn add(
        &self,
        chat: ChatId,
        secrets: &[GivenSecret<'_>],
        now: UnixMillis,
    ) -> Result<Vec<ChatSecretFile>, SecretFileError> {
        let _changing = self.changing.lock().await;
        let live = self.store.chat_secret_files(chat).await?;
        let mut names = HashSet::new();
        for secret in secrets {
            check(secret.name, secret.value)?;
            if !names.insert(secret.name) {
                return Err(SecretFileError::Twice(secret.name.to_owned()));
            }
            if !secret.replace && live.iter().any(|file| file.name == secret.name) {
                return Err(SecretFileError::Taken(secret.name.to_owned()));
            }
        }
        let mut made = Vec::new();
        for secret in secrets {
            match self.create_held(chat, secret.name, secret.value, now).await {
                Ok(file) => made.push(file),
                Err(err) => {
                    for file in &made {
                        self.take_away(file, now).await?;
                    }
                    return Err(err);
                }
            }
        }
        Ok(made)
    }

    /// [`Self::create`] for whoever holds the lock.
    async fn create_held(
        &self,
        chat: ChatId,
        name: &str,
        value: &str,
        now: UnixMillis,
    ) -> Result<ChatSecretFile, SecretFileError> {
        let id = ChatSecretId::new_v7();
        let secrets = self.store.live_secrets();
        // Known before the file exists, so nothing can read the value and have it stored. Twice,
        // so a thread that begins while the others are looked up is one of them.
        secrets.add(id, chat, name, value, []);
        let made = async {
            let heirs = self.store.secret_heirs(chat).await?;
            secrets.add(id, chat, name, value, heirs);
            self.write_recorded(id, chat, name, value, now).await
        }
        .await;
        match made {
            Ok((file, replaced)) => {
                if let Some(replaced) = replaced {
                    secrets.retire(replaced);
                }
                self.forget_unused().await?;
                Ok(file)
            }
            Err(err) => {
                secrets.forget(id);
                Err(err)
            }
        }
    }

    async fn write_recorded(
        &self,
        id: ChatSecretId,
        chat: ChatId,
        name: &str,
        value: &str,
        now: UnixMillis,
    ) -> Result<(ChatSecretFile, Option<ChatSecretId>), SecretFileError> {
        let (root, folder) = (self.root.clone(), chat.to_string());
        let (file_name, text) = (name.to_owned(), value.to_owned());
        let path = blocking(move || write_private(&root, &folder, &file_name, &text)).await?;
        let file = ChatSecretFile {
            id,
            chat_id: chat,
            name: name.to_owned(),
            path: path.to_string_lossy().into_owned(),
            created_at: now,
            expires_at: UnixMillis(now.0.saturating_add(SECRET_FILE_LIFE_MS)),
            removed_at: None,
        };
        match self.store.add_chat_secret_file(&file).await {
            Ok(replaced) => Ok((file, replaced)),
            Err(err) => {
                blocking(move || delete(&path)).await?;
                Err(err.into())
            }
        }
    }

    /// Delete a secret's file now. Once it is gone, deleting it again changes nothing.
    ///
    /// # Errors
    ///
    /// When the secret is unknown or its file cannot be deleted; it then still counts as there.
    pub async fn remove(
        &self,
        id: ChatSecretId,
        now: UnixMillis,
    ) -> Result<ChatSecretFile, SecretFileError> {
        let _changing = self.changing.lock().await;
        let file = self.store.chat_secret_file(id).await?;
        let mut file = file.ok_or(StoreError::NotFound("secret"))?;
        if file.removed_at.is_none() {
            self.take_away(&file, now).await?;
            file.removed_at = Some(now);
            self.forget_unused().await?;
        }
        Ok(file)
    }

    async fn take_away(
        &self,
        file: &ChatSecretFile,
        now: UnixMillis,
    ) -> Result<(), SecretFileError> {
        let path = PathBuf::from(&file.path);
        blocking(move || delete(&path)).await?;
        self.store.close_chat_secret_file(file.id, now).await?;
        self.store.live_secrets().retire(file.id);
        Ok(())
    }

    /// Make the files, their rows and the values in memory agree at `now`: delete the files that
    /// expired or whose thread was archived or deleted, and those with no row; close the rows with
    /// no file; read the values a restart lost. Returns how long until there is more to do.
    ///
    /// # Errors
    ///
    /// When the rows cannot be read or the folder not listed. A file that cannot be deleted is
    /// logged, and tried again next time.
    pub async fn sweep(&self, now: UnixMillis) -> Result<Duration, SecretFileError> {
        let _changing = self.changing.lock().await;
        let secrets = self.store.live_secrets();
        let mut kept = HashSet::new();
        let mut wait = MAX_WAIT;
        for (file, closed) in self.store.live_chat_secret_files().await? {
            // A file that cannot be read could not be kept out of what otd stores.
            let over = closed || file.expires_at <= now;
            if over || !self.know(&file).await? {
                match self.take_away(&file, now).await {
                    Ok(()) => {
                        tracing::info!(secret = %file.id, chat = %file.chat_id, "deleted a secret's file")
                    }
                    Err(err) => {
                        tracing::warn!(%err, secret = %file.id, "could not delete a secret's file");
                        // Its value stays known for as long as the file is there.
                        self.know(&file).await?;
                        kept.insert(PathBuf::from(&file.path));
                    }
                }
                continue;
            }
            let left = u64::try_from(file.expires_at.0.saturating_sub(now.0)).unwrap_or(0);
            wait = wait.min(Duration::from_millis(left.max(1)));
            kept.insert(PathBuf::from(&file.path));
        }
        let root = self.root.clone();
        blocking(move || delete_all_but(&root, &kept)).await?;
        self.forget_unused().await?;
        if !secrets.any() {
            return Ok(MAX_WAIT);
        }
        Ok(wait)
    }

    /// Make sure the value of `file` is known, reading it after a restart. False when it cannot be.
    async fn know(&self, file: &ChatSecretFile) -> Result<bool, SecretFileError> {
        let path = PathBuf::from(&file.path);
        let secrets = self.store.live_secrets();
        if secrets.has(file.id) {
            return Ok(blocking(move || Ok(is_private_file(&path))).await?);
        }
        let Ok(value) = blocking(move || read_private(&path)).await else {
            return Ok(false);
        };
        let heirs = self.store.secret_heirs(file.chat_id).await?;
        secrets.add(file.id, file.chat_id, &file.name, &value, heirs);
        Ok(true)
    }

    /// Stop looking for the values whose files are gone, once no agent that may have read one is
    /// still running: what it prints last is stored too.
    async fn forget_unused(&self) -> Result<(), SecretFileError> {
        let secrets = self.store.live_secrets();
        for (id, chat) in secrets.retired() {
            if !self.store.secret_in_use(chat).await? {
                secrets.forget(id);
            }
        }
        Ok(())
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> std::io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(std::io::Error::other)?
}

/// Write `value` to `<root>/<folder>/<name>`, replacing a file there; returns its real path, which
/// is what an agent's sandbox compares.
fn write_private(root: &Path, folder: &str, name: &str, value: &str) -> std::io::Result<PathBuf> {
    private_folder(root)?;
    let folder = root.join(folder);
    private_folder(&folder)?;
    let folder = files::canonicalize(&folder)?;
    let path = folder.join(name);
    // Written beside it and moved there, so a command never reads half a value. No secret's name
    // has a dot.
    let partial = folder.join(format!(".{name}"));
    delete(&partial)?;
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .owner_only()
        .open(&partial)
        .and_then(|mut file| file.write_all(value.as_bytes()))
        .and_then(|()| std::fs::rename(&partial, &path));
    if let Err(err) = written {
        let _ = delete(&partial);
        return Err(err);
    }
    Ok(path)
}

/// Make `path` a folder only its owner can open, from the moment it exists. On Windows its access list
/// does that, and one that exists keeps the list it was made with.
fn private_folder(path: &Path) -> std::io::Result<()> {
    match files::create_private_dir(path) {
        Err(err) if err.kind() != ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    let found = std::fs::symlink_metadata(path)?;
    if !found.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a folder",
            path.display()
        )));
    }
    if files::mode(&found).is_some_and(|mode| mode != 0o700) {
        files::set_mode(path, 0o700)?;
    }
    Ok(())
}

fn is_private_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.is_file())
}

fn read_private(path: &Path) -> std::io::Result<String> {
    if !is_private_file(path) {
        return Err(ErrorKind::NotFound.into());
    }
    std::fs::read_to_string(path)
}

/// Delete a file; one that is already gone is fine.
fn delete(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() != ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// Delete every file under `root` that is not in `kept`, and the folders that leaves empty.
fn delete_all_but(root: &Path, kept: &HashSet<PathBuf>) -> std::io::Result<()> {
    let root = match files::canonicalize(root) {
        Ok(root) => root,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    for entry in std::fs::read_dir(&root)? {
        let entry = entry?;
        let folder = entry.path();
        if !entry.file_type()?.is_dir() {
            delete(&folder)?;
            continue;
        }
        let mut empty = true;
        for file in std::fs::read_dir(&folder)? {
            let file = file?;
            let path = file.path();
            if kept.contains(&path) {
                empty = false;
            } else if file.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                delete(&path)?;
            }
        }
        if empty {
            std::fs::remove_dir(&folder)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ot_store::domain::{ChatAccess, NewChat, NewChatTurn, TurnStatus};

    use super::*;

    const NOW: UnixMillis = UnixMillis(1_000);
    const VALUE: &str = "hunter2-hunter2";

    struct Rig {
        dir: tempfile::TempDir,
        store: Store,
        files: SecretFiles,
        chat: ChatId,
    }

    async fn rig() -> anyhow::Result<Rig> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("otd.db")).await?;
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: true,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
            })
            .await?;
        let files = SecretFiles::new(store.clone(), dir.path().join("secrets"));
        Ok(Rig {
            dir,
            store,
            files,
            chat: chat.id,
        })
    }

    impl Rig {
        /// The same database and folder after otd started again.
        async fn restarted(self) -> anyhow::Result<Self> {
            let store = Store::open(&self.dir.path().join("otd.db")).await?;
            let files = SecretFiles::new(store.clone(), self.dir.path().join("secrets"));
            Ok(Self {
                store,
                files,
                ..self
            })
        }

        /// `want`, or nothing where files have no modes.
        fn has_mode(path: &Path, want: u32) -> anyhow::Result<bool> {
            Ok(files::mode(&std::fs::metadata(path)?).is_none_or(|mode| mode == want))
        }

        fn scrubs(&self) -> bool {
            self.store
                .chat_scrubber(self.chat)
                .is_some_and(|scrubber| scrubber.text(VALUE) == "[secret KEY]")
        }
    }

    #[tokio::test]
    async fn a_secret_is_in_a_file_only_its_owner_reads() -> anyhow::Result<()> {
        let rig = rig().await?;
        // A folder left open to others is closed first.
        std::fs::create_dir(rig.dir.path().join("secrets"))?;
        let file = rig.files.create(rig.chat, "KEY", VALUE, NOW).await?;
        let path = Path::new(&file.path);
        assert_eq!(std::fs::read_to_string(path)?, VALUE);
        assert_eq!(files::canonicalize(path)?, path);
        assert!(Rig::has_mode(path, 0o600)?);
        let folder = path.parent().expect("the thread's folder");
        assert!(Rig::has_mode(folder, 0o700)?);
        assert!(Rig::has_mode(folder.parent().expect("the root"), 0o700)?);
        assert_eq!(file.expires_at.0, NOW.0 + 24 * 60 * 60 * 1000);
        assert!(rig.scrubs());

        // The same name again: one file, with the new value.
        let again = rig
            .files
            .create(rig.chat, "KEY", "another-value", NOW)
            .await?;
        assert_eq!(again.path, file.path);
        assert_eq!(std::fs::read_to_string(path)?, "another-value");
        assert_eq!(std::fs::read_dir(folder)?.count(), 1);
        assert!(!rig.scrubs());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private_from_the_moment_it_exists() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("secrets");
        // Whatever can be seen while files are written over and over is closed to others.
        let writer = {
            let root = root.clone();
            std::thread::spawn(move || {
                (0..200).try_for_each(|_| write_private(&root, "c", "KEY", VALUE).map(drop))
            })
        };
        while !writer.is_finished() {
            for (path, want) in [
                (root.clone(), 0o700),
                (root.join("c"), 0o700),
                (root.join("c/.KEY"), 0o600),
                (root.join("c/KEY"), 0o600),
            ] {
                if let Ok(found) = std::fs::symlink_metadata(&path) {
                    assert_eq!(files::mode(&found), Some(want), "{path:?}");
                }
            }
        }
        writer.join().expect("the writer")?;
        Ok(())
    }

    #[tokio::test]
    async fn a_bad_name_value_or_thread_leaves_nothing() -> anyhow::Result<()> {
        let rig = rig().await?;
        for name in ["", "../x", "a.b"] {
            let made = rig.files.create(rig.chat, name, VALUE, NOW).await;
            assert!(matches!(made, Err(SecretFileError::Name)), "{name}");
        }
        for value in [" \n".to_owned(), "x".repeat(MAX_SECRET_BYTES + 1)] {
            let made = rig.files.create(rig.chat, "KEY", &value, NOW).await;
            assert!(matches!(made, Err(SecretFileError::Value)));
        }
        rig.store.archive_chat(rig.chat).await?;
        for chat in [rig.chat, ChatId::new_v7()] {
            let made = rig.files.create(chat, "KEY", VALUE, NOW).await;
            assert!(matches!(made, Err(SecretFileError::Store(_))));
        }
        assert!(!rig.store.live_secrets().any());
        rig.files.sweep(NOW).await?;
        assert_eq!(
            std::fs::read_dir(rig.dir.path().join("secrets"))?.count(),
            0
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_file_is_deleted_when_it_expires_its_thread_closes_or_the_user_says()
    -> anyhow::Result<()> {
        for how in ["expired", "archived", "deleted", "removed"] {
            for restart in [false, true] {
                let mut rig = rig().await?;
                let file = rig.files.create(rig.chat, "KEY", VALUE, NOW).await?;
                if restart {
                    rig = rig.restarted().await?;
                }
                // Before its time nothing happens, and a restart knows the value again.
                let wait = rig.files.sweep(UnixMillis(file.expires_at.0 - 5)).await?;
                assert_eq!(wait, Duration::from_millis(5), "{how}");
                assert!(rig.scrubs(), "{how}, restart {restart}");
                let mut at = UnixMillis(NOW.0 + 1);
                match how {
                    "expired" => at = file.expires_at,
                    "archived" => drop(rig.store.archive_chat(rig.chat).await?),
                    "deleted" => drop(rig.store.delete_chat(rig.chat).await?),
                    _ => {
                        let gone = rig.files.remove(file.id, at).await?;
                        assert_eq!(gone.removed_at, Some(at));
                        // A second time is fine.
                        assert_eq!(rig.files.remove(file.id, UnixMillis(9_999)).await?, gone);
                    }
                }
                rig.files.sweep(at).await?;
                assert!(!Path::new(&file.path).exists(), "{how}, restart {restart}");
                let row = rig.store.chat_secret_file(file.id).await?.expect("its row");
                assert_eq!(row.removed_at, Some(at), "{how}, restart {restart}");
                assert!(!rig.store.live_secrets().any(), "{how}, restart {restart}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_start_deletes_files_without_a_row_and_closes_rows_without_a_file()
    -> anyhow::Result<()> {
        let rig = rig().await?;
        let kept = rig.files.create(rig.chat, "KEPT", "kept-kept", NOW).await?;
        let lost = rig.files.create(rig.chat, "LOST", "lost-lost", NOW).await?;
        std::fs::remove_file(&lost.path)?;
        let folder = Path::new(&kept.path).parent().expect("a folder").to_owned();
        let root = folder.parent().expect("the root").to_owned();
        // What an otd that stopped in the middle of a write leaves, and a thread that is gone.
        let stray = [
            folder.join(".NEW"),
            folder.join("NEW"),
            root.join("x/KEY"),
            root.join("y"),
        ];
        std::fs::create_dir(root.join("x"))?;
        for path in &stray {
            std::fs::write(path, "s")?;
        }
        let rig = rig.restarted().await?;
        rig.files.sweep(NOW).await?;
        for path in &stray {
            assert!(!path.exists(), "{path:?}");
        }
        assert!(!root.join("x").exists());
        assert!(Path::new(&kept.path).exists());
        let live = rig.store.live_chat_secret_files().await?;
        assert_eq!(live, [(kept, false)]);
        Ok(())
    }

    #[tokio::test]
    async fn a_running_agent_that_read_a_removed_secret_cannot_store_it() -> anyhow::Result<()> {
        let rig = rig().await?;
        let turn = rig
            .store
            .send_chat_turn(NewChatTurn {
                chat_id: rig.chat,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: Vec::new(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        rig.store.start_chat_turn(turn.id).await?;
        let file = rig.files.create(rig.chat, "KEY", VALUE, NOW).await?;
        rig.files.remove(file.id, NOW).await?;
        assert!(!Path::new(&file.path).exists());
        assert!(rig.scrubs());
        rig.store
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
            .await?;
        rig.files.sweep(NOW).await?;
        assert!(!rig.store.live_secrets().any());
        Ok(())
    }
}
