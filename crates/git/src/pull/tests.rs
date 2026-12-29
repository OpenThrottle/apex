use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::time::Instant;

use super::*;
use crate::testing::{bare, repo, sh, write};

struct Fixture {
    origin: tempfile::TempDir,
    /// A clone on `main` that is pulled.
    mine: tempfile::TempDir,
    /// Another clone, where upstream work comes from.
    theirs: tempfile::TempDir,
}

fn clone_of(origin: &Path) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    sh(
        dir.path(),
        &["clone", "-q", &origin.display().to_string(), "."],
    );
    sh(dir.path(), &["config", "user.name", "t"]);
    sh(dir.path(), &["config", "user.email", "t@example.com"]);
    sh(dir.path(), &["config", "commit.gpgsign", "false"]);
    dir
}

fn fixture() -> Fixture {
    let origin = bare();
    let seed = repo();
    let url = origin.path().display().to_string();
    sh(seed.path(), &["push", "-q", &url, "main"]);
    let (mine, theirs) = (clone_of(origin.path()), clone_of(origin.path()));
    Fixture {
        origin,
        mine,
        theirs,
    }
}

fn commit(dir: &Path, file: &str) {
    write(dir, file, file);
    sh(dir, &["add", "-f", "--", file]);
    sh(dir, &["commit", "-q", "-m", file]);
}

impl Fixture {
    fn publish(&self, files: &[&str]) {
        for file in files {
            commit(self.theirs.path(), file);
        }
        sh(self.theirs.path(), &["push", "-q", "origin", "main"]);
    }

    async fn pull(&self) -> Result<Pulled, PullError> {
        pull(self.mine.path()).await
    }

    /// Everything a skip must leave alone.
    fn state(&self) -> (String, String, String, String) {
        let dir = self.mine.path();
        (
            sh(dir, &["rev-parse", "HEAD"]),
            sh(dir, &["status", "--porcelain=v2", "--branch"])
                .lines()
                // How far the remote is ahead is the remote's news, not the checkout's.
                .filter(|line| !line.starts_with("# branch.ab"))
                .collect(),
            sh(dir, &["ls-files", "--stage"]),
            sh(dir, &["stash", "list"]),
        )
    }

    async fn skipped(&self) -> PullSkip {
        let before = self.state();
        let pulled = self.pull().await.expect("pull");
        assert_eq!(self.state(), before, "a skip changes nothing");
        assert_eq!(
            sh(self.mine.path(), &["for-each-ref", FETCHED_REF]),
            "",
            "the ref of the fetch is gone"
        );
        match pulled {
            Pulled::Skipped(skip) => skip,
            other => panic!("not skipped: {other:?}"),
        }
    }
}

async fn pull(dir: &Path) -> Result<Pulled, PullError> {
    pull_within(dir, Duration::from_secs(60)).await
}

async fn pull_within(dir: &Path, timeout: Duration) -> Result<Pulled, PullError> {
    let (git, cancel) = (Git::new("git"), CancellationToken::new());
    let upstream = match check_pull(&git, dir, "main", &cancel).await? {
        Ok(upstream) => upstream,
        Err(skip) => return Ok(Pulled::Skipped(skip)),
    };
    let fetched = fetch_for_pull(&git, dir, upstream, timeout, &cancel).await?;
    fast_forward(&git, dir, "main", &fetched, &cancel).await
}

#[tokio::test]
async fn a_clean_checkout_behind_its_upstream_is_fast_forwarded() {
    let f = fixture();
    assert_eq!(f.pull().await.expect("pull"), Pulled::UpToDate);
    f.publish(&["b", "c"]);
    assert_eq!(f.pull().await.expect("pull"), Pulled::Updated(2));
    let mine = f.mine.path();
    assert!(mine.join("c").exists());
    let theirs = sh(f.theirs.path(), &["rev-parse", "HEAD"]);
    assert_eq!(sh(mine, &["rev-parse", "HEAD"]), theirs);
    assert_eq!(sh(mine, &["rev-parse", "origin/main"]), theirs);
    assert_eq!(sh(mine, &["status", "--porcelain"]), "");
    assert_eq!(sh(mine, &["for-each-ref", FETCHED_REF]), "");
    assert_eq!(f.pull().await.expect("pull"), Pulled::UpToDate);
}

#[tokio::test]
async fn the_configured_upstream_is_followed_whatever_the_remote_is_called() {
    let f = fixture();
    let mine = f.mine.path();
    sh(mine, &["remote", "rename", "origin", "company"]);
    sh(mine, &["remote", "add", "origin", "/nowhere"]);
    f.publish(&["b"]);
    assert_eq!(f.pull().await.expect("pull"), Pulled::Updated(1));
}

#[tokio::test]
async fn work_in_the_checkout_skips_it() {
    let f = fixture();
    f.publish(&["b"]);
    let mine = f.mine.path();
    write(mine, "a", "edited\n");
    assert_eq!(f.skipped().await, PullSkip::LocalChanges);
    sh(mine, &["add", "a"]);
    assert_eq!(f.skipped().await, PullSkip::LocalChanges);
    sh(mine, &["reset", "-q", "--hard"]);
    write(mine, "new.txt", "new\n");
    // Whatever the user's `git status` is set to show.
    sh(mine, &["config", "status.showUntrackedFiles", "no"]);
    assert_eq!(f.skipped().await, PullSkip::UntrackedFiles);
    assert!(mine.join("new.txt").exists());
    std::fs::remove_file(mine.join("new.txt")).expect("remove");
    commit(mine, "local");
    assert_eq!(f.skipped().await, PullSkip::LocalCommits(1));
    assert_eq!(
        f.skipped().await.to_string(),
        "1 local commit",
        "asked again it says the same"
    );
}

#[tokio::test]
async fn a_checkout_off_its_default_branch_is_skipped() {
    let f = fixture();
    f.publish(&["b"]);
    let mine = f.mine.path();
    sh(mine, &["checkout", "-q", "-b", "side"]);
    assert_eq!(f.skipped().await.to_string(), "on side, not main");
    sh(mine, &["checkout", "-q", "--detach"]);
    assert_eq!(f.skipped().await, PullSkip::Detached);
    sh(mine, &["checkout", "-q", "main"]);
    sh(mine, &["branch", "-q", "--unset-upstream"]);
    assert_eq!(f.skipped().await, PullSkip::NoUpstream("main".to_owned()));
    assert_eq!(pull(f.origin.path()).await.expect("pull"), {
        Pulled::Skipped(PullSkip::Bare)
    });
}

#[tokio::test]
async fn an_operation_in_progress_is_left_alone() {
    let f = fixture();
    f.publish(&["b"]);
    let mine = f.mine.path();
    sh(mine, &["bisect", "start"]);
    assert_eq!(f.skipped().await, PullSkip::InProgress("bisect"));
    sh(mine, &["bisect", "reset"]);

    sh(mine, &["checkout", "-q", "-b", "side"]);
    write(mine, "a", "side\n");
    sh(mine, &["commit", "-qam", "side"]);
    sh(mine, &["checkout", "-q", "main"]);
    write(mine, "a", "main\n");
    sh(mine, &["commit", "-qam", "main"]);
    let conflicted = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(mine)
            .args(args)
            .output()
            .expect("git runs");
        assert!(!out.status.success(), "{args:?} conflicts");
    };
    conflicted(&["merge", "side"]);
    assert_eq!(f.skipped().await, PullSkip::InProgress("merge"));
    sh(mine, &["merge", "--abort"]);
    conflicted(&["rebase", "side"]);
    assert_eq!(f.skipped().await, PullSkip::InProgress("rebase"));
}

/// Work that appears while the fetch runs is seen by the second look.
#[tokio::test]
async fn the_checkout_is_looked_at_again_before_the_merge() {
    let f = fixture();
    f.publish(&["b"]);
    let (git, cancel, mine) = (Git::new("git"), CancellationToken::new(), f.mine.path());
    let upstream = check_pull(&git, mine, "main", &cancel)
        .await
        .expect("check")
        .expect("may be pulled");
    let fetched = fetch_for_pull(&git, mine, upstream, Duration::from_secs(60), &cancel)
        .await
        .expect("fetch");
    write(mine, "a", "typed meanwhile\n");
    let before = f.state();
    let pulled = fast_forward(&git, mine, "main", &fetched, &cancel)
        .await
        .expect("pull");
    assert_eq!(pulled, Pulled::Skipped(PullSkip::LocalChanges));
    assert_eq!(f.state(), before);
}

/// A fetch the user or a loop made meanwhile is newer than ours: it is merged, never rewound.
#[tokio::test]
async fn a_fetch_made_meanwhile_is_not_rewound() {
    let f = fixture();
    f.publish(&["b"]);
    let (git, cancel, mine) = (Git::new("git"), CancellationToken::new(), f.mine.path());
    let upstream = check_pull(&git, mine, "main", &cancel)
        .await
        .expect("check")
        .expect("may be pulled");
    let fetched = fetch_for_pull(&git, mine, upstream, Duration::from_secs(60), &cancel)
        .await
        .expect("fetch");
    f.publish(&["c"]);
    sh(mine, &["fetch", "-q"]);
    let pulled = fast_forward(&git, mine, "main", &fetched, &cancel)
        .await
        .expect("pull");
    assert_eq!(pulled, Pulled::Updated(2));
}

#[tokio::test]
async fn an_ignored_file_in_the_way_is_not_replaced() {
    let f = fixture();
    let mine = f.mine.path();
    write(mine, ".git/info/exclude", "secret\n");
    write(mine, "secret", "mine\n");
    f.publish(&["secret"]);
    let head = sh(mine, &["rev-parse", "HEAD"]);
    let refused = f.pull().await.expect_err("the file is in the way");
    assert!(matches!(refused, PullError::Refused(_)), "{refused}");
    assert_eq!(sh(mine, &["rev-parse", "HEAD"]), head);
    let kept = std::fs::read_to_string(mine.join("secret")).expect("read");
    assert_eq!(kept, "mine\n");
}

#[cfg(unix)]
#[tokio::test]
async fn the_users_hook_runs_and_may_leave_something_running() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = fixture();
    let mine = f.mine.path();
    let hook = mine.join(".git/hooks/post-merge");
    write(
        mine,
        ".git/hooks/post-merge",
        "#!/bin/sh\nsleep 20 &\necho ran > .git/hook-ran\n",
    );
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    f.publish(&["b"]);
    let started = Instant::now();
    assert_eq!(f.pull().await.expect("pull"), Pulled::Updated(1));
    assert!(mine.join(".git/hook-ran").exists());
    assert!(started.elapsed() < Duration::from_secs(15));
}

/// A server that answers every request with `answer`, or never when it is `None`.
fn server(answer: Option<&'static str>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("http://{}/repo.git", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            if let Some(answer) = answer {
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(answer.as_bytes());
            } else {
                held.push(stream);
            }
        }
    });
    url
}

#[cfg(unix)]
#[tokio::test]
async fn a_remote_that_wants_a_login_fails_and_opens_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = fixture();
    let mine = f.mine.path();
    let asked = mine.join(".git/asked");
    let askpass = mine.join(".git/askpass");
    write(
        mine,
        ".git/askpass",
        &format!("#!/bin/sh\ntouch '{}'\necho x\n", asked.display()),
    );
    std::fs::set_permissions(&askpass, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    sh(
        mine,
        &["config", "core.askPass", &askpass.display().to_string()],
    );
    sh(mine, &["config", "credential.helper", ""]);
    let url = server(Some(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n",
    ));
    sh(mine, &["remote", "set-url", "origin", &url]);
    let refused = f.pull().await.expect_err("no login").to_string();
    // Older gits get as far as the username question.
    assert!(
        refused.contains("unable to get password") || refused.contains("could not read Username"),
        "{refused}"
    );
    assert!(!asked.exists(), "the askpass program was started");
}

#[tokio::test]
async fn a_remote_that_never_answers_is_given_up_on() {
    let f = fixture();
    sh(
        f.mine.path(),
        &["remote", "set-url", "origin", &server(None)],
    );
    let started = Instant::now();
    let gave_up = pull_within(f.mine.path(), Duration::from_secs(2)).await;
    assert!(
        matches!(gave_up, Err(PullError::TimedOut(_))),
        "{gave_up:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(20));
}

#[test]
fn ssh_is_told_never_to_ask() {
    assert_eq!(
        with_batch_mode("ssh -i ~/.ssh/work").as_deref(),
        Some("ssh -i ~/.ssh/work -o BatchMode=yes")
    );
    assert_eq!(
        with_batch_mode("/usr/bin/ssh").as_deref(),
        Some("/usr/bin/ssh -o BatchMode=yes")
    );
    assert_eq!(with_batch_mode("/opt/wrapper --x"), None);
}
