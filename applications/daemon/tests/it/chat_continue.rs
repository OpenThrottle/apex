//! Continue on another machine (plan 01a2a1cb, R13): two real `otd`s, one linked to the other
//! the way Settings › Machines does it, and a thread moved from the first to the second.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::common::{self, Daemon, Timing};
use ot_client::domain::{
    ChatId, CheckoutId, CheckoutKind, DevicePreset, NewCheckout, NewRepository, TurnStatus,
};
use ot_client::{Client, ContinuationDirection, LinkState, OtApiClient, TurnSettings};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

const REMOTE: &str = "https://github.com/acme/app.git";

/// Run git in `dir`; its stdout.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// `otd` whose agent CLI blocks, so a turn sent to it stays running until it is cancelled.
async fn start(dir: &Path) -> anyhow::Result<Daemon> {
    let fake = dir.join("fake-claude");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\n{}exec sleep 60\n", common::FAKE_CLI_PROBE),
    )?;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))?;
    Daemon::start_with_env(dir, FAST, &[], &[("OT_CLAUDE_BIN", fake.as_path())]).await
}

/// Link `from` to `to` as `name`, with Standard access: it may send and read, not administer.
pub(crate) async fn link(from: &Daemon, to: &Daemon, name: &str) -> anyhow::Result<()> {
    let here = from.unix().await?;
    let pending = here
        .machines_request_link(to.tcp.to_string(), Some(name.to_owned()))
        .await?;
    to.unix()
        .await?
        .pairing_approve(pending.code.clone(), Some(DevicePreset::Standard.scopes()))
        .await?;
    for _ in 0..100 {
        let all = here.machines_pending().await?;
        match all.iter().find(|p| p.id == pending.id).map(|p| &p.state) {
            Some(LinkState::Linked { .. }) => return Ok(()),
            Some(LinkState::Failed { message }) => anyhow::bail!("link failed: {message}"),
            _ => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    anyhow::bail!("the link was not made in time")
}

pub(crate) async fn register(
    client: &Client,
    name: &str,
    remote: Option<&str>,
    path: &Path,
    kind: CheckoutKind,
) -> anyhow::Result<CheckoutId> {
    let repository = client
        .repository_register(NewRepository {
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            ..NewRepository::default()
        })
        .await?;
    Ok(client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id)
}

pub(crate) fn on(target: CheckoutId) -> Option<TurnSettings> {
    Some(TurnSettings {
        targets: Some(vec![target]),
        ..TurnSettings::default()
    })
}

/// Wait until none of the chat's turns is queued or running.
pub(crate) async fn wait_idle(client: &Client, chat: ChatId) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        if !turns.is_empty()
            && turns
                .iter()
                .all(|t| !matches!(t.turn.status, TurnStatus::Queued | TurnStatus::Running))
        {
            return Ok(());
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the chat never went idle"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_running(client: &Client, chat: ChatId) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + common::PATIENCE;
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        if turns.iter().any(|t| t.turn.status == TurnStatus::Running) {
            return Ok(());
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "the turn never ran");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A repository on A, its clone on B (both with the same remote), and a worktree of A's with two
/// commits, a staged edit, an unstaged edit, an untracked text and binary file and an ignored one.
struct Repos {
    primary_a: PathBuf,
    primary_b: PathBuf,
    worktree: PathBuf,
}

fn repos(a: &Path, b: &Path) -> Repos {
    let primary_a = a.join("work").join("app");
    std::fs::create_dir_all(&primary_a).expect("mkdir");
    git(&primary_a, &["init", "-q", "-b", "main"]);
    std::fs::write(primary_a.join(".gitignore"), "target/\n").expect("write");
    std::fs::write(primary_a.join("a.txt"), "one\ntwo\n").expect("write");
    std::fs::create_dir_all(primary_a.join("left-out")).expect("mkdir");
    std::fs::write(primary_a.join("left-out/d.txt"), "kept\n").expect("write");
    git(&primary_a, &["add", "."]);
    git(&primary_a, &["commit", "-q", "-m", "base"]);
    git(&primary_a, &["remote", "add", "origin", REMOTE]);
    git(
        &primary_a,
        &["update-ref", "refs/remotes/origin/main", "main"],
    );
    git(
        &primary_a,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    let primary_b = b.join("work").join("app");
    std::fs::create_dir_all(primary_b.parent().expect("parent")).expect("mkdir");
    git(
        b,
        &[
            "clone",
            "-q",
            &primary_a.to_string_lossy(),
            &primary_b.to_string_lossy(),
        ],
    );
    git(&primary_b, &["remote", "set-url", "origin", REMOTE]);

    let worktree = a.join("wt");
    git(
        &primary_a,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            &worktree.to_string_lossy(),
            "main",
        ],
    );
    // A sparse one: what it leaves out is not a deletion to carry.
    git(
        &worktree,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/left-out/"],
    );
    assert!(!worktree.join("left-out").exists());
    std::fs::write(worktree.join("b.txt"), "second file\n").expect("write");
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "add b"]);
    std::fs::write(worktree.join("a.txt"), "one\ntwo\nthree\n").expect("write");
    git(&worktree, &["commit", "-q", "-am", "extend a"]);
    // Uncommitted: staged, unstaged, untracked, binary and ignored.
    std::fs::write(worktree.join("c.txt"), "staged\n").expect("write");
    git(&worktree, &["add", "c.txt"]);
    std::fs::write(worktree.join("a.txt"), "one\ntwo\nthree\nfour\n").expect("write");
    std::fs::write(worktree.join("new.txt"), "untracked\n").expect("write");
    let binary: Vec<u8> = (0..=255u8).cycle().take(4096).collect();
    std::fs::write(worktree.join("bin.dat"), binary).expect("write");
    std::fs::create_dir_all(worktree.join("target")).expect("mkdir");
    std::fs::write(worktree.join("target").join("junk"), "ignored\n").expect("write");
    Repos {
        primary_a,
        primary_b,
        worktree,
    }
}

/// The working tree against `base`, binary patch and all, with everything staged first so the
/// untracked files count.
fn full_diff(dir: &Path, base: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["diff", "--cached", "--binary", "--full-index", base])
}

#[tokio::test]
async fn a_thread_with_commits_and_uncommitted_edits_continues_on_another_machine()
-> anyhow::Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let r = repos(dir_a.path(), dir_b.path());
    let a = start(dir_a.path()).await?;
    let b = start(dir_b.path()).await?;
    let (ca, cb) = (a.unix().await?, b.unix().await?);
    register(
        &ca,
        "app",
        Some(REMOTE),
        &r.primary_a,
        CheckoutKind::Primary,
    )
    .await?;
    let wt = register(
        &ca,
        "app",
        Some(REMOTE),
        &r.worktree,
        CheckoutKind::Worktree,
    )
    .await?;
    link(&a, &b, "studio").await?;

    let sent = ca
        .chat_send(None, "make the change".to_owned(), None, on(wt), None)
        .await?;
    let chat = sent.chat.id;
    wait_running(&ca, chat).await?;

    // A running thread cannot be moved.
    let refused = ca.chat_continue_on(chat, "studio".to_owned()).await;
    let message = format!("{refused:?}");
    assert!(refused.is_err() && message.contains("running"), "{message}");

    ca.chat_cancel(chat).await?;
    wait_idle(&ca, chat).await?;

    // The other machine has no checkout of the repository yet: refused, and this thread is as it
    // was, writable.
    let refused = ca.chat_continue_on(chat, "studio".to_owned()).await;
    let message = format!("{refused:?}");
    assert!(
        refused.is_err() && message.contains("clone it here first"),
        "{message}"
    );
    assert!(ca.chat_continuation(chat).await?.is_none());
    let before = ca.chat_turns(chat, None, None).await?.turns.len();

    // The picker's check says the same before anything is sent: it answers, and lacks the repo.
    let targets = ca.chat_continue_targets(chat).await?;
    assert_eq!(targets.len(), 1, "{targets:?}");
    assert_eq!(targets[0].machine, "studio");
    assert!(targets[0].reachable && targets[0].environment.is_some());
    assert!(
        targets[0]
            .blocker
            .as_deref()
            .is_some_and(|why| why.contains("clone it there first")),
        "{targets:?}"
    );

    register(
        &cb,
        "app",
        Some(REMOTE),
        &r.primary_b,
        CheckoutKind::Primary,
    )
    .await?;
    let targets = ca.chat_continue_targets(chat).await?;
    assert_eq!(targets[0].blocker, None, "{targets:?}");
    let result = ca.chat_continue_on(chat, "studio".to_owned()).await?;
    assert!(result.link.contains("?machine=studio"), "{}", result.link);

    // The source is read-only and points at the new thread.
    let marker = ca.chat_continuation(chat).await?.expect("marked");
    assert_eq!(marker.direction, ContinuationDirection::To);
    assert_eq!(marker.other_chat_id, result.new_chat_id);
    let sent = ca
        .chat_send(Some(chat), "more".to_owned(), None, None, None)
        .await;
    assert!(
        sent.is_err() && format!("{sent:?}").contains("continued on"),
        "{sent:?}"
    );
    assert_eq!(ca.chat_turns(chat, None, None).await?.turns.len(), before);

    // The new thread has the same history and says where it came from.
    let moved = cb
        .chat_get(result.new_chat_id)
        .await?
        .expect("on the target")
        .chat;
    assert_eq!(moved.title, "make the change");
    let from = cb.chat_continuation(moved.id).await?.expect("from");
    assert_eq!(from.direction, ContinuationDirection::From);
    let source_turns = ca.chat_turns(chat, None, None).await?.turns;
    let moved_turns = cb.chat_turns(moved.id, None, None).await?.turns;
    let prompts = |turns: &[ot_client::ChatTurnEvents]| -> Vec<(i64, String)> {
        turns
            .iter()
            .map(|t| (t.turn.seq, t.turn.prompt.clone()))
            .collect()
    };
    assert_eq!(prompts(&source_turns), prompts(&moved_turns));
    assert_eq!(
        source_turns.iter().map(|t| t.events.len()).sum::<usize>(),
        moved_turns.iter().map(|t| t.events.len()).sum::<usize>()
    );

    // Its worktree is on the same branch, with the same commits and the same changes.
    let checkout = cb
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| moved.targets.contains(&c.id))
        .expect("a checkout");
    assert_eq!(checkout.kind, CheckoutKind::Worktree);
    let there = PathBuf::from(&checkout.path);
    assert_eq!(
        git(&there, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "feature"
    );
    assert_eq!(
        git(&there, &["log", "--format=%s", "main..HEAD"]),
        git(&r.worktree, &["log", "--format=%s", "main..HEAD"])
    );
    assert_eq!(
        git(&there, &["log", "--format=%s", "main..HEAD"])
            .lines()
            .count(),
        2
    );
    assert!(
        !there.join("target").join("junk").exists(),
        "ignored files stay"
    );
    assert_eq!(
        std::fs::read(there.join("bin.dat"))?,
        std::fs::read(r.worktree.join("bin.dat"))?
    );
    let want = full_diff(&r.worktree, "main");
    assert!(want.contains("new.txt") && want.contains("bin.dat") && want.contains("c.txt"));
    assert!(!want.contains("left-out"), "{want}");
    assert!(there.join("left-out/d.txt").is_file());
    assert_eq!(full_diff(&there, "main"), want);
    Ok(())
}

#[tokio::test]
async fn a_thread_that_belongs_to_no_project_moves_with_its_folder() -> anyhow::Result<()> {
    let dir_a = tempfile::tempdir()?;
    let dir_b = tempfile::tempdir()?;
    let a = start(dir_a.path()).await?;
    let b = start(dir_b.path()).await?;
    let (ca, cb) = (a.unix().await?, b.unix().await?);
    link(&a, &b, "studio").await?;

    let folder = dir_a.path().join("scratch");
    std::fs::create_dir_all(folder.join("sub"))?;
    std::fs::write(folder.join("sub").join("x.txt"), "notes\n")?;
    std::fs::write(folder.join("top.txt"), "top\n")?;
    let target = register(&ca, "scratch", None, &folder, CheckoutKind::Primary).await?;
    let chat = ca
        .chat_send(None, "write notes".to_owned(), None, on(target), None)
        .await?
        .chat
        .id;
    wait_running(&ca, chat).await?;
    ca.chat_cancel(chat).await?;
    wait_idle(&ca, chat).await?;

    let result = ca.chat_continue_on(chat, "studio".to_owned()).await?;
    let moved = cb.chat_get(result.new_chat_id).await?.expect("moved").chat;
    let checkout = cb
        .checkout_list(None)
        .await?
        .into_iter()
        .find(|c| moved.targets.contains(&c.id))
        .expect("a checkout");
    let there = PathBuf::from(&checkout.path);
    assert_eq!(
        std::fs::read_to_string(there.join("sub").join("x.txt"))?,
        "notes\n"
    );
    assert_eq!(std::fs::read_to_string(there.join("top.txt"))?, "top\n");
    assert!(ca.chat_continuation(chat).await?.is_some());

    // A folder over 500 MB is refused with its size, and the thread is left as it was.
    let big = dir_a.path().join("big");
    std::fs::create_dir_all(&big)?;
    std::fs::File::create(big.join("blob"))?.set_len(501_000_000)?;
    let target = register(&ca, "big", None, &big, CheckoutKind::Primary).await?;
    let chat = ca
        .chat_send(None, "huge".to_owned(), None, on(target), None)
        .await?
        .chat
        .id;
    wait_running(&ca, chat).await?;
    ca.chat_cancel(chat).await?;
    wait_idle(&ca, chat).await?;
    let refused = ca.chat_continue_on(chat, "studio".to_owned()).await;
    let message = format!("{refused:?}");
    assert!(
        refused.is_err() && message.contains("501 MB") && message.contains("500 MB"),
        "{message}"
    );
    assert!(ca.chat_continuation(chat).await?.is_none());
    Ok(())
}
