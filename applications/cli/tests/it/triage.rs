//! `ot triage --agent` (plan 01a2c5bb) with stand-in agents and no otd: the real `ot` becomes the
//! agent's CLI, in a folder with the report, the playbook and the source.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use anyhow::{Context, ensure};
use tokio::process::Command;

use crate::bins;

const PATIENCE: Duration = Duration::from_secs(90);
/// What would let an agent act without asking, in any of the three.
const SKIPS: [&str; 9] = [
    "dangerously",
    "bypass",
    "never",
    "danger-full-access",
    "approve-for-me",
    "acceptEdits",
    "accept-edits",
    "dontAsk",
    "auto",
];
/// Nothing in it may be expanded or split.
const SUMMARY: &str = "it's \"$HOME\" `id` $(id) *\n; exit 9";

struct Rig {
    dir: tempfile::TempDir,
}

impl Rig {
    /// A data folder whose otd is gone but left a log, with `agents` on PATH.
    fn new(agents: &[&str]) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let rig = Self { dir };
        for folder in ["bin", "home", "data/logs", "seen"] {
            std::fs::create_dir_all(rig.path(folder))?;
        }
        std::fs::write(
            rig.path("data/logs/otd.log"),
            "INFO started\nERROR the last words of otd\n",
        )?;
        for agent in agents {
            let file = rig.path("bin").join(agent);
            // Its pid, folder and each argument, then a status of its own.
            std::fs::write(
                &file,
                format!(
                    "#!/bin/sh\ncd -P .\necho $$ > '{0}/pid'\npwd > '{0}/cwd'\nbasename \"$0\" > '{0}/name'\n\
                     printf '%s\\0' \"$@\" > '{0}/args'\nexit 7\n",
                    rig.path("seen").display()
                ),
            )?;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(rig)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// `ot triage` with `args`; its pid and what it printed.
    async fn triage(&self, args: &[&str]) -> anyhow::Result<(u32, Output)> {
        let mut command = Command::new(bins::ot()?);
        command
            .arg("triage")
            .args(args)
            .arg("--socket")
            .arg(self.path("data/otd.sock"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("HOME", self.path("home"))
            .env_remove("OTD_DB")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // One that this machine has outside PATH, as in /opt/homebrew/bin, must not count.
        for (name, variable) in [
            ("claude", "OT_CLAUDE_BIN"),
            ("codex", "OT_CODEX_BIN"),
            ("agy", "OT_AGY_BIN"),
        ] {
            if self.path("bin").join(name).exists() {
                command.env_remove(variable);
            } else {
                command.env(variable, self.path("none"));
            }
        }
        let child = command.spawn()?;
        let pid = child.id().context("no pid")?;
        let out = tokio::time::timeout(PATIENCE, child.wait_with_output())
            .await
            .context("ot did not finish in time")??;
        Ok((pid, out))
    }

    fn seen(&self, what: &str) -> anyhow::Result<String> {
        Ok(std::fs::read_to_string(self.path("seen").join(what))?)
    }

    fn origin(&self) -> anyhow::Result<String> {
        let at = self.path("origin");
        std::fs::create_dir(&at)?;
        std::fs::write(at.join("README.md"), "apex")?;
        for args in [
            &["init", "--quiet", "-b", "main"][..],
            &["add", "."],
            &["commit", "--quiet", "--no-verify", "-m", "one"],
        ] {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false", "-C"])
                .arg(&at)
                .args(args)
                .status()?;
            ensure!(done.success(), "git {args:?}");
        }
        Ok(format!("file://{}", at.display()))
    }
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn read(folder: &Path, name: &str) -> anyhow::Result<String> {
    std::fs::read_to_string(folder.join(name)).with_context(|| name.to_owned())
}

#[tokio::test]
async fn each_agent_starts_on_the_playbook_with_no_otd() -> anyhow::Result<()> {
    for (agent, program, asks) in [
        ("claude", "claude", &["--permission-mode", "manual"][..]),
        (
            "codex",
            "codex",
            &["--sandbox", "read-only", "--ask-for-approval", "on-request"],
        ),
        ("antigravity", "agy", &["--settings"]),
    ] {
        let rig = Rig::new(&["claude", "codex", "agy"])?;
        let origin = rig.origin()?;
        let given = [
            SUMMARY,
            "--agent",
            agent,
            "--model",
            "some-model",
            "--source",
            &origin,
        ];
        let (pid, out) = rig.triage(&given).await?;
        // The agent's own status, from the very process that was `ot`: so it has the terminal, and
        // Ctrl+C reaches it.
        assert_eq!(out.status.code(), Some(7), "{agent}: {}", stderr(&out));
        assert_eq!(rig.seen("pid")?.trim(), pid.to_string(), "{agent}");
        assert_eq!(rig.seen("name")?.trim(), program);

        let seen = rig.seen("args")?;
        let args: Vec<&str> = seen.trim_end_matches('\0').split('\0').collect();
        let (prompt, flags) = args.split_last().context("no arguments")?;
        assert!(prompt.contains("# Triage a problem with OpenThrottle"));
        assert!(prompt.contains("Ask before you change anything"));
        assert!(prompt.ends_with(SUMMARY), "{agent}: {prompt}");
        assert!(flags.starts_with(asks), "{agent}: {flags:?}");
        assert!(
            flags.windows(2).any(|two| two == ["--model", "some-model"]),
            "{agent}: {flags:?}"
        );
        assert_eq!(
            flags.last(),
            Some(&match agent {
                "antigravity" => "--prompt-interactive",
                _ => "--",
            })
        );
        for flag in flags.iter().filter(|flag| !flag.starts_with('/')) {
            for skip in SKIPS {
                assert!(!flag.contains(skip), "{agent}: {flag}");
            }
        }

        let folder = PathBuf::from(rig.seen("cwd")?.trim());
        let root = rig.path("data/triage").canonicalize()?;
        assert_eq!(folder.parent(), Some(root.as_path()), "{agent}");
        assert_eq!(read(&folder, "source/README.md")?, "apex");
        assert!(read(&folder, "playbook.md")?.starts_with("# Triage a problem"));
        let report = read(&folder, "report.md")?;
        for needed in [
            "otd is not running",
            "the last words of otd",
            "## ot doctor",
            "## Version",
            "`source/` holds",
        ] {
            assert!(report.contains(needed), "{agent}: {needed}: {report}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn with_no_name_the_only_agent_is_picked_and_no_network_is_no_obstacle() -> anyhow::Result<()>
{
    let rig = Rig::new(&["codex"])?;
    let gone = format!("file://{}", rig.path("gone").display());
    let out_dir = rig.path("out");
    let out_arg = out_dir.to_string_lossy();
    let given = ["--source", &gone, "--out", &out_arg, "--agent"];
    let (_, out) = rig.triage(&given).await?;
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    assert_eq!(rig.seen("name")?.trim(), "codex");
    assert!(!rig.seen("args")?.contains("--model"));
    assert_eq!(
        PathBuf::from(rig.seen("cwd")?.trim()),
        out_dir.canonicalize()?
    );
    assert!(read(&out_dir, "report.md")?.contains("source could not be fetched"));
    assert!(!out_dir.join("source").exists());
    Ok(())
}

#[tokio::test]
async fn an_agent_that_cannot_be_started_is_explained_before_anything_is_written()
-> anyhow::Result<()> {
    let rig = Rig::new(&["claude", "agy"])?;
    for (args, needed) in [
        (
            &["--agent"][..],
            &["more than one", "--agent claude", "--agent antigravity"][..],
        ),
        (
            &["--agent", "codex"],
            &["Codex is not installed", "npm i -g @openai/codex"],
        ),
        (
            &["--agent", "nope"],
            &[
                "`nope` is not an agent",
                "claude.ai/install.sh",
                "antigravity.google/cli",
            ],
        ),
        (
            &[
                "--agent",
                "claude",
                "--model=--dangerously-skip-permissions",
            ],
            &["does not start with"],
        ),
        (&["--model", "opus"], &["--agent"]),
    ] {
        let (_, out) = rig.triage(args).await?;
        assert!(!out.status.success(), "{args:?}");
        for needed in needed {
            assert!(stderr(&out).contains(needed), "{args:?}: {}", stderr(&out));
        }
    }
    let none = Rig::new(&[])?;
    let (_, out) = none.triage(&["--agent"]).await?;
    assert!(
        stderr(&out).contains("brew install codex"),
        "{}",
        stderr(&out)
    );

    // A folder with a `source` of its own keeps it.
    let mine = rig.path("mine");
    std::fs::create_dir_all(mine.join("source"))?;
    let mine_arg = mine.to_string_lossy();
    let (_, out) = rig
        .triage(&["--agent", "claude", "--out", &mine_arg])
        .await?;
    assert!(stderr(&out).contains("already exists"), "{}", stderr(&out));
    assert!(mine.join("source").is_dir());

    assert!(!rig.path("seen/pid").exists());
    assert!(!rig.path("data/triage").exists());
    Ok(())
}

#[tokio::test]
async fn without_an_agent_it_drafts_an_issue_and_mentions_the_option() -> anyhow::Result<()> {
    let rig = Rig::new(&["claude"])?;
    let (_, out) = rig.triage(&["chats stall", "--no-draft"]).await?;
    ensure!(out.status.success(), "{}", stderr(&out));
    let text = String::from_utf8(out.stdout)?;
    assert!(text.contains("gh issue create --repo"), "{text}");
    assert!(text.trim_end().ends_with("ot triage --agent"), "{text}");
    // `ot doctor` may ask `claude` for its MCP servers, but nothing gives it the playbook.
    let given = rig.seen("args").unwrap_or_default();
    assert!(!given.contains("Triage a problem"), "{given}");
    let report = text
        .lines()
        .find_map(|line| line.strip_prefix("report: "))
        .context("no report")?;
    let folder = Path::new(report).parent().context("no folder")?;
    let mut files: Vec<_> = std::fs::read_dir(folder)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    files.sort();
    assert_eq!(files, ["issue.md", "report.md"]);
    assert!(!read(folder, "report.md")?.contains("## Version"));
    Ok(())
}
