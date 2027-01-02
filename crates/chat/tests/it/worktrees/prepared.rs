//! Worktrees prepared while a message is typed (OT plan 01a2bf4f, decision 13).

use ot_chat::prepared::PreparedWorktrees;
use ot_git::custom_worktree::command_hash;
use ot_git::loop_config::list_hash;
use ot_store::domain::{PreparedWorktreeId, WorktreeCommandKind, WorktreeRepository};

use super::*;

const LONG: Duration = Duration::from_secs(300);

fn prepared(w: &World, keep: Duration) -> PreparedWorktrees {
    PreparedWorktrees::keeping(w.store.clone(), &w.git, w.root.clone(), w.defaults(), keep)
}

async fn switch(w: &World, repository: RepositoryId, on: bool) -> anyhow::Result<()> {
    set(
        w,
        repository,
        WorktreeSettingsPatch {
            prepare_while_typing: Patch::Set(on),
            ..WorktreeSettingsPatch::default()
        },
    )
    .await
}

async fn set(
    w: &World,
    repository: RepositoryId,
    patch: WorktreeSettingsPatch,
) -> anyhow::Result<()> {
    w.store
        .set_worktree_settings(SettingsScope::Repository(repository), patch)
        .await?;
    Ok(())
}

fn wanted(repository: RepositoryId, base: Option<&str>) -> WorktreeRepository {
    WorktreeRepository {
        repository_id: repository,
        base: base.map(str::to_owned),
    }
}

async fn until(
    what: &str,
    mut done: impl AsyncFnMut() -> anyhow::Result<bool>,
) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done().await? {
        ensure!(Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// The prepared worktrees of `primary`: their folders and branches.
fn on_disk(primary: &Path) -> anyhow::Result<(Vec<PathBuf>, Vec<String>)> {
    let folders = git(primary, &["worktree", "list", "--porcelain"])?
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter(|path| path.contains("/.prepared/"))
        .map(PathBuf::from)
        .collect();
    let branches = branches(primary)?
        .into_iter()
        .filter(|branch| branch.starts_with("ot-prepared/"))
        .collect();
    Ok((folders, branches))
}

/// Prepare one and wait until its files are there.
async fn ready(
    all: &PreparedWorktrees,
    primary: &Path,
    draft: &str,
    repositories: Vec<WorktreeRepository>,
) -> anyhow::Result<PreparedWorktreeId> {
    let token = all
        .prepare(draft, repositories)
        .await?
        .context("nothing is prepared")?;
    until("prepared", async || {
        let (folders, _) = on_disk(primary)?;
        Ok(folders.iter().any(|folder| {
            folder.to_string_lossy().contains(&token.to_string())
                && git(folder, &["status", "--porcelain"]).is_ok_and(|s| s.is_empty())
                && git(folder, &["rev-parse", "HEAD"]).is_ok()
        }))
    })
    .await?;
    // The state is set a moment after git is done.
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(token)
}

async fn gone(w: &World, primary: &Path) -> anyhow::Result<()> {
    until("deleted", async || {
        let (folders, branches) = on_disk(primary)?;
        Ok(folders.is_empty()
            && branches.is_empty()
            && !w.root.join(".prepared").exists()
            && w.store.prepared_worktrees().await?.is_empty())
    })
    .await
}

fn log(w: &World) -> anyhow::Result<Vec<String>> {
    let log = ot_platform::files::canonicalize(w.dir.path())?.join("log");
    Ok(std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect())
}

/// Make the turn's worktrees as the runner does, from what `token` stands for.
async fn send(
    w: &World,
    all: &PreparedWorktrees,
    token: PreparedWorktreeId,
    request: &WorktreeRequest,
) -> anyhow::Result<ot_chat::worktrees::ThreadWorktrees> {
    let turn = w.chat_turn(request).await?;
    let taken = all.take(token);
    let made = ot_chat::worktrees::create_turn_worktrees_from(
        &w.store,
        &w.git,
        &w.root,
        &w.defaults(),
        turn.id,
        request,
        &taken,
        &CancellationToken::new(),
    )
    .await;
    all.finish(taken);
    Ok(made?)
}

/// What tells a worktree's folder from another at the same path: a rename keeps it, a new checkout
/// has another. Its inode, or on Windows when it was made.
fn identity(path: &Path) -> anyhow::Result<u128> {
    let meta = std::fs::metadata(path)?;
    #[cfg(unix)]
    {
        Ok(std::os::unix::fs::MetadataExt::ino(&meta).into())
    }
    #[cfg(not(unix))]
    {
        let made = meta.created()?.duration_since(std::time::UNIX_EPOCH)?;
        Ok(made.as_nanos())
    }
}

#[tokio::test]
async fn a_turn_takes_over_the_prepared_worktree_and_only_then_runs_hooks_and_setup()
-> anyhow::Result<()> {
    let w = World::new(true).await?;
    let log_file = ot_platform::files::canonicalize(w.dir.path())?.join("log");
    let log_file = log_file.to_str().context("path")?;
    let setup = format!("echo \"setup $(git branch --show-current)\" >> '{log_file}'");
    std::fs::create_dir_all(w.primary.join(".openthrottle"))?;
    std::fs::write(
        w.primary.join(".openthrottle/worktree.json"),
        serde_json::json!({ "setup": { "commands": [setup] } }).to_string(),
    )?;
    git(&w.primary, &["add", "-A"])?;
    git(&w.primary, &["commit", "-q", "-m", "setup"])?;
    git(&w.primary, &["push", "-q", "origin", "main"])?;
    w.store
        .approve_worktree_command(
            w.repository,
            WorktreeCommandKind::WorktreeSetup,
            &list_hash(std::slice::from_ref(&setup)),
            &setup,
        )
        .await?;
    for hook in ["post-checkout", "reference-transaction"] {
        let path = w.primary.join(".git/hooks").join(hook);
        std::fs::create_dir_all(w.primary.join(".git/hooks"))?;
        std::fs::write(&path, format!("#!/bin/sh\necho {hook} >> '{log_file}'\n"))?;
        ot_platform::files::set_mode(&path, 0o755)?;
    }
    switch(&w, w.repository, true).await?;

    let all = prepared(&w, LONG);
    let token = ready(&all, &w.primary, "draft", vec![wanted(w.repository, None)]).await?;
    assert_eq!(
        log(&w)?,
        Vec::<String>::new(),
        "nothing of the repository's ran"
    );
    let (folders, _) = on_disk(&w.primary)?;
    let before = identity(&folders[0])?;
    assert_eq!(w.store.list_checkouts(Some(w.repository)).await?.len(), 1);
    // The same message again is the same worktree.
    assert_eq!(
        all.prepare("draft", vec![wanted(w.repository, None)])
            .await?,
        Some(token)
    );

    // Through the runner, with a taken name: the branch is numbered as it always is.
    git(&w.primary, &["branch", "chat/typed"])?;
    let request = WorktreeRequest {
        prepared: Some(token),
        ..set_request(w.repository, &[], "chat/typed")
    };
    let turn = w.chat_turn(&request).await?;
    let probe = Arc::new(Probe::default());
    let jobs = Jobs::new(w.store.pool().clone(), Duration::from_secs(30));
    let runner = ChatRunner::new(
        w.store.clone(),
        Drivers::default().with("claude", probe.clone()),
        ChatConfig {
            cancel_poll: Duration::from_millis(20),
            worktrees_root: w.root.clone(),
            worktree_defaults: w.defaults(),
            prepared: Some(all.clone()),
            ..ChatConfig::default()
        },
    );
    let worker = Worker::new(
        jobs,
        Arc::new(runner),
        WorkerConfig {
            idle_poll: Duration::from_millis(20),
            retry_after: Duration::from_millis(50),
        },
    );
    let (shutdown, rx) = watch::channel(false);
    let handle = tokio::spawn(worker.run(rx));
    until("settled", async || {
        let now = w.store.get_chat_turn(turn.id).await?.context("turn")?;
        Ok(now.status.is_settled())
    })
    .await?;
    shutdown.send(true)?;
    handle.await?;

    let turn = w.store.get_chat_turn(turn.id).await?.context("turn")?;
    let checkout = w
        .store
        .get_checkout(turn.targets[0])
        .await?
        .context("checkout")?;
    let path = PathBuf::from(&checkout.path);
    assert_eq!(checkout.branch.as_deref(), Some("chat/typed-2"));
    assert!(checkout.managed);
    assert_eq!(path, w.root.join("apex-chat-typed-2"));
    assert_eq!(identity(&path)?, before, "it is the prepared one, moved");
    assert_eq!(git(&path, &["branch", "--show-current"])?, "chat/typed-2");
    assert_eq!(git(&path, &["status", "--porcelain"])?, "");
    assert_eq!(
        git(&path, &["rev-parse", "--abbrev-ref", "@{upstream}"])?,
        "origin/main",
        "it tracks what any new worktree does"
    );
    let ran: Vec<String> = log(&w)?
        .into_iter()
        .filter(|line| line != "reference-transaction")
        .collect();
    assert_eq!(ran, ["post-checkout", "setup chat/typed-2"]);
    gone(&w, &w.primary).await
}

#[tokio::test]
async fn an_unsent_one_is_deleted_when_its_time_is_up() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    switch(&w, w.repository, true).await?;
    let all = prepared(&w, Duration::from_millis(1500));
    let token = ready(&all, &w.primary, "draft", vec![wanted(w.repository, None)]).await?;
    gone(&w, &w.primary).await?;
    // Sent too late: made as usual.
    let made = send(
        &w,
        &all,
        token,
        &set_request(w.repository, &[], "chat/late"),
    )
    .await?;
    assert_eq!(made.branch, "chat/late");
    Ok(())
}

#[tokio::test]
async fn a_restart_deletes_what_was_left_behind_and_nothing_else() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    switch(&w, w.repository, true).await?;
    let all = prepared(&w, LONG);
    let repositories = || vec![wanted(w.repository, None)];
    let sent = ready(&all, &w.primary, "sent", repositories()).await?;
    let made = send(&w, &all, sent, &set_request(w.repository, &[], "chat/sent")).await?;
    ready(&all, &w.primary, "unsent", repositories()).await?;
    // One whose `git worktree add` was killed: locked, and no more than half there.
    let cut = w.root.join(".prepared/cut/apex");
    git(
        &w.primary,
        &[
            "worktree",
            "add",
            "-q",
            "--lock",
            "-b",
            "ot-prepared/cut",
            cut.to_str().context("path")?,
        ],
    )?;
    std::fs::remove_file(cut.join(".git"))?;
    w.store
        .add_prepared_worktree(&ot_store::PreparedWorktreeRow {
            path: cut.to_string_lossy().into_owned(),
            primary_path: w.primary.to_string_lossy().into_owned(),
            branch: "ot-prepared/cut".to_owned(),
        })
        .await?;

    prepared(&w, LONG).clear_leftovers().await?;
    gone(&w, &w.primary).await?;
    let kept = Path::new(&made.checkouts[0].path);
    assert_eq!(git(kept, &["branch", "--show-current"])?, "chat/sent");
    Ok(())
}

#[tokio::test]
async fn another_base_or_changed_settings_give_a_worktree_of_the_new_choice() -> anyhow::Result<()>
{
    let w = World::new(false).await?;
    switch(&w, w.repository, true).await?;
    git(&w.primary, &["switch", "-q", "-c", "next"])?;
    commit(&w.primary, "next.txt", "next")?;
    git(&w.primary, &["switch", "-q", "main"])?;
    let all = prepared(&w, LONG);
    let main = ready(&all, &w.primary, "draft", vec![wanted(w.repository, None)]).await?;
    let next = ready(
        &all,
        &w.primary,
        "draft",
        vec![wanted(w.repository, Some("next"))],
    )
    .await?;
    assert_ne!(main, next);
    until("the first is deleted", async || {
        Ok(on_disk(&w.primary)?.0.len() == 1)
    })
    .await?;
    let mut request = set_request(w.repository, &[], "chat/next");
    request.base = Some("next".to_owned());
    let made = send(&w, &all, next, &request).await?;
    let path = PathBuf::from(&made.checkouts[0].path);
    assert!(path.join("next.txt").is_file());
    gone(&w, &w.primary).await?;

    // The request asks for something else than what the token stands for.
    let token = ready(&all, &w.primary, "other", vec![wanted(w.repository, None)]).await?;
    request.branch = "chat/again".to_owned();
    let made = send(&w, &all, token, &request).await?;
    assert!(
        Path::new(&made.checkouts[0].path)
            .join("next.txt")
            .is_file()
    );
    gone(&w, &w.primary).await?;

    // The base has a new commit since.
    let token = ready(&all, &w.primary, "moved", vec![wanted(w.repository, None)]).await?;
    commit(&w.primary, "later.txt", "later")?;
    let request = set_request(w.repository, &[], "chat/moved");
    let made = send(&w, &all, token, &request).await?;
    assert!(
        Path::new(&made.checkouts[0].path)
            .join("later.txt")
            .is_file()
    );
    gone(&w, &w.primary).await
}

#[tokio::test]
async fn nothing_is_prepared_with_the_switch_off_or_a_create_command_or_filter()
-> anyhow::Result<()> {
    let w = World::new(false).await?;
    let all = prepared(&w, LONG);
    let one = || vec![wanted(w.repository, None)];
    assert_eq!(all.prepare("draft", one()).await?, None, "off by default");
    assert_eq!(on_disk(&w.primary)?, (Vec::new(), Vec::new()));

    // Switched off after one was prepared: the next request deletes it.
    switch(&w, w.repository, true).await?;
    ready(&all, &w.primary, "draft", one()).await?;
    switch(&w, w.repository, false).await?;
    assert_eq!(all.prepare("draft", one()).await?, None);
    gone(&w, &w.primary).await?;

    switch(&w, w.repository, true).await?;
    let nothing = async |draft: &str| {
        all.prepare(draft, one()).await?;
        until("refused", async || {
            Ok(all.prepare(draft, one()).await?.is_none())
        })
        .await?;
        assert_eq!(on_disk(&w.primary)?, (Vec::new(), Vec::new()));
        anyhow::Ok(())
    };
    git(&w.primary, &["config", "filter.x.smudge", "touch ran; cat"])?;
    nothing("filter").await?;
    git(&w.primary, &["config", "--unset", "filter.x.smudge"])?;

    let create = "git worktree add -b \"$OT_BRANCH\" \"$OT_WORKTREE\"";
    std::fs::create_dir_all(w.primary.join(".openthrottle"))?;
    std::fs::write(
        w.primary.join(".openthrottle/worktree.json"),
        serde_json::json!({ "create": create }).to_string(),
    )?;
    w.store
        .approve_worktree_command(
            w.repository,
            WorktreeCommandKind::Create,
            &command_hash(create),
            create,
        )
        .await?;
    nothing("create").await
}

#[tokio::test]
async fn several_repositories_are_taken_over_together() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let (web, web_primary) = w.add_repo("web").await?;
    switch(&w, w.repository, true).await?;
    let all = prepared(&w, LONG);
    let both = || vec![wanted(w.repository, None), wanted(web, None)];
    assert_eq!(all.prepare("draft", both()).await?, None, "off for web");
    switch(&w, web, true).await?;
    let token = ready(&all, &web_primary, "draft", both()).await?;
    let before = [
        identity(&on_disk(&w.primary)?.0[0])?,
        identity(&on_disk(&web_primary)?.0[0])?,
    ];
    let request = set_request(w.repository, &[web], "chat/both");
    let made = send(&w, &all, token, &request).await?;
    let folder = made.thread_folder.context("thread folder")?;
    assert_eq!(folder, w.root.join("chat-both"));
    for (name, before) in ["apex", "web"].into_iter().zip(before) {
        assert_eq!(identity(&folder.join(name))?, before);
        let on = git(&folder.join(name), &["branch", "--show-current"])?;
        assert_eq!(on, "chat/both");
    }
    gone(&w, &w.primary).await?;
    gone(&w, &web_primary).await
}

/// `git worktree move` refuses a repository with submodules; taking over must not.
#[tokio::test]
async fn a_repository_with_a_submodule_is_taken_over() -> anyhow::Result<()> {
    let w = World::new(false).await?;
    let leaf = ot_platform::files::canonicalize(w.dir.path())?.join("leaf");
    std::fs::create_dir_all(&leaf)?;
    git(&leaf, &["init", "-q", "-b", "main"])?;
    commit(&leaf, "leaf.txt", "leaf")?;
    let leaf = leaf.to_str().context("path")?;
    let allow = "protocol.file.allow=always";
    git(
        &w.primary,
        &["-c", allow, "submodule", "add", "-q", leaf, "leaf"],
    )?;
    git(&w.primary, &["commit", "-q", "-m", "leaf"])?;
    switch(&w, w.repository, true).await?;
    let all = prepared(&w, LONG);
    let token = ready(&all, &w.primary, "draft", vec![wanted(w.repository, None)]).await?;
    let before = identity(&on_disk(&w.primary)?.0[0])?;
    let made = send(&w, &all, token, &set_request(w.repository, &[], "chat/sub")).await?;
    assert_eq!(identity(Path::new(&made.checkouts[0].path))?, before);
    gone(&w, &w.primary).await
}
