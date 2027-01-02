//! `chat.rewindPreview` and `chat.rewind` (OT plan a2a61f62, decisions 16 to 19) over temporary
//! repositories: two worktrees on one thread branch (one with a submodule), and primary checkouts.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, ensure};
use jsonrpsee::MethodsError as ClientError;
use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::codes;
use ot_api::domain::{Attachment, SettingKey, SettingsScope};
use ot_api::domain::{
    Chat, ChatAccess, ChatTurn, ChatTurnId, ChatTurnKind, CheckoutId, CheckoutKind, NewChat,
    NewChatTurn, NewCheckout, NewRepository, RepositoryId, TurnStatus,
};
use ot_api::{EditFromResult, RewindPreview, RewindResult};
use ot_git::Git;
use ot_service::{Config, Service};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

fn write(dir: &Path, file: &str, text: &str) -> anyhow::Result<()> {
    let path = dir.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

fn read(dir: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(file)).ok()
}

/// A repository with a bare origin, `a.txt` and `sub/f.txt`; its primary checkout is `base/<name>`.
fn init_repo(base: &Path, name: &str) -> anyhow::Result<(PathBuf, PathBuf)> {
    let primary = base.join(name);
    let origin = base.join(format!("{name}-origin.git"));
    std::fs::create_dir_all(&primary)?;
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;
    git(&primary, &["init", "-q", "-b", "main"])?;
    write(&primary, "a.txt", &format!("{name} one"))?;
    write(&primary, "sub/f.txt", "f")?;
    git(&primary, &["add", "-A"])?;
    git(&primary, &["commit", "-q", "-m", "first"])?;
    git(
        &primary,
        &["remote", "add", "origin", origin.to_str().context("path")?],
    )?;
    git(&primary, &["push", "-q", "-u", "origin", "main"])?;
    Ok((primary, origin))
}

struct Repo {
    repository: RepositoryId,
    primary_checkout: CheckoutId,
    primary: PathBuf,
    /// The worktree on `chat/x`.
    worktree: PathBuf,
    worktree_checkout: CheckoutId,
}

struct World {
    _dir: tempfile::TempDir,
    base: PathBuf,
    service: Service,
    module: RpcModule<Service>,
    git: Git,
}

impl World {
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = ot_platform::files::canonicalize(dir.path())?;
        let config = Config {
            model_dir: base.join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config).await?;
        let module: RpcModule<Service> = service.clone().into_rpc();
        Ok(Self {
            _dir: dir,
            base,
            service,
            module,
            git: Git::new("git"),
        })
    }

    /// A repository registered with its primary checkout and a worktree on `chat/x`.
    async fn repo(&self, name: &str) -> anyhow::Result<Repo> {
        let (primary, _) = init_repo(&self.base, name)?;
        let repository = self
            .service
            .store()
            .register_repository(NewRepository {
                id: None,
                name: name.to_owned(),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        let primary_checkout = self
            .service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: primary.display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let worktree = self.base.join("thread").join(name);
        git(
            &primary,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "chat/x",
                worktree.to_str().context("path")?,
            ],
        )?;
        let worktree_checkout = self
            .service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Worktree,
                path: worktree.display().to_string(),
                branch: Some("chat/x".to_owned()),
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: true,
            })
            .await?;
        Ok(Repo {
            repository: repository.id,
            primary_checkout: primary_checkout.id,
            primary,
            worktree,
            worktree_checkout: worktree_checkout.id,
        })
    }

    async fn chat(&self, targets: Vec<CheckoutId>) -> anyhow::Result<Chat> {
        Ok(self
            .service
            .store()
            .create_chat(NewChat {
                id: None,
                title: "Rewind".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets,
            })
            .await?)
    }

    /// A turn that starts (every target is snapshotted as the runner does) and is left running.
    async fn start_turn(&self, chat: &Chat, prompt: &str) -> anyhow::Result<ChatTurn> {
        let store = self.service.store();
        let queued = store
            .append_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: prompt.to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: chat.targets.clone(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        let started = store.start_chat_turn(queued.id).await?;
        let warnings = ot_chat::snapshots::snapshot_turn(
            store,
            &self.git,
            chat,
            &started,
            ot_chat::snapshots::SNAPSHOT_TURNS_KEPT,
            &CancellationToken::new(),
        )
        .await?;
        ensure!(warnings.is_empty(), "{warnings:?}");
        Ok(started)
    }

    async fn finish(&self, turn: &ChatTurn) -> anyhow::Result<()> {
        self.service
            .store()
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
            .await?;
        Ok(())
    }

    /// A turn settles as the runner settles it: every repository is snapshotted again, then the
    /// turn is finished (OT plan a2a61f62).
    async fn finish_with_end(&self, turn: &ChatTurn) -> anyhow::Result<()> {
        ot_chat::snapshots::snapshot_turn_end(
            self.service.store(),
            &self.git,
            turn,
            &CancellationToken::new(),
        )
        .await;
        self.finish(turn).await
    }

    async fn preview(&self, chat: &Chat, turn: &ChatTurn) -> anyhow::Result<RewindPreview> {
        Ok(self
            .module
            .call(
                "chat.rewindPreview",
                params(json!({"chatId": chat.id, "turnId": turn.id}))?,
            )
            .await?)
    }

    async fn rewind(
        &self,
        chat: &Chat,
        turn: &ChatTurn,
        drop_pushed: bool,
        primary: bool,
    ) -> Result<RewindResult, ClientError> {
        self.module
            .call(
                "chat.rewind",
                params(json!({"chatId": chat.id, "turnId": turn.id,
                       "confirm": {"dropPushedCommits": drop_pushed, "primaryCheckouts": primary}}))
                .map_err(|err| {
                    ClientError::Parse(serde_json::Error::io(std::io::Error::other(
                        err.to_string(),
                    )))
                })?,
            )
            .await
    }
}

fn code_of(err: &ClientError) -> Option<i32> {
    match err {
        ClientError::JsonRpc(call) => Some(call.code()),
        _ => None,
    }
}

fn message_of(err: &ClientError) -> String {
    match err {
        ClientError::JsonRpc(call) => call.message().to_owned(),
        other => other.to_string(),
    }
}

fn snapshot_refs(dir: &Path) -> anyhow::Result<Vec<String>> {
    Ok(git(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/openthrottle/snapshots/",
        ],
    )?
    .lines()
    .map(str::to_owned)
    .collect())
}

#[tokio::test]
async fn a_rewind_restores_every_repository_adds_a_marker_and_can_be_undone() -> anyhow::Result<()>
{
    let w = World::new().await?;
    let apex = w.repo("apex").await?;
    let billing = w.repo("billing").await?;
    // A submodule inside apex's worktree is a repository of its own.
    let shared = w.base.join("shared-origin");
    std::fs::create_dir_all(&shared)?;
    git(&shared, &["init", "-q", "-b", "main"])?;
    write(&shared, "s.txt", "shared")?;
    git(&shared, &["add", "-A"])?;
    git(&shared, &["commit", "-q", "-m", "shared"])?;
    git(
        &apex.worktree,
        &[
            "submodule",
            "add",
            "-q",
            shared.to_str().context("path")?,
            "libs/shared",
        ],
    )?;
    git(&apex.worktree, &["commit", "-q", "-m", "add the submodule"])?;
    let chat = w
        .chat(vec![apex.worktree_checkout, billing.worktree_checkout])
        .await?;

    // Turn 1 starts from a tree with one staged, one unstaged and one untracked change.
    write(&apex.worktree, "a.txt", "apex staged")?;
    git(&apex.worktree, &["add", "a.txt"])?;
    write(&billing.worktree, "a.txt", "billing unstaged")?;
    write(&billing.worktree, "keep.txt", "untracked at turn 1")?;
    write(&billing.worktree, "ignored.log", "ignored")?;
    write(&billing.worktree, ".gitignore", "*.log\n")?;
    let apex_head = git(&apex.worktree, &["rev-parse", "HEAD"])?;
    let billing_head = git(&billing.worktree, &["rev-parse", "HEAD"])?;
    let turn1 = w.start_turn(&chat, "first").await?;
    let rows = w.service.store().turn_snapshots(turn1.id).await?;
    assert_eq!(rows.len(), 3, "two worktrees and one submodule: {rows:?}");

    // The agent works: commits, edits, new files.
    write(&apex.worktree, "n.txt", "new")?;
    write(&apex.worktree, "a.txt", "apex changed")?;
    git(&apex.worktree, &["add", "-A"])?;
    git(&apex.worktree, &["commit", "-q", "-m", "agent commit"])?;
    write(&billing.worktree, "a.txt", "billing agent")?;
    std::fs::remove_file(billing.worktree.join("keep.txt"))?;
    write(&billing.worktree, "created.txt", "x")?;
    write(&apex.worktree, "libs/shared/inner.txt", "agent")?;
    w.finish(&turn1).await?;
    let turn2 = w.start_turn(&chat, "second").await?;
    write(&apex.worktree, "later.txt", "later")?;
    w.finish(&turn2).await?;

    let preview = w.preview(&chat, &turn1).await?;
    assert_eq!(preview.blocked, None);
    assert_eq!(preview.note, None);
    assert_eq!(preview.repos.len(), 3);
    let by_name = |name: &str| {
        preview
            .repos
            .iter()
            .find(|repo| repo.name == name)
            .with_context(|| format!("repo {name}: {:?}", preview.repos))
    };
    let (a, b, s) = (by_name("apex")?, by_name("billing")?, by_name("shared")?);
    assert!(a.has_snapshot && b.has_snapshot && s.has_snapshot);
    assert!(!a.is_primary_checkout && !b.is_primary_checkout && !s.is_primary_checkout);
    assert_eq!(a.commits_dropped, 1);
    assert!(a.unpushed_only);
    assert!(!a.remote_has_dropped_commits);
    assert_eq!(b.commits_dropped, 0);
    assert_eq!(a.files_changed, 3, "a.txt, n.txt, later.txt");
    assert_eq!(b.files_changed, 3, "a.txt, keep.txt, created.txt");
    assert_eq!(s.files_changed, 1);
    assert!(a.outside_changes.is_empty() && b.outside_changes.is_empty());
    assert_eq!(a.checkout_id, Some(apex.worktree_checkout));
    assert_eq!(s.checkout_id, None);
    assert_eq!(a.repository_id, apex.repository);

    let result = w.rewind(&chat, &turn1, false, false).await?;
    assert!(result.applied, "{result:?}");
    assert!(!result.undo_failed);
    assert!(result.repos.iter().all(|repo| repo.restored));

    assert_eq!(git(&apex.worktree, &["rev-parse", "HEAD"])?, apex_head);
    assert_eq!(
        read(&apex.worktree, "a.txt").as_deref(),
        Some("apex staged")
    );
    assert_eq!(read(&apex.worktree, "n.txt"), None);
    assert_eq!(read(&apex.worktree, "later.txt"), None);
    assert_eq!(read(&apex.worktree, "libs/shared/inner.txt"), None);
    assert_eq!(
        git(&billing.worktree, &["rev-parse", "HEAD"])?,
        billing_head
    );
    assert_eq!(
        read(&billing.worktree, "a.txt").as_deref(),
        Some("billing unstaged")
    );
    assert_eq!(
        read(&billing.worktree, "keep.txt").as_deref(),
        Some("untracked at turn 1")
    );
    assert_eq!(read(&billing.worktree, "created.txt"), None);
    assert_eq!(
        read(&billing.worktree, "ignored.log").as_deref(),
        Some("ignored")
    );
    assert_eq!(
        git(&apex.worktree, &["symbolic-ref", "--short", "HEAD"])?,
        "chat/x"
    );

    // The transcript keeps every turn and gains a marker.
    let marker_id = result.marker_turn_id.context("marker turn")?;
    let turns = w.service.store().list_chat_turns(chat.id).await?;
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].id, turn1.id);
    assert_eq!(turns[0].prompt, "first");
    assert_eq!(turns[0].kind, ChatTurnKind::Prompt);
    assert_eq!(turns[1].id, turn2.id);
    assert_eq!(turns[2].id, marker_id);
    assert_eq!(turns[2].kind, ChatTurnKind::RewindMarker);
    assert_eq!(turns[2].status, TurnStatus::Completed);
    assert_eq!(turns[2].prompt, "Rewound 3 repositories to before turn 1.");
    // The agent's next prompt gets a one-time note.
    let note = w.service.store().take_chat_prompt_note(chat.id).await?;
    assert_eq!(
        note.as_deref(),
        Some(
            "The working trees were rewound to their state before turn 1; re-read files before editing."
        )
    );
    assert_eq!(
        w.service.store().take_chat_prompt_note(chat.id).await?,
        None
    );

    // Rewinding to the marker puts the repositories back as they were just before the rewind.
    let undone = w.rewind(&chat, &turns[2], false, false).await?;
    assert!(undone.applied, "{undone:?}");
    assert_eq!(read(&apex.worktree, "n.txt").as_deref(), Some("new"));
    assert_eq!(read(&apex.worktree, "later.txt").as_deref(), Some("later"));
    assert_eq!(read(&billing.worktree, "created.txt").as_deref(), Some("x"));
    assert_eq!(
        read(&apex.worktree, "a.txt").as_deref(),
        Some("apex changed")
    );
    assert_ne!(git(&apex.worktree, &["rev-parse", "HEAD"])?, apex_head);
    Ok(())
}

#[tokio::test]
async fn a_failure_in_the_second_repository_puts_the_first_back() -> anyhow::Result<()> {
    let w = World::new().await?;
    let apex = w.repo("apex").await?;
    let billing = w.repo("billing").await?;
    let chat = w
        .chat(vec![apex.worktree_checkout, billing.worktree_checkout])
        .await?;
    write(&billing.worktree, "sub/f.txt", "edited before the turn")?;
    let turn1 = w.start_turn(&chat, "first").await?;
    write(&apex.worktree, "a.txt", "apex edited")?;
    write(&apex.worktree, "extra.txt", "x")?;
    // The agent undoes billing's edit, so only the rewind has to write that file again.
    git(&billing.worktree, &["checkout", "--", "sub/f.txt"])?;
    w.finish(&turn1).await?;
    // Billing's `sub` folder becomes read-only, or on Windows its file is held open: the file cannot
    // be written back.
    let locked = billing.worktree.join("sub");
    #[cfg(windows)]
    let held = {
        use std::os::windows::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .read(true)
            // FILE_SHARE_READ
            .share_mode(1)
            .open(locked.join("f.txt"))?
    };
    ot_platform::files::set_mode(&locked, 0o555)?;

    let result = w.rewind(&chat, &turn1, false, false).await;
    ot_platform::files::set_mode(&locked, 0o755)?;
    #[cfg(windows)]
    drop(held);
    let result = result?;

    assert!(!result.applied, "{result:?}");
    assert!(!result.undo_failed, "{result:?}");
    assert_eq!(result.marker_turn_id, None);
    assert_eq!(result.repos.len(), 2);
    assert!(!result.repos[0].restored);
    assert!(
        result.repos[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("put back")),
        "{result:?}"
    );
    assert!(!result.repos[1].restored);
    assert!(result.repos[1].error.is_some());
    // Everything is as it was before the rewind began.
    assert_eq!(
        read(&apex.worktree, "a.txt").as_deref(),
        Some("apex edited")
    );
    assert_eq!(read(&apex.worktree, "extra.txt").as_deref(), Some("x"));
    assert_eq!(read(&billing.worktree, "sub/f.txt").as_deref(), Some("f"));
    // No marker, no note, no safety refs left behind.
    assert_eq!(w.service.store().list_chat_turns(chat.id).await?.len(), 1);
    assert_eq!(
        w.service.store().take_chat_prompt_note(chat.id).await?,
        None
    );
    for repo in [&apex, &billing] {
        let refs = snapshot_refs(&repo.worktree)?;
        assert_eq!(refs.len(), 1, "only the turn's snapshot: {refs:?}");
        assert!(refs[0].ends_with(&turn1.id.to_string()));
    }
    Ok(())
}

#[tokio::test]
async fn a_rewind_is_refused_while_a_turn_runs_and_when_blocked() -> anyhow::Result<()> {
    let w = World::new().await?;
    let apex = w.repo("apex").await?;
    let chat = w.chat(vec![apex.worktree_checkout]).await?;
    let turn1 = w.start_turn(&chat, "first").await?;
    write(&apex.worktree, "a.txt", "edited")?;
    // The turn is still running.
    let err = w
        .rewind(&chat, &turn1, false, false)
        .await
        .expect_err("busy");
    assert_eq!(code_of(&err), Some(codes::CHAT_BUSY), "{err}");
    let preview = w.preview(&chat, &turn1).await?;
    assert!(
        preview
            .blocked
            .is_some_and(|why| why.contains("queued or running"))
    );
    assert_eq!(read(&apex.worktree, "a.txt").as_deref(), Some("edited"));

    // A queued turn blocks it as well.
    w.finish(&turn1).await?;
    let queued = w
        .service
        .store()
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "later".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: chat.targets.clone(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    let err = w
        .rewind(&chat, &turn1, false, false)
        .await
        .expect_err("busy");
    assert_eq!(code_of(&err), Some(codes::CHAT_BUSY));
    w.service.store().remove_queued_turn(queued.id).await?;

    // A turn with no snapshots, an unknown turn, and a repository on another branch.
    let bare = w
        .service
        .store()
        .append_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "no snapshots".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    w.service.store().start_chat_turn(bare.id).await?;
    w.finish(&bare).await?;
    let preview = w.preview(&chat, &bare).await?;
    assert!(preview.repos.is_empty());
    assert!(
        preview
            .blocked
            .is_some_and(|why| why.contains("no snapshots"))
    );
    let err = w
        .rewind(&chat, &bare, false, false)
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::INVALID));
    let missing = w
        .module
        .call::<_, RewindPreview>(
            "chat.rewindPreview",
            params(json!({"chatId": chat.id, "turnId": ChatTurnId::new_v7()}))?,
        )
        .await
        .expect_err("unknown turn");
    assert_eq!(code_of(&missing), Some(codes::NOT_FOUND));

    git(&apex.worktree, &["switch", "-q", "-c", "elsewhere"])?;
    let preview = w.preview(&chat, &turn1).await?;
    let why = preview.blocked.context("blocked")?;
    assert!(why.contains("elsewhere") && why.contains("chat/x"), "{why}");
    assert!(preview.repos[0].problem.is_some());
    let err = w
        .rewind(&chat, &turn1, false, false)
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::INVALID));
    assert_eq!(read(&apex.worktree, "a.txt").as_deref(), Some("edited"));
    Ok(())
}

#[tokio::test]
async fn dropping_pushed_commits_needs_a_confirmation_and_never_touches_the_remote()
-> anyhow::Result<()> {
    let w = World::new().await?;
    let apex = w.repo("apex").await?;
    let billing = w.repo("billing").await?;
    let chat = w
        .chat(vec![apex.worktree_checkout, billing.worktree_checkout])
        .await?;
    let turn1 = w.start_turn(&chat, "first").await?;
    write(&apex.worktree, "a.txt", "pushed work")?;
    git(&apex.worktree, &["commit", "-q", "-am", "pushed"])?;
    git(&apex.worktree, &["push", "-q", "-u", "origin", "chat/x"])?;
    write(&apex.worktree, "a.txt", "local only")?;
    git(&apex.worktree, &["commit", "-q", "-am", "local"])?;
    w.finish(&turn1).await?;
    let remote_before = git(&apex.worktree, &["ls-remote", "origin", "chat/x"])?;

    let preview = w.preview(&chat, &turn1).await?;
    let a = preview
        .repos
        .iter()
        .find(|r| r.name == "apex")
        .context("apex")?;
    assert_eq!(a.commits_dropped, 2);
    assert!(a.remote_has_dropped_commits);
    assert!(!a.unpushed_only, "one of the two is on the remote");
    assert!(
        preview
            .note
            .as_deref()
            .is_some_and(|n| n.contains("non-fast-forward"))
    );
    assert!(
        !preview
            .repos
            .iter()
            .find(|r| r.name == "billing")
            .context("billing")?
            .remote_has_dropped_commits
    );

    let err = w
        .rewind(&chat, &turn1, false, false)
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::INVALID));
    assert!(message_of(&err).contains("apex"), "{}", message_of(&err));
    assert!(!message_of(&err).contains("billing"));
    assert_eq!(read(&apex.worktree, "a.txt").as_deref(), Some("local only"));

    let result = w.rewind(&chat, &turn1, true, false).await?;
    assert!(result.applied, "{result:?}");
    assert_eq!(read(&apex.worktree, "a.txt").as_deref(), Some("apex one"));
    // The remote is as it was: nothing was pushed or forced.
    assert_eq!(
        git(&apex.worktree, &["ls-remote", "origin", "chat/x"])?,
        remote_before
    );
    Ok(())
}

#[tokio::test]
async fn a_primary_checkout_is_rewound_only_behind_a_confirmation_listing_outside_changes()
-> anyhow::Result<()> {
    let w = World::new().await?;
    let apex = w.repo("apex").await?;
    let chat = w.chat(vec![apex.primary_checkout]).await?;
    let turn1 = w.start_turn(&chat, "first").await?;
    write(&apex.primary, "a.txt", "edited in the chat")?;
    w.finish(&turn1).await?;
    // The user edits a file in the checkout, outside the chat.
    write(&apex.primary, "outside.txt", "by hand")?;

    let preview = w.preview(&chat, &turn1).await?;
    let [repo] = preview.repos.as_slice() else {
        anyhow::bail!("{preview:?}");
    };
    assert!(repo.is_primary_checkout);
    assert_eq!(repo.files_changed, 2);
    assert!(
        repo.outside_changes.contains(&"outside.txt".to_owned()),
        "{repo:?}"
    );

    let err = w
        .rewind(&chat, &turn1, false, false)
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), Some(codes::INVALID));
    assert!(message_of(&err).contains("primary checkout"));
    assert_eq!(
        read(&apex.primary, "outside.txt").as_deref(),
        Some("by hand")
    );

    let result = w.rewind(&chat, &turn1, false, true).await?;
    assert!(result.applied, "{result:?}");
    assert_eq!(read(&apex.primary, "outside.txt"), None);
    assert_eq!(read(&apex.primary, "a.txt").as_deref(), Some("apex one"));
    Ok(())
}

/// Three primary checkouts; turn 1 adds `agent.txt` in each and turn 2 appends a line.
async fn three_checkouts_over_two_turns(
    w: &World,
    end_snapshots: bool,
) -> anyhow::Result<(Vec<Repo>, Chat, ChatTurn, ChatTurn)> {
    let mut repos = Vec::new();
    for name in ["apex", "billing", "cargo"] {
        repos.push(w.repo(name).await?);
    }
    let chat = w
        .chat(repos.iter().map(|repo| repo.primary_checkout).collect())
        .await?;
    let turn1 = w.start_turn(&chat, "first").await?;
    for repo in &repos {
        write(&repo.primary, "agent.txt", "one\n")?;
    }
    if end_snapshots {
        w.finish_with_end(&turn1).await?;
    } else {
        w.finish(&turn1).await?;
    }
    let turn2 = w.start_turn(&chat, "second").await?;
    for repo in &repos {
        write(&repo.primary, "agent.txt", "one\ntwo\n")?;
    }
    if end_snapshots {
        w.finish_with_end(&turn2).await?;
    } else {
        w.finish(&turn2).await?;
    }
    Ok((repos, chat, turn1, turn2))
}

#[tokio::test]
async fn the_agents_own_edits_are_not_outside_changes_but_a_hand_edit_after_it_stopped_is()
-> anyhow::Result<()> {
    let w = World::new().await?;
    let (repos, chat, _turn1, turn2) = three_checkouts_over_two_turns(&w, true).await?;
    for turn in [&turn2] {
        for row in w.service.store().turn_snapshots(turn.id).await? {
            assert!(
                row.end_ref_name.is_some() && row.end_commit_sha.is_some(),
                "{row:?}"
            );
        }
    }

    let preview = w.preview(&chat, &turn2).await?;
    assert_eq!(preview.repos.len(), 3);
    for repo in &preview.repos {
        assert_eq!(repo.problem, None, "{repo:?}");
        assert_eq!(repo.files_changed, 1, "{repo:?}");
        assert!(repo.outside_changes.is_empty(), "{repo:?}");
    }

    // The user edits one file in one checkout after the agent stopped.
    write(&repos[1].primary, "a.txt", "by hand")?;
    let preview = w.preview(&chat, &turn2).await?;
    for (index, repo) in preview.repos.iter().enumerate() {
        let want: Vec<String> = if index == 1 {
            vec!["a.txt".to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(repo.outside_changes, want, "{repo:?}");
    }
    Ok(())
}

#[tokio::test]
async fn without_end_snapshots_the_preview_measures_against_the_turn_start() -> anyhow::Result<()> {
    let w = World::new().await?;
    let (_repos, chat, _turn1, turn2) = three_checkouts_over_two_turns(&w, false).await?;
    for row in w.service.store().turn_snapshots(turn2.id).await? {
        assert_eq!((row.end_ref_name, row.end_commit_sha), (None, None));
    }
    let preview = w.preview(&chat, &turn2).await?;
    for repo in &preview.repos {
        assert_eq!(
            repo.outside_changes,
            vec!["agent.txt".to_owned()],
            "{repo:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn end_snapshot_refs_go_wherever_the_start_snapshot_refs_do() -> anyhow::Result<()> {
    let w = World::new().await?;
    let (repos, chat, turn1, _turn2) = three_checkouts_over_two_turns(&w, true).await?;
    let store = w.service.store();
    let cancel = CancellationToken::new();
    // Two refs per turn per repository: the start and the end.
    for repo in &repos {
        assert_eq!(snapshot_refs(&repo.primary)?.len(), 4);
    }

    // Pruning to the newest turn removes turn 1's start and end refs.
    ot_chat::snapshots::prune_chat_snapshots(store, &w.git, chat.id, 1, &cancel).await?;
    assert!(store.turn_snapshots(turn1.id).await?.is_empty());
    for repo in &repos {
        let refs = snapshot_refs(&repo.primary)?;
        assert_eq!(refs.len(), 2, "{refs:?}");
        assert!(
            refs.iter()
                .all(|name| !name.contains(&turn1.id.to_string()))
        );
    }

    // Discarding a checkout's snapshots removes the rest.
    for repo in &repos {
        let path = repo.primary.to_str().context("path")?;
        ot_chat::snapshots::discard_worktree_snapshots(store, &w.git, path, &repo.primary, &cancel)
            .await;
        assert!(snapshot_refs(&repo.primary)?.is_empty());
    }
    assert!(store.chat_snapshots(chat.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn deleting_a_chat_removes_its_snapshot_refs_and_rows() -> anyhow::Result<()> {
    let w = World::new().await?;
    let (repos, chat, _turn1, _turn2) = three_checkouts_over_two_turns(&w, true).await?;
    for repo in &repos {
        assert!(!snapshot_refs(&repo.primary)?.is_empty());
    }
    w.service.chat_delete(chat.id).await?;
    for repo in &repos {
        assert!(snapshot_refs(&repo.primary)?.is_empty());
    }
    assert!(w.service.store().chat_snapshots(chat.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_sweep_cleans_the_snapshots_of_chats_deleted_before() -> anyhow::Result<()> {
    let w = World::new().await?;
    let (repos, chat, _turn1, _turn2) = three_checkouts_over_two_turns(&w, true).await?;
    // Deleted straight in the store, as before deletion pruned snapshots.
    w.service.store().delete_chat(chat.id).await?;
    for repo in &repos {
        assert!(!snapshot_refs(&repo.primary)?.is_empty());
    }
    assert_eq!(w.service.sweep_deleted_chat_snapshots().await, 1);
    for repo in &repos {
        assert!(snapshot_refs(&repo.primary)?.is_empty());
    }
    assert!(w.service.store().chat_snapshots(chat.id).await?.is_empty());
    assert_eq!(w.service.sweep_deleted_chat_snapshots().await, 0);
    Ok(())
}

#[tokio::test]
async fn after_a_rewind_the_restored_tree_is_the_baseline_for_outside_changes() -> anyhow::Result<()>
{
    let w = World::new().await?;
    let (repos, chat, _turn1, turn2) = three_checkouts_over_two_turns(&w, true).await?;
    let before = w.preview(&chat, &turn2).await?;
    assert!(before.repos.iter().all(|r| r.outside_changes.is_empty()));

    let result = w.rewind(&chat, &turn2, false, true).await?;
    assert!(result.applied, "{result:?}");
    assert_eq!(
        read(&repos[0].primary, "agent.txt").as_deref(),
        Some("one\n")
    );

    // The restored tree differs from the rewound turn's end, yet nothing is outside.
    let after = w.preview(&chat, &turn2).await?;
    for repo in &after.repos {
        assert_eq!(repo.problem, None, "{repo:?}");
        assert!(repo.outside_changes.is_empty(), "{repo:?}");
    }

    // A hand edit after the rewind still shows.
    write(&repos[1].primary, "a.txt", "by hand")?;
    let after = w.preview(&chat, &turn2).await?;
    assert_eq!(after.repos[1].outside_changes, vec!["a.txt".to_owned()]);
    assert!(after.repos[0].outside_changes.is_empty());
    Ok(())
}

/// `chat.editFrom` with the files: both happen, or neither does.
#[tokio::test]
async fn edit_from_here_restores_the_files_too_or_changes_nothing() -> anyhow::Result<()> {
    let w = World::new().await?;
    w.service
        .store()
        .set_setting(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            &json!(w.base.join("attachments").display().to_string()),
        )
        .await?;
    let repo = w.repo("apex").await?;
    let chat = w.chat(vec![repo.primary_checkout]).await?;
    let one = w.start_turn(&chat, "first").await?;
    w.finish_with_end(&one).await?;
    let file: Attachment = w
        .module
        .call(
            "attachment.upload",
            params(json!({"fileName": "note.txt", "data": "aGVsbG8="}))?,
        )
        .await?;
    let two = w.start_turn(&chat, "second").await?;
    w.service.store().attach_to_turn(&[file.id], two.id).await?;
    write(&repo.primary, "a.txt", "changed by the second turn")?;
    w.finish_with_end(&two).await?;
    let store = w.service.store();
    let edit = async |restore: serde_json::Value| -> anyhow::Result<EditFromResult> {
        let params = params(json!({"chatId": chat.id, "turnId": two.id,
            "stash": {"text": "half typed", "items": []}, "restore": restore}))?;
        Ok(w.module.call("chat.editFrom", params).await?)
    };

    // A primary checkout not agreed to: nothing is restored, hidden or stashed.
    let refused = edit(json!({})).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(store.list_chat_turns(chat.id).await?.len(), 2);
    assert!(store.list_composer_stashes().await?.is_empty());
    assert_eq!(
        read(&repo.primary, "a.txt").as_deref(),
        Some("changed by the second turn")
    );

    let done = edit(json!({"primaryCheckouts": true})).await?;
    assert!(done.applied);
    assert_eq!(read(&repo.primary, "a.txt").as_deref(), Some("apex one"));
    let shown = store.list_chat_turns(chat.id).await?;
    let kinds: Vec<_> = shown.iter().map(|turn| turn.kind).collect();
    assert_eq!(kinds, [ChatTurnKind::Prompt, ChatTurnKind::RewindMarker]);
    assert_eq!(done.draft.text, "second");
    let copy = done.draft.items[0]
        .attachment
        .clone()
        .context("no attachment")?;
    assert_ne!(copy.id, file.id);
    assert_eq!(copy.file_name, "note.txt");
    assert!(done.stash_id.is_some());
    assert_eq!(store.list_composer_stashes().await?.len(), 1);
    Ok(())
}
