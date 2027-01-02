//! Continue on another machine (OT plan 01a2a1cb, R13).
//!
//! The source (`chat.continueOn`) packs an idle thread: for a thread in a repository, a `git
//! bundle` of its commits since the merge-base with its base branch and a binary patch of its
//! staged, unstaged and untracked changes (gitignored files left out, found with a temporary
//! index so the thread's own index is never touched); for a thread in a folder that belongs to no
//! project, a tar of the folder; and, always, the thread's settled turns and events. It sends the
//! pack in chunks over the R11 link to the target's `chat.receive*`, and only once the target
//! confirms marks its own thread read-only.
//!
//! The target finds its checkout of the same repository by remote URL, makes a worktree on the
//! same branch name (prefixed when taken), fetches the bundle, applies the patch and makes the
//! thread with the copied history and a marker saying where it came from. Its next turn starts a
//! new driver session seeded the way a fork through the handoff is (`ForkedWithHistory`), which no
//! driver has a part in. A failure at any step undoes what was made, so neither side is left
//! with half of a move.
//!
//! No secret is read: not a Keychain value, an MCP token nor a tracker key.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ot_api::domain::{
    Chat, CheckoutId, CheckoutKind, NewCheckout, NewRepository, Repository, normalize_remote_url,
};
use ot_api::{
    ApiError, Base64Bytes, ChatContinuation, ChatHistory, ContinueManifest, ContinueResult,
    ContinueTarget, MAX_PACK_BYTES, PACK_CHUNK_BYTES, PackKind, PackRepository, ReceivedChat,
    RpcResult, to_hex,
};
use ot_client::OtApiClient as _;
use ot_git::Git;
use sha2::{Digest as _, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::rpc::{refuse_native, store_error};

/// How long a transfer may wait for its next chunk before a later `chat.receiveBegin` drops it.
const RECEIVE_IDLE: Duration = Duration::from_secs(60 * 60);
/// The most transfers open at once.
const MAX_OPEN_RECEIVES: usize = 4;
/// How long the target has to unpack a pack.
const UNPACK_DEADLINE: Duration = Duration::from_secs(30 * 60);
/// How long the source waits for the target to answer one call.
const CALL_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// How long a linked machine has to answer the picker's check.
const TARGET_DEADLINE: Duration = Duration::from_secs(6);
/// Free space wanted, as a multiple of the pack: the pack itself, its sections and the result.
const SPACE_FACTOR: u64 = 3;

fn invalid<T>(why: impl Into<String>) -> RpcResult<T> {
    Err(ApiError::Invalid(why.into()).into())
}

fn internal(why: impl std::fmt::Display) -> jsonrpsee::types::ErrorObjectOwned {
    ApiError::Internal(why.to_string()).into()
}

/// A size as people read it: `1.2 GB`.
fn megabytes(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let mb = bytes as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} GB", mb / 1000.0)
    } else {
        format!("{mb:.0} MB")
    }
}

/// The transfers being received.
#[derive(Debug, Default)]
pub(crate) struct Receives(tokio::sync::Mutex<HashMap<String, Receive>>);

#[derive(Debug)]
struct Receive {
    manifest: ContinueManifest,
    /// The staging folder, removed when the transfer ends either way.
    dir: PathBuf,
    written: u64,
    touched: Instant,
}

impl Receive {
    fn pack(&self) -> PathBuf {
        self.dir.join("pack")
    }
}

/// Where a thread's files are, once it is known how to carry them.
enum Plan {
    Git {
        repository: Repository,
        path: PathBuf,
    },
    Folder {
        path: PathBuf,
    },
    History,
}

/// Run blocking file work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> RpcResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(internal)?
        .map_err(|err| internal(format!("file work failed: {err}")))
}

/// Free bytes where `path` is, when `df`, or Windows itself, can tell.
async fn free_bytes(path: &Path) -> Option<u64> {
    if cfg!(windows) {
        let path = path.to_owned();
        return tokio::task::spawn_blocking(move || ot_host::free_bytes(&path))
            .await
            .ok()?;
    }
    let out = Command::new("df")
        .args(["-Pk"])
        .arg(path)
        .output()
        .await
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let kilobytes: u64 = text
        .lines()
        .nth(1)?
        .split_whitespace()
        .nth(3)?
        .parse()
        .ok()?;
    kilobytes.checked_mul(1024)
}

fn git_message(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl Service {
    /// The folder transfers are staged in: beside the database, owner-only.
    fn continue_folder(&self) -> PathBuf {
        self.db_path
            .parent()
            .map_or_else(std::env::temp_dir, Path::to_path_buf)
            .join("continue")
    }

    async fn staging_dir(&self, name: &str) -> RpcResult<PathBuf> {
        let dir = self.continue_folder().join(name);
        let made = dir.clone();
        blocking(move || {
            std::fs::create_dir_all(&made)?;
            #[cfg(unix)]
            {
                if let Some(parent) = made.parent() {
                    ot_platform::files::set_mode(parent, 0o700)?;
                }
            }
            Ok(())
        })
        .await?;
        Ok(dir)
    }

    // --- the source --------------------------------------------------------------------------

    pub(crate) async fn chat_continuation_now(
        &self,
        chat_id: ot_api::domain::ChatId,
    ) -> RpcResult<Option<ChatContinuation>> {
        self.store
            .chat_continuation(chat_id)
            .await
            .map_err(store_error)
    }

    /// A thread that was moved is read-only: nothing is sent to it.
    pub(crate) async fn refuse_continued(&self, chat: &Chat) -> RpcResult<()> {
        if let Some(found) = self
            .store
            .chat_continuation(chat.id)
            .await
            .map_err(store_error)?
            && found.direction == ot_api::ContinuationDirection::To
        {
            return invalid(format!(
                "this thread continued on {}, so it is read-only here. Continue it there",
                found.environment
            ));
        }
        Ok(())
    }

    /// Every linked machine, asked whether it could take `chat_id`: reachable, has the driver, has
    /// a checkout of the repository. Each gets a few seconds, in parallel.
    pub(crate) async fn chat_continue_targets_now(
        &self,
        chat_id: ot_api::domain::ChatId,
    ) -> RpcResult<Vec<ContinueTarget>> {
        let chat = self.require_chat(chat_id).await?;
        let remote = match self.pack_plan(&chat).await {
            Ok(Plan::Git { repository, .. }) => repository.remote_url,
            _ => None,
        };
        let machines = self.store.list_machines().await.map_err(store_error)?;
        let asked = machines.into_iter().map(|record| {
            let driver = chat.driver.clone();
            let remote = remote.clone();
            async move {
                let Ok(Some(token)) = self.read_token(&record.id).await else {
                    return ContinueTarget {
                        machine: record.name,
                        environment: None,
                        reachable: false,
                        blocker: Some(
                            "its token is gone from the secret store: unlink it and link it again"
                                .to_owned(),
                        ),
                    };
                };
                let routes = ot_client::route::routes(&record.addresses);
                let raced = tokio::time::timeout(
                    TARGET_DEADLINE,
                    ot_client::route::connect_routes(
                        &routes,
                        &record.fingerprint,
                        &token,
                        ot_client::route::STAGGER,
                    ),
                )
                .await;
                let Some(client) = raced.ok().and_then(|raced| raced.won).map(|won| won.value)
                else {
                    return ContinueTarget {
                        machine: record.name,
                        environment: None,
                        reachable: false,
                        blocker: Some("it does not answer".to_owned()),
                    };
                };
                let environment = client.environment_get().await.ok().map(|env| env.name);
                let blocker = match client.chat_receive_check(driver, remote).await {
                    Ok(blocker) => blocker,
                    Err(err) => Some(format!("it refused the check: {err}")),
                };
                ContinueTarget {
                    machine: record.name,
                    environment,
                    reachable: true,
                    blocker,
                }
            }
        });
        Ok(futures_util::future::join_all(asked).await)
    }

    /// What stops this machine receiving a thread of `driver` in the repository at `remote_url`.
    pub(crate) async fn chat_receive_check_now(
        &self,
        driver: String,
        remote_url: Option<String>,
    ) -> RpcResult<Option<String>> {
        if !self
            .drivers
            .capabilities()
            .iter()
            .any(|caps| caps.id == driver)
        {
            return Ok(Some(format!("it has no {driver:?} driver")));
        }
        let Some(remote) = remote_url else {
            return Ok(None);
        };
        let Some(remote) = normalize_remote_url(&remote) else {
            return Ok(None);
        };
        let Some(repository) = self
            .store
            .repository_by_remote(&remote)
            .await
            .map_err(store_error)?
        else {
            return Ok(Some(format!(
                "it has no checkout of {remote}: clone it there first"
            )));
        };
        let checkouts = self
            .store
            .list_checkouts(Some(repository.id))
            .await
            .map_err(store_error)?;
        let on_disk = checkouts
            .iter()
            .any(|c| c.missing_since.is_none() && Path::new(&c.path).is_dir());
        Ok((!on_disk).then(|| {
            format!(
                "it has {} registered, but no checkout of it is on disk",
                repository.name
            )
        }))
    }

    pub(crate) async fn chat_continue_on_now(
        &self,
        chat_id: ot_api::domain::ChatId,
        machine: String,
    ) -> RpcResult<ContinueResult> {
        let chat = self.require_chat(chat_id).await?;
        refuse_native(&chat)?;
        if chat.deleted_at.is_some() {
            return invalid("the thread is deleted; restore it first");
        }
        self.refuse_continued(&chat).await?;
        if self
            .store
            .chat_continuation(chat_id)
            .await
            .map_err(store_error)?
            .is_some()
        {
            return invalid(
                "this thread came from another machine through a move, and cannot be moved again until it has run here",
            );
        }
        if self
            .store
            .chat_has_open_turn(chat_id)
            .await
            .map_err(store_error)?
        {
            return invalid(
                "a turn is running or queued in this thread: stop it or wait for it to end, then continue it on another machine",
            );
        }
        let record = self
            .store
            .get_machine(&machine)
            .await
            .map_err(store_error)?
            .ok_or_else(|| {
                ApiError::NotFound(format!(
                    "linked machine {machine:?}: link it in Settings › Machines"
                ))
            })?;
        let token = self.read_token(&record.id).await?.ok_or_else(|| {
            ApiError::Invalid(format!(
                "the token for {} is gone from the secret store: unlink it and link it again",
                record.name
            ))
        })?;

        let work = self
            .staging_dir(&format!("out-{}", ot_api::domain::ChatTurnId::new_v7()))
            .await?;
        let outcome = self
            .send_pack(&chat, &record.name, &record, &token, &work)
            .await;
        let _ = tokio::fs::remove_dir_all(&work).await;
        let received = outcome?;

        let continuation = self
            .store
            .mark_chat_continued(chat_id, &record.name, &received.environment, received.chat.id)
            .await
            .map_err(|err| {
                ApiError::Invalid(format!(
                    "{} made the new thread {} but this thread could not be marked ({err}); delete the copy there or try again",
                    received.environment, received.chat.id
                ))
            })?;
        let link = format!(
            "openthrottle://chat/{}?machine={}",
            received.chat.id, record.name
        );
        tracing::info!(chat = %chat_id, machine = %record.name, new = %received.chat.id, "continued a thread on another machine");
        Ok(ContinueResult {
            continuation,
            new_chat_id: received.chat.id,
            link,
        })
    }

    /// Pack `chat` in `work` and send it to the machine; what the machine made.
    async fn send_pack(
        &self,
        chat: &Chat,
        machine: &str,
        record: &ot_store::MachineRecord,
        token: &str,
        work: &Path,
    ) -> RpcResult<ReceivedChat> {
        let manifest = self.pack(chat, work).await?;
        let routes = ot_client::route::routes(&record.addresses);
        let raced = tokio::time::timeout(
            CALL_DEADLINE,
            ot_client::route::connect_routes(
                &routes,
                &record.fingerprint,
                token,
                ot_client::route::STAGGER,
            ),
        )
        .await
        .map_err(|_| ApiError::Invalid(format!("{machine} did not answer in time")))?;
        let Some(won) = raced.won else {
            return invalid(format!("{machine} could not be reached"));
        };
        let client = won.value;
        let said = |err: ot_client::ClientError| format!("{machine} refused: {err}");
        let transfer = client
            .chat_receive_begin(manifest.clone())
            .await
            .map_err(|err| ApiError::Invalid(said(err)))?;
        let sent = async {
            let pack = work.join("pack");
            let mut offset = 0u64;
            loop {
                let path = pack.clone();
                let chunk = blocking(move || {
                    let mut file = std::fs::File::open(path)?;
                    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(offset))?;
                    let mut buffer = Vec::new();
                    file.take(PACK_CHUNK_BYTES as u64)
                        .read_to_end(&mut buffer)?;
                    Ok(buffer)
                })
                .await?;
                if chunk.is_empty() {
                    break;
                }
                let len = chunk.len() as u64;
                client
                    .chat_receive_chunk(transfer.clone(), offset, Base64Bytes(chunk))
                    .await
                    .map_err(|err| ApiError::Invalid(said(err)))?;
                offset += len;
            }
            if offset != manifest.total_bytes() {
                return invalid("the pack changed while it was being sent");
            }
            client
                .chat_receive_finish(transfer.clone())
                .await
                .map_err(|err| ApiError::Invalid(said(err)).into())
        }
        .await;
        if sent.is_err() {
            let _ = client.chat_receive_cancel(transfer).await;
        }
        sent
    }

    /// What carries the thread's files, or why it cannot be moved.
    async fn pack_plan(&self, chat: &Chat) -> RpcResult<Plan> {
        if chat.own_folder().is_some() {
            return invalid(
                "this thread's report and source are in a folder on this machine, so it cannot continue on another",
            );
        }
        if chat.thread_folder.is_some() || chat.targets.len() > 1 {
            return invalid(
                "this thread works in several repositories; only a thread in one repository or one folder can continue on another machine",
            );
        }
        let Some(target) = chat.targets.first() else {
            return Ok(Plan::History);
        };
        let checkout = self
            .store
            .get_checkout(*target)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("the thread's checkout".to_owned()))?;
        let repository = self
            .store
            .get_repository(checkout.repository_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::NotFound("the thread's repository".to_owned()))?;
        let path = PathBuf::from(&checkout.path);
        if !path.is_dir() {
            return invalid(format!("the thread's folder {} is gone", checkout.path));
        }
        Ok(if repository.remote_url.is_some() {
            Plan::Git { repository, path }
        } else {
            Plan::Folder { path }
        })
    }

    /// Write the pack into `work/pack`, and describe it.
    async fn pack(&self, chat: &Chat, work: &Path) -> RpcResult<ContinueManifest> {
        let plan = self.pack_plan(chat).await?;
        let history = self
            .store
            .export_chat_history(chat.id)
            .await
            .map_err(store_error)?;
        let history_bytes = serde_json::to_vec(&history).map_err(internal)?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let bundle = work.join("bundle");
        let patch = work.join("patch");
        let tar = work.join("tar");
        let mut manifest = ContinueManifest {
            kind: PackKind::History,
            source_environment: self.environment_name_now().await,
            source_chat_id: chat.id,
            title: chat.title.clone(),
            driver: chat.driver.clone(),
            model: chat.model.clone(),
            effort: chat.effort.clone(),
            access: chat.access,
            repository: None,
            branch: None,
            merge_base: None,
            head: None,
            folder_name: None,
            history_bytes: history_bytes.len() as u64,
            bundle_bytes: 0,
            patch_bytes: 0,
            tar_bytes: 0,
            sha256: String::new(),
        };
        match &plan {
            Plan::History => {}
            Plan::Git { repository, path } => {
                manifest.kind = PackKind::Git;
                let remote = repository
                    .remote_url
                    .clone()
                    .ok_or_else(|| internal("a git pack needs a remote"))?;
                manifest.repository = Some(PackRepository {
                    name: repository.name.clone(),
                    remote_url: remote,
                    default_branch: repository.default_branch.clone(),
                });
                let head = ot_git::head(&git, path, &cancel)
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                manifest.branch = ot_git::branch_of(&git, path, &cancel).await;
                let base = match repository.default_branch.clone() {
                    Some(base) => base,
                    None => ot_git::default_branch(&git, path, &cancel)
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| "main".to_owned()),
                };
                let merge_base = merge_base_with(&git, path, &base, &cancel)
                    .await
                    .ok_or_else(|| {
                        ApiError::Invalid(format!(
                            "could not find where this thread's branch leaves {base}: fetch it, or push the branch first"
                        ))
                    })?;
                let ahead = git
                    .run(
                        path,
                        &["rev-list", "--count", &format!("{merge_base}..HEAD")],
                        &cancel,
                    )
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                if ahead.trim() != "0" {
                    git.run(
                        path,
                        &[
                            "bundle",
                            "create",
                            &bundle.to_string_lossy(),
                            "HEAD",
                            &format!("^{merge_base}"),
                        ],
                        &cancel,
                    )
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                    manifest.bundle_bytes = file_len(&bundle);
                }
                self.write_patch(&git, path, &patch, &cancel).await?;
                manifest.patch_bytes = file_len(&patch);
                manifest.head = Some(head);
                manifest.merge_base = Some(merge_base);
            }
            Plan::Folder { path } => {
                manifest.kind = PackKind::Folder;
                manifest.folder_name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned());
                let listed = folder_files(&git, path, &cancel).await?;
                let sizes = {
                    let (path, listed) = (path.clone(), listed.clone());
                    blocking(move || Ok(measure(&path, &listed))).await?
                };
                // Refused before any byte is read, with the size the folder has.
                let total = sizes + manifest.history_bytes;
                if total > MAX_PACK_BYTES {
                    return invalid(format!(
                        "this folder is {}, over the {} a thread may carry to another machine",
                        megabytes(total),
                        megabytes(MAX_PACK_BYTES)
                    ));
                }
                if !listed.is_empty() {
                    make_tar(path, &listed, work, &tar).await?;
                    manifest.tar_bytes = file_len(&tar);
                }
            }
        }
        let total = manifest.total_bytes();
        if total > MAX_PACK_BYTES {
            return invalid(format!(
                "this thread's pack is {}, over the {} a thread may carry to another machine",
                megabytes(total),
                megabytes(MAX_PACK_BYTES)
            ));
        }
        // One stream: history, bundle, patch, tar. Its hash is the manifest's.
        let pack = work.join("pack");
        let parts = [bundle, patch, tar];
        let digest = blocking(move || {
            let mut out = std::fs::File::create(&pack)?;
            let mut hash = Sha256::new();
            out.write_all(&history_bytes)?;
            hash.update(&history_bytes);
            for part in parts {
                if let Ok(mut file) = std::fs::File::open(&part) {
                    let mut buffer = vec![0u8; 1 << 20];
                    loop {
                        let n = file.read(&mut buffer)?;
                        if n == 0 {
                            break;
                        }
                        out.write_all(&buffer[..n])?;
                        hash.update(&buffer[..n]);
                    }
                }
            }
            out.sync_all()?;
            Ok(to_hex(&hash.finalize()))
        })
        .await?;
        manifest.sha256 = digest;
        Ok(manifest)
    }

    /// The thread's staged, unstaged and untracked changes (not the ignored ones) against HEAD, as
    /// one binary patch. The thread's own index is not touched.
    async fn write_patch(
        &self,
        git: &Git,
        path: &Path,
        patch: &Path,
        cancel: &CancellationToken,
    ) -> RpcResult<()> {
        let failed = |err| ApiError::Invalid(git_message(err));
        // From the thread's own index, not HEAD's: that one knows which files a sparse worktree
        // leaves out, and would call them deleted.
        let tree = ot_git::capture_tree(git, path, cancel)
            .await
            .map_err(failed)?;
        let output = format!("--output={}", patch.to_string_lossy());
        let args = ["diff", "--binary", "--full-index", &output, "HEAD", &tree];
        git.run(path, &args, cancel).await.map_err(failed)?;
        Ok(())
    }

    async fn environment_name_now(&self) -> String {
        self.environment()
            .await
            .map_or_else(|_| "another machine".to_owned(), |env| env.name)
    }

    // --- the target --------------------------------------------------------------------------

    pub(crate) async fn chat_receive_begin_now(
        &self,
        manifest: ContinueManifest,
    ) -> RpcResult<String> {
        let total = manifest.total_bytes();
        if total > MAX_PACK_BYTES {
            return invalid(format!(
                "the pack is {}, over the {} this machine takes",
                megabytes(total),
                megabytes(MAX_PACK_BYTES)
            ));
        }
        if manifest.history_bytes == 0 {
            return invalid("a pack carries the thread's history");
        }
        if !self
            .drivers
            .capabilities()
            .iter()
            .any(|caps| caps.id == manifest.driver)
        {
            return invalid(format!(
                "this machine has no {:?} driver, so it cannot continue the thread",
                manifest.driver
            ));
        }
        if manifest.kind == PackKind::Git {
            self.receiving_checkout(&manifest).await?;
        }
        let id = ot_api::domain::ChatTurnId::new_v7().to_string();
        let dir = self.staging_dir(&format!("in-{id}")).await?;
        if let Some(free) = free_bytes(&dir).await {
            let need = total.saturating_mul(SPACE_FACTOR);
            if free < need {
                let _ = tokio::fs::remove_dir_all(&dir).await;
                return invalid(format!(
                    "this machine has {} free, and the thread needs about {}",
                    megabytes(free),
                    megabytes(need)
                ));
            }
        }
        let mut receives = self.receives.0.lock().await;
        receives.retain(|_, receive| {
            let live = receive.touched.elapsed() < RECEIVE_IDLE;
            if !live {
                let _ = std::fs::remove_dir_all(&receive.dir);
            }
            live
        });
        if receives.len() >= MAX_OPEN_RECEIVES {
            drop(receives);
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return invalid("this machine is already receiving threads: wait for one to finish");
        }
        let created = dir.join("pack");
        if let Err(err) = blocking(move || std::fs::File::create(created).map(drop)).await {
            drop(receives);
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(err);
        }
        receives.insert(
            id.clone(),
            Receive {
                manifest,
                dir,
                written: 0,
                touched: Instant::now(),
            },
        );
        Ok(id)
    }

    pub(crate) async fn chat_receive_chunk_now(
        &self,
        transfer: String,
        offset: u64,
        data: Base64Bytes,
    ) -> RpcResult<()> {
        let bytes = data.0;
        if bytes.is_empty() || bytes.len() > PACK_CHUNK_BYTES {
            return invalid(format!("a chunk holds 1 to {PACK_CHUNK_BYTES} bytes"));
        }
        let len = bytes.len() as u64;
        let mut receives = self.receives.0.lock().await;
        let receive = receives
            .get_mut(&transfer)
            .ok_or_else(|| ApiError::NotFound("transfer".to_owned()))?;
        let total = receive.manifest.total_bytes();
        if offset != receive.written || len > total - receive.written {
            return invalid(format!(
                "this chunk does not follow the {} bytes received of {total}",
                receive.written
            ));
        }
        let pack = receive.pack();
        blocking(move || {
            use std::io::Seek as _;
            let mut file = std::fs::OpenOptions::new().write(true).open(pack)?;
            file.seek(std::io::SeekFrom::Start(offset))?;
            file.write_all(&bytes)
        })
        .await?;
        receive.written += len;
        receive.touched = Instant::now();
        Ok(())
    }

    pub(crate) async fn chat_receive_cancel_now(&self, transfer: String) -> RpcResult<()> {
        if let Some(receive) = self.receives.0.lock().await.remove(&transfer) {
            let _ = tokio::fs::remove_dir_all(&receive.dir).await;
        }
        Ok(())
    }

    pub(crate) async fn chat_receive_finish_now(
        &self,
        transfer: String,
    ) -> RpcResult<ReceivedChat> {
        let receive = {
            let mut receives = self.receives.0.lock().await;
            let receive = receives
                .get(&transfer)
                .ok_or_else(|| ApiError::NotFound("transfer".to_owned()))?;
            if receive.written != receive.manifest.total_bytes() {
                return invalid(format!(
                    "only {} of {} bytes were sent",
                    receive.written,
                    receive.manifest.total_bytes()
                ));
            }
            receives
                .remove(&transfer)
                .ok_or_else(|| ApiError::NotFound("transfer".to_owned()))?
        };
        let outcome = tokio::time::timeout(UNPACK_DEADLINE, self.unpack(&receive))
            .await
            .unwrap_or_else(|_| invalid("unpacking took too long"));
        let _ = tokio::fs::remove_dir_all(&receive.dir).await;
        outcome
    }

    /// This machine's checkout of the pack's repository, and the repository.
    async fn receiving_checkout(
        &self,
        manifest: &ContinueManifest,
    ) -> RpcResult<(Repository, PathBuf)> {
        let wanted = manifest
            .repository
            .as_ref()
            .ok_or_else(|| ApiError::Invalid("a git pack names its repository".to_owned()))?;
        let remote = normalize_remote_url(&wanted.remote_url)
            .ok_or_else(|| ApiError::Invalid("the pack's remote is not a git URL".to_owned()))?;
        let repository = self
            .store
            .repository_by_remote(&remote)
            .await
            .map_err(store_error)?
            .ok_or_else(|| {
                ApiError::Invalid(format!(
                    "this machine has no checkout of {remote}: clone it here first"
                ))
            })?;
        let checkouts = self
            .store
            .list_checkouts(Some(repository.id))
            .await
            .map_err(store_error)?;
        let here = checkouts
            .iter()
            .filter(|checkout| checkout.missing_since.is_none())
            .filter(|checkout| Path::new(&checkout.path).is_dir())
            .min_by_key(|checkout| match checkout.kind {
                CheckoutKind::Primary => 0,
                CheckoutKind::Clone => 1,
                CheckoutKind::Worktree => 2,
            })
            .ok_or_else(|| {
                ApiError::Invalid(format!(
                    "this machine has {remote} registered, but no checkout of it is on disk"
                ))
            })?;
        let primary = PathBuf::from(&here.path);
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        if let Some(base) = manifest.merge_base.as_deref()
            && !ot_git::resolves(&git, &primary, base, &cancel).await
        {
            // The branch left a commit this checkout has not fetched yet.
            let _ = git
                .output(&primary, &["fetch", "--quiet", "origin"], &cancel)
                .await;
            if !ot_git::resolves(&git, &primary, base, &cancel).await {
                return invalid(format!(
                    "this machine's checkout of {} does not have commit {} that the thread starts from: fetch it there, or push the thread's base",
                    repository.name,
                    &base[..base.len().min(10)]
                ));
            }
        }
        Ok((repository, primary))
    }

    /// Unpack a fully received pack. Undoes what it made on any failure.
    async fn unpack(&self, receive: &Receive) -> RpcResult<ReceivedChat> {
        let manifest = &receive.manifest;
        let pack = receive.pack();
        let (hash, sections) = {
            let manifest = manifest.clone();
            let dir = receive.dir.clone();
            blocking(move || split_pack(&pack, &manifest, &dir)).await?
        };
        if hash != manifest.sha256 {
            return invalid("the pack arrived damaged (its checksum does not match)");
        }
        let history: ChatHistory = serde_json::from_slice(
            &std::fs::read(&sections.history).map_err(internal)?,
        )
        .map_err(|err| ApiError::Invalid(format!("the pack's history is unreadable: {err}")))?;

        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let mut made = Made::default();
        let result = self
            .unpack_files(manifest, &sections, &git, &cancel, &mut made)
            .await;
        let targets = match result {
            Ok(targets) => targets,
            Err(err) => {
                made.undo(self, &git).await;
                return Err(err);
            }
        };
        let environment = self.environment_name_now().await;
        let chat = self
            .store
            .import_continued_chat(
                ot_store::NewContinuedChat {
                    title: manifest.title.clone(),
                    driver: manifest.driver.clone(),
                    model: manifest.model.clone(),
                    effort: manifest.effort.clone(),
                    access: manifest.access,
                    targets,
                    machine: manifest.source_environment.clone(),
                    environment: manifest.source_environment.clone(),
                    source_chat_id: manifest.source_chat_id,
                },
                &history,
            )
            .await;
        match chat {
            Ok(chat) => Ok(ReceivedChat { chat, environment }),
            Err(err) => {
                made.undo(self, &git).await;
                Err(store_error(err))
            }
        }
    }

    /// The worktree or folder a pack makes, and its checkout's id.
    async fn unpack_files(
        &self,
        manifest: &ContinueManifest,
        sections: &Sections,
        git: &Git,
        cancel: &CancellationToken,
        made: &mut Made,
    ) -> RpcResult<Vec<CheckoutId>> {
        match manifest.kind {
            PackKind::History => Ok(Vec::new()),
            PackKind::Folder => {
                let name = manifest
                    .folder_name
                    .as_deref()
                    .unwrap_or("thread")
                    .to_owned();
                let dir = self.config.worktrees_root.join("continued").join(format!(
                    "{}-{}",
                    ot_git::slug(&name, 40),
                    &ot_api::domain::ChatTurnId::new_v7().to_string()[..8]
                ));
                made.folder = Some(dir.clone());
                let (target, tar, bytes) = (dir.clone(), sections.tar.clone(), manifest.tar_bytes);
                blocking(move || std::fs::create_dir_all(&target)).await?;
                if bytes > 0 {
                    extract_tar(&tar, &dir).await?;
                }
                let (repository, checkout) = self
                    .store
                    .register_folder(
                        NewRepository {
                            id: None,
                            name,
                            remote_url: None,
                            default_branch: None,
                        },
                        &dir.to_string_lossy(),
                        None,
                    )
                    .await
                    .map_err(store_error)?;
                made.repository = Some(repository.id);
                Ok(vec![checkout.id])
            }
            PackKind::Git => {
                let (repository, primary) = self.receiving_checkout(manifest).await?;
                let id = ot_api::domain::ChatTurnId::new_v7().to_string();
                let short = &id[..8];
                let temp_ref = format!("refs/ot-continue/{id}");
                // The commits: fetched from the bundle under a temporary name.
                let start = if sections.bundle_len > 0 {
                    let bundle = sections.bundle.to_string_lossy().into_owned();
                    git.run(&primary, &["bundle", "verify", &bundle], cancel)
                        .await
                        .map_err(|err| {
                            ApiError::Invalid(format!(
                                "the thread's commits do not fit this checkout: {}",
                                git_message(err)
                            ))
                        })?;
                    git.run(
                        &primary,
                        &["fetch", "--quiet", &bundle, &format!("HEAD:{temp_ref}")],
                        cancel,
                    )
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                    made.temp_ref = Some((primary.clone(), temp_ref.clone()));
                    temp_ref.clone()
                } else {
                    let head = manifest.head.clone().unwrap_or_default();
                    if !head.is_empty() && ot_git::resolves(git, &primary, &head, cancel).await {
                        head
                    } else {
                        manifest.merge_base.clone().unwrap_or_default()
                    }
                };
                if start.is_empty() {
                    return invalid("the pack names no commit to start from");
                }
                let branch = self
                    .free_branch(git, &primary, manifest.branch.as_deref(), short, cancel)
                    .await?;
                let root = self.config.worktrees_root.clone();
                let folder = format!(
                    "{}-{short}",
                    ot_git::slug(&format!("{}-{branch}", repository.name), 60)
                );
                let settings = self
                    .store
                    .resolve_worktree_settings(
                        Some(repository.id),
                        ot_git::project_config::read_worktree_defaults(&primary),
                        &self.worktree_defaults(),
                    )
                    .await
                    .map_err(store_error)?
                    .settings;
                let locked = ot_git::lock_repository(&primary, cancel)
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                let path = ot_git::prepare(
                    git,
                    ot_git::Placement {
                        primary: &primary,
                        root: &root,
                        folder: &folder,
                        existing: None,
                        branch: &branch,
                        base: &start,
                        // The other machine's changes may touch any file.
                        sparse: ot_git::Sparse::Off,
                        fast_clone: settings.fast_clone.then_some(repository.id),
                    },
                    cancel,
                )
                .await
                .map_err(|err| ApiError::Invalid(git_message(err)))?
                .path;
                drop(locked);
                made.worktree = Some((primary.clone(), path.clone(), branch.clone()));
                if let Some((_, reference)) = made.temp_ref.take() {
                    let _ = git
                        .output(&primary, &["update-ref", "-d", &reference], cancel)
                        .await;
                }
                if manifest.patch_bytes > 0 {
                    let out = git
                        .output(
                            &path,
                            &[
                                "apply",
                                "--index",
                                "--binary",
                                "--whitespace=nowarn",
                                &sections.patch.to_string_lossy(),
                            ],
                            cancel,
                        )
                        .await
                        .map_err(|err| ApiError::Invalid(git_message(err)))?;
                    if !out.success {
                        return invalid(format!(
                            "the thread's uncommitted changes do not apply on this machine: {}",
                            out.combined.trim()
                        ));
                    }
                }
                // Logged when it fails: the thread can go on without them.
                ot_git::init_submodules(git, &path, settings.submodules, cancel)
                    .await
                    .map_err(|err| ApiError::Invalid(git_message(err)))?;
                let checkout = self
                    .store
                    .register_checkout(NewCheckout {
                        repository_id: repository.id,
                        kind: CheckoutKind::Worktree,
                        path: path.to_string_lossy().into_owned(),
                        branch: Some(branch),
                        display_name: None,
                        foreign_skill_injection_enabled: false,
                        managed: true,
                    })
                    .await
                    .map_err(store_error)?;
                made.checkout_path = Some(checkout.path.clone());
                Ok(vec![checkout.id])
            }
        }
    }

    /// The pack's branch name when free here, else a prefixed one.
    async fn free_branch(
        &self,
        git: &Git,
        primary: &Path,
        wanted: Option<&str>,
        short: &str,
        cancel: &CancellationToken,
    ) -> RpcResult<String> {
        let mut candidates = Vec::new();
        match wanted {
            Some(name)
                if ot_git::valid_branch(git, primary, name, cancel)
                    .await
                    .unwrap_or(false) =>
            {
                candidates.push(name.to_owned());
                candidates.push(format!("continued/{name}"));
                for n in 2..20 {
                    candidates.push(format!("continued/{name}-{n}"));
                }
            }
            _ => candidates.push(format!("continued/{short}")),
        }
        for name in candidates {
            if !ot_git::resolves(git, primary, &format!("refs/heads/{name}"), cancel).await {
                return Ok(name);
            }
        }
        invalid("every branch name this thread could take is already used here")
    }
}

/// What unpacking made, so a failure can put everything back.
#[derive(Default)]
struct Made {
    folder: Option<PathBuf>,
    repository: Option<ot_api::domain::RepositoryId>,
    worktree: Option<(PathBuf, PathBuf, String)>,
    temp_ref: Option<(PathBuf, String)>,
    checkout_path: Option<String>,
}

impl Made {
    async fn undo(&mut self, service: &Service, git: &Git) {
        let cancel = CancellationToken::new();
        if let Some(path) = self.checkout_path.take() {
            let _ = service.store.deregister_checkout(&path).await;
        }
        if let Some((primary, path, branch)) = self.worktree.take() {
            let path_text = path.to_string_lossy().into_owned();
            let _ = ot_git::remove_worktree(git, &primary, &path_text, true, &cancel).await;
            let _ = tokio::fs::remove_dir_all(&path).await;
            let _ = ot_git::delete_branch(git, &primary, &branch, true, &cancel).await;
        }
        if let Some((primary, reference)) = self.temp_ref.take() {
            let _ = git
                .output(&primary, &["update-ref", "-d", &reference], &cancel)
                .await;
        }
        if let Some(dir) = self.folder.take() {
            if let Some(path) = dir.to_str() {
                let _ = service.store.deregister_checkout(path).await;
            }
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
        if let Some(id) = self.repository.take() {
            let _ = service.store.delete_repository(id).await;
        }
    }
}

/// The files a pack was split into.
struct Sections {
    history: PathBuf,
    bundle: PathBuf,
    bundle_len: u64,
    patch: PathBuf,
    tar: PathBuf,
}

/// Split the received stream into its section files, and hash it.
fn split_pack(
    pack: &Path,
    manifest: &ContinueManifest,
    dir: &Path,
) -> std::io::Result<(String, Sections)> {
    let mut input = std::fs::File::open(pack)?;
    let mut hash = Sha256::new();
    let sections = Sections {
        history: dir.join("history.json"),
        bundle: dir.join("bundle"),
        bundle_len: manifest.bundle_bytes,
        patch: dir.join("patch"),
        tar: dir.join("tar"),
    };
    for (path, len) in [
        (&sections.history, manifest.history_bytes),
        (&sections.bundle, manifest.bundle_bytes),
        (&sections.patch, manifest.patch_bytes),
        (&sections.tar, manifest.tar_bytes),
    ] {
        let mut out = std::fs::File::create(path)?;
        let mut left = len;
        let mut buffer = vec![0u8; 1 << 20];
        while left > 0 {
            let want = usize::try_from(left.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let n = input.read(&mut buffer[..want])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the pack is shorter than its manifest",
                ));
            }
            hash.update(&buffer[..n]);
            out.write_all(&buffer[..n])?;
            left -= n as u64;
        }
    }
    Ok((to_hex(&hash.finalize()), sections))
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |meta| meta.len())
}

/// The commit where HEAD leaves `base`: against the remote's copy first, since that is what
/// another machine can fetch, then the local branch.
async fn merge_base_with(
    git: &Git,
    path: &Path,
    base: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    for reference in [format!("origin/{base}"), base.to_owned()] {
        if let Ok(out) = git
            .output(path, &["merge-base", "HEAD", &reference], cancel)
            .await
            && out.success
            && !out.stdout.trim().is_empty()
        {
            return Some(out.stdout.trim().to_owned());
        }
    }
    None
}

/// The paths of a folder to carry, relative to it: for a git repository the tracked and
/// untracked files that are not ignored plus its `.git` folder, for any other folder everything.
async fn folder_files(
    git: &Git,
    path: &Path,
    cancel: &CancellationToken,
) -> RpcResult<Vec<String>> {
    let inside = git
        .output(path, &["rev-parse", "--show-toplevel"], cancel)
        .await
        .ok()
        .filter(|out| out.success)
        .and_then(|out| ot_platform::files::canonicalize(out.stdout.trim()).ok())
        .is_some_and(|top| ot_platform::files::canonicalize(path).is_ok_and(|here| here == top));
    if inside {
        let out = git
            .run(
                path,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ],
                cancel,
            )
            .await
            .map_err(|err| ApiError::Invalid(git_message(err)))?;
        let mut files: Vec<String> = out
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        // A file git lists that is gone (deleted, not yet staged) is not carried.
        files.retain(|name| std::fs::symlink_metadata(path.join(name)).is_ok());
        if path.join(".git").is_dir() {
            files.push(".git".to_owned());
        }
        return Ok(files);
    }
    let root = path.to_path_buf();
    blocking(move || {
        let mut found = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let rel = entry
                    .path()
                    .strip_prefix(&root)
                    .map(|rel| rel.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if kind.is_dir() {
                    stack.push(entry.path());
                } else {
                    found.push(rel);
                }
            }
        }
        Ok(found)
    })
    .await
}

/// The total size of `files` under `root`, and of a `.git` folder in the list.
fn measure(root: &Path, files: &[String]) -> u64 {
    fn tree(path: &Path) -> u64 {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return 0;
        };
        if meta.is_dir() {
            std::fs::read_dir(path)
                .map(|entries| entries.flatten().map(|entry| tree(&entry.path())).sum())
                .unwrap_or(0)
        } else {
            meta.len()
        }
    }
    files.iter().map(|name| tree(&root.join(name))).sum()
}

/// A tar of `files` under `root`, with the system `tar`.
async fn make_tar(root: &Path, files: &[String], work: &Path, out: &Path) -> RpcResult<()> {
    let list = work.join("files");
    let mut text = Vec::new();
    for name in files {
        text.extend_from_slice(name.as_bytes());
        text.push(0);
    }
    let path = list.clone();
    blocking(move || std::fs::write(path, text)).await?;
    let result = Command::new(ot_platform::program::tar())
        .env("COPYFILE_DISABLE", "1")
        .arg("-cf")
        .arg(out)
        .arg("-C")
        .arg(root)
        .arg("--null")
        .arg("-T")
        .arg(&list)
        .output()
        .await
        .map_err(|err| internal(format!("could not run tar: {err}")))?;
    let _ = std::fs::remove_file(&list);
    if !result.status.success() {
        return invalid(format!(
            "could not pack the folder: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(())
}

async fn extract_tar(tar: &Path, into: &Path) -> RpcResult<()> {
    let result = Command::new(ot_platform::program::tar())
        .arg("-xf")
        .arg(tar)
        .arg("-C")
        .arg(into)
        .output()
        .await
        .map_err(|err| internal(format!("could not run tar: {err}")))?;
    if !result.status.success() {
        return invalid(format!(
            "could not unpack the folder: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(())
}
