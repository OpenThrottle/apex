//! The source of the installed version: a shallow clone shared by every triage, with a checkout of its
//! own in each folder, so that nothing an agent does there reaches the next one.

use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;

use ot_git::{Git, GitError};
use tokio_util::sync::CancellationToken;

/// Where `main` is kept in the clone.
const MAIN: &str = "refs/triage/main";

/// Which source a triage folder holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// The installed version's own tag.
    Version { tag: String },
    /// `main`, at `commit`, and why it is not the installed version. `stale` when it could not be
    /// brought up to date, so it is as old as the last triage.
    Main {
        why: String,
        commit: String,
        stale: bool,
    },
    /// None.
    Missing { why: String },
}

impl Source {
    /// What the report says about it.
    #[must_use]
    pub fn note(&self) -> String {
        match self {
            Self::Version { tag } => {
                format!("`source/` holds OpenThrottle's source at `{tag}`, the installed version.")
            }
            Self::Main { why, commit, stale } => {
                let mut note = format!(
                    "`source/` holds OpenThrottle's source at `main` (commit `{commit}`), not the \
                     installed version: {why}. The code may differ from what is running."
                );
                if *stale {
                    note.push_str(
                        " It could not be updated just now, so it is as old as the last triage.",
                    );
                }
                note
            }
            Self::Missing { why } => {
                format!("Missing: OpenThrottle's source could not be fetched ({why}).")
            }
        }
    }
}

/// What to fetch, and where to.
#[derive(Clone, Debug)]
pub struct SourceRequest<'a> {
    pub git: &'a Git,
    /// The repository to clone.
    pub url: &'a str,
    /// The installed version, without a `v`.
    pub version: &'a str,
    /// Whether it is a development build, which no tag was made for.
    pub dev: bool,
    /// The shared clone ([`crate::SOURCE_CLONE`]).
    pub clone: &'a Path,
    /// The folder to check the source out in. It must not exist.
    pub into: &'a Path,
    /// How long all of it may take.
    pub limit: Duration,
}

enum Fetch {
    Done,
    /// The repository has no such branch or tag.
    NoSuchRef,
    Failed(String),
}

impl SourceRequest<'_> {
    /// Check the source out. It never fails: what went wrong is in [`Source::Missing`].
    pub async fn fetch(&self) -> Source {
        let source = match tokio::time::timeout(self.limit, self.fetch_now()).await {
            Ok(source) => source,
            Err(_) => Source::Missing {
                why: format!("it took longer than {} s", self.limit.as_secs()),
            },
        };
        if matches!(source, Source::Missing { .. }) {
            // Half a checkout is worse than none.
            let _ = std::fs::remove_dir_all(self.into);
        }
        source
    }

    async fn fetch_now(&self) -> Source {
        let missing = |why: String| Source::Missing { why };
        if let Err(why) = self.make_clone().await {
            return missing(why);
        }
        let why = if self.dev {
            "this is a development build, which has no released version".to_owned()
        } else {
            let tag = format!("v{}", self.version);
            let name = format!("refs/tags/{tag}");
            // A released tag never moves, so one that is here is not fetched again.
            let fetched = match self.commit_of(&name).await {
                Some(_) => Fetch::Done,
                None => self.fetch_ref(&name, &name).await,
            };
            match fetched {
                Fetch::Done => {
                    return match self.check_out(&name).await {
                        Ok(()) => Source::Version { tag },
                        Err(why) => missing(why),
                    };
                }
                Fetch::NoSuchRef => format!("the repository has no tag `{tag}`"),
                Fetch::Failed(why) => return missing(why),
            }
        };
        let stale = match self.fetch_ref("refs/heads/main", MAIN).await {
            Fetch::Done => false,
            Fetch::NoSuchRef => return missing("the repository has no `main`".to_owned()),
            Fetch::Failed(why) => {
                if self.commit_of(MAIN).await.is_none() {
                    return missing(why);
                }
                true
            }
        };
        let commit = self.commit_of(MAIN).await.unwrap_or_default();
        match self.check_out(MAIN).await {
            Ok(()) => Source::Main { why, commit, stale },
            Err(why) => missing(why),
        }
    }

    async fn git(&self, args: &[&str]) -> Result<ot_git::GitOutput, GitError> {
        // English, as `fetch_ref` reads what git says; and no password prompt of any kind, as
        // nobody is there to answer it.
        // The clone is named outright for a user whose git refuses to find a bare one by itself.
        let env: [(&str, &OsStr); 4] = [
            ("GIT_DIR", self.clone.as_os_str()),
            ("LC_ALL", OsStr::new("C")),
            ("GIT_ASKPASS", OsStr::new("true")),
            ("GCM_INTERACTIVE", OsStr::new("never")),
        ];
        self.git
            .without_hooks()
            .output_env(self.clone, args, &env, &CancellationToken::new())
            .await
    }

    /// Make the shared clone, empty, unless it is there. One that git no longer takes for a
    /// repository is made again: the checkouts it has in other triages keep their files.
    async fn make_clone(&self) -> Result<(), String> {
        if self.clone.exists() {
            let whole = self.git(&["rev-parse", "--git-dir"]).await;
            if whole.map_err(|err| err.to_string())?.success {
                return Ok(());
            }
            std::fs::remove_dir_all(self.clone).map_err(|err| err.to_string())?;
        }
        std::fs::create_dir_all(self.clone).map_err(|err| err.to_string())?;
        let made = self.git(&["init", "--quiet", "--bare", "."]).await;
        let made = made.map_err(|err| err.to_string())?;
        made.success
            .then_some(())
            .ok_or_else(|| reason(&made.combined))
    }

    /// The commit `name` is at in the shared clone, shortened.
    async fn commit_of(&self, name: &str) -> Option<String> {
        let commit = format!("{name}^{{commit}}");
        let found = self
            .git(&["rev-parse", "--verify", "--quiet", "--short=12", &commit])
            .await
            .ok()?;
        let commit = found.stdout.trim();
        (found.success && !commit.is_empty()).then(|| commit.to_owned())
    }

    async fn fetch_ref(&self, from: &str, to: &str) -> Fetch {
        let refspec = format!("+{from}:{to}");
        let fetched = self
            .git(&[
                "fetch",
                "--quiet",
                "--depth",
                "1",
                "--no-tags",
                self.url,
                &refspec,
            ])
            .await;
        match fetched {
            Ok(out) if out.success => Fetch::Done,
            Ok(out) if out.combined.contains("couldn't find remote ref") => Fetch::NoSuchRef,
            Ok(out) => Fetch::Failed(reason(&out.combined)),
            Err(err) => Fetch::Failed(err.to_string()),
        }
    }

    async fn check_out(&self, name: &str) -> Result<(), String> {
        let into = self.into.to_string_lossy();
        // A folder that was deleted by hand must not hold its place.
        let _ = self.git(&["worktree", "prune"]).await;
        let added = self
            .git(&["worktree", "add", "--quiet", "--detach", &into, name])
            .await;
        let why = match added {
            Ok(out) if out.success => return Ok(()),
            Ok(out) => reason(&out.combined),
            Err(err) => err.to_string(),
        };
        // A damaged clone would fail every triage after this one: the next starts afresh.
        let _ = std::fs::remove_dir_all(self.clone);
        Err(why)
    }
}

/// Git's own reason: its first `fatal:` line, which the advice it adds comes after, or else the
/// last thing it said.
fn reason(output: &str) -> String {
    let lines = || output.lines().map(str::trim);
    lines()
        .find_map(|line| line.strip_prefix("fatal: "))
        .or_else(|| lines().rfind(|line| !line.is_empty()))
        .unwrap_or("git gave no reason")
        .trim_end_matches('.')
        .to_owned()
}

/// Have the shared clone forget the checkouts of triage folders that were deleted.
pub async fn forget_removed(git: &Git, clone: &Path) {
    if clone.join("HEAD").is_file() {
        let _ = git
            .output_env(
                clone,
                &["worktree", "prune"],
                &[("GIT_DIR", clone.as_os_str())],
                &CancellationToken::new(),
            )
            .await;
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Rig {
        dir: tempfile::TempDir,
        git: Git,
    }

    impl Rig {
        /// A public repository with `v1.0.0`, and `main` one commit past it.
        async fn new() -> Self {
            let rig = Self {
                dir: tempfile::tempdir().expect("tempdir"),
                git: Git::new("git"),
            };
            std::fs::create_dir(rig.origin()).expect("origin");
            rig.run(&["init", "--quiet", "-b", "main"]).await;
            rig.commit("one").await;
            rig.run(&["tag", "v1.0.0"]).await;
            rig.commit("two").await;
            rig
        }

        fn origin(&self) -> PathBuf {
            self.dir.path().join("origin")
        }

        async fn run(&self, args: &[&str]) {
            let env: Vec<(&str, &OsStr)> = [
                "GIT_AUTHOR_NAME",
                "GIT_AUTHOR_EMAIL",
                "GIT_COMMITTER_NAME",
                "GIT_COMMITTER_EMAIL",
            ]
            .map(|key| (key, OsStr::new("t@example.com")))
            .into();
            self.git
                .without_hooks()
                .run_env(&self.origin(), args, &env, &CancellationToken::new())
                .await
                .expect("git");
        }

        async fn commit(&self, text: &str) {
            std::fs::write(self.origin().join("file"), text).expect("write");
            self.run(&["add", "file"]).await;
            self.run(&[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "-m",
                text,
            ])
            .await;
        }

        async fn fetch(&self, version: &str, dev: bool, into: &str) -> (Source, Option<String>) {
            let url = format!("file://{}", self.origin().display());
            let into = self.dir.path().join(into);
            let source = SourceRequest {
                git: &self.git,
                url: &url,
                version,
                dev,
                clone: &self.dir.path().join("source.git"),
                into: &into,
                limit: Duration::from_secs(60),
            }
            .fetch()
            .await;
            (source, std::fs::read_to_string(into.join("file")).ok())
        }

        fn offline(&self) {
            std::fs::rename(self.origin(), self.dir.path().join("away")).expect("rename");
        }
    }

    #[tokio::test]
    async fn a_release_gets_its_tag_and_it_is_reused_offline() {
        let rig = Rig::new().await;
        let tag = Source::Version {
            tag: "v1.0.0".to_owned(),
        };
        let first = rig.fetch("1.0.0", false, "a").await;
        assert_eq!(first, (tag.clone(), Some("one".to_owned())));
        // An agent's edit stays in its own folder.
        std::fs::write(rig.dir.path().join("a/file"), "edited").expect("edit");
        rig.offline();
        let second = rig.fetch("1.0.0", false, "b").await;
        assert_eq!(second, (tag, Some("one".to_owned())));
    }

    #[tokio::test]
    async fn a_dev_build_and_a_missing_tag_get_main_and_say_so() {
        let rig = Rig::new().await;
        let (source, text) = rig.fetch("1.0.0-dev", true, "a").await;
        assert_eq!(text.as_deref(), Some("two"));
        let note = source.note();
        assert!(
            note.contains("development build") && note.contains("`main`"),
            "{note}"
        );
        // `main` moves, unlike a tag.
        rig.commit("three").await;
        let (source, text) = rig.fetch("9.9.9", false, "b").await;
        assert_eq!(text.as_deref(), Some("three"));
        assert!(source.note().contains("no tag `v9.9.9`"), "{source:?}");
        rig.offline();
        let (source, text) = rig.fetch("1.0.0-dev", true, "c").await;
        assert_eq!(text.as_deref(), Some("three"));
        assert!(
            source.note().contains("as old as the last triage"),
            "{source:?}"
        );
    }

    #[tokio::test]
    async fn without_a_network_there_is_no_source_and_no_error() {
        let rig = Rig::new().await;
        rig.offline();
        for (version, dev) in [("1.0.0", false), ("1.0.0-dev", true)] {
            let (source, text) = rig.fetch(version, dev, "a").await;
            assert!(matches!(source, Source::Missing { .. }), "{source:?}");
            assert!(source.note().starts_with("Missing:"));
            assert_eq!(text, None);
            assert!(!rig.dir.path().join("a").exists());
        }
    }

    #[test]
    fn git_gives_its_reason_and_not_its_advice() {
        let advice = "fatal: '/x' does not appear to be a git repository\n\
                      fatal: Could not read from remote repository.\n\n\
                      Please make sure you have the correct access rights\n\
                      and the repository exists.\n";
        assert_eq!(
            reason(advice),
            "'/x' does not appear to be a git repository"
        );
        assert_eq!(reason("one\ntwo.\n\n"), "two");
        assert_eq!(reason(""), "git gave no reason");
    }

    #[tokio::test]
    async fn a_damaged_clone_is_made_again() {
        let rig = Rig::new().await;
        rig.fetch("1.0.0", false, "a").await;
        let clone = rig.dir.path().join("source.git");
        std::fs::remove_dir_all(clone.join("objects")).expect("damage");
        let (source, text) = rig.fetch("1.0.0", false, "b").await;
        assert_eq!(text.as_deref(), Some("one"), "{source:?}");
        // Still a repository, with its content gone: the next one works.
        std::fs::remove_dir_all(clone.join("objects")).expect("damage");
        std::fs::create_dir(clone.join("objects")).expect("damage");
        rig.fetch("1.0.0", false, "c").await;
        let (source, text) = rig.fetch("1.0.0", false, "d").await;
        assert_eq!(text.as_deref(), Some("one"), "{source:?}");
    }
}
