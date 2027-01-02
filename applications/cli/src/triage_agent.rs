//! `ot triage --agent`: start an agent's own CLI in this terminal on a triage folder, for when the app
//! will not start (plan 01a2c5bb).
//!
//! `ot` becomes the CLI (`exec`; on Windows it waits for it), so the terminal, Ctrl+C and the exit status
//! are the agent's own. No shell is involved: the prompt is one argument, whatever is in it.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::bail;
use ot_client::domain::secret_shape::redact;
use ot_platform::program;
use ot_triage::PLAYBOOK;

use crate::os::become_program;

/// An agent CLI that can triage. The program and how to install it are those of its driver in
/// `ot-agents`, which `ot` does not link; a test keeps them the same.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cli {
    /// What `--agent` takes: the driver's id.
    id: &'static str,
    pub(crate) label: &'static str,
    program: &'static str,
    /// A variable naming the executable to run instead, as for otd.
    override_env: &'static str,
    url: &'static str,
    install: &'static [&'static str],
}

const CLIS: [Cli; 3] = [
    Cli {
        id: "claude",
        label: "Claude Code",
        program: "claude",
        override_env: "OT_CLAUDE_BIN",
        url: "https://code.claude.com/docs/en/setup",
        install: &["curl -fsSL https://claude.ai/install.sh | bash"],
    },
    Cli {
        id: "codex",
        label: "Codex",
        program: "codex",
        override_env: "OT_CODEX_BIN",
        url: "https://developers.openai.com/codex/cli",
        install: &["npm i -g @openai/codex", "brew install codex"],
    },
    Cli {
        id: "antigravity",
        label: "Antigravity",
        program: "agy",
        override_env: "OT_AGY_BIN",
        url: "https://antigravity.google/",
        install: &["curl -fsSL https://antigravity.google/cli | bash"],
    },
];

/// agy's mode that asks, with no allow rules, as its driver starts a supervised run.
const AGY_ASKS: &str = r#"{"agentMode":"","permissions":{"allow":[]}}"#;

impl Cli {
    fn install_help(&self) -> String {
        format!(
            "install {} with `{}` ({})",
            self.label,
            self.install.join("` or `"),
            self.url
        )
    }

    /// Where it is: the override, else the first on `PATH`, else where its installer puts it.
    fn find(&self) -> Option<PathBuf> {
        let named = std::env::var_os(self.override_env)
            .filter(|program| !program.is_empty())
            .map_or_else(|| PathBuf::from(self.program), PathBuf::from);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut found = program::find(&named, &path);
        if found.is_none() && named.components().count() == 1 {
            found = ot_client::well_known_dirs(ot_platform::home_dir().as_deref())
                .into_iter()
                .find_map(|dir| program::find_in(&dir, &named));
        }
        // Absolute, as the CLI is started from the triage folder.
        found.map(|file| std::path::absolute(&file).unwrap_or(file))
    }

    /// The arguments of an interactive session that begins with `prompt`. Each names the mode that
    /// asks, so that a more permissive default in the user's own settings does not apply here.
    fn args(&self, folder: &Path, model: Option<&str>, prompt: &str) -> Vec<OsString> {
        let mut args: Vec<OsString> = match self.id {
            "codex" => ["--sandbox", "read-only", "--ask-for-approval", "on-request"]
                .map(OsString::from)
                .to_vec(),
            "antigravity" => vec![
                "--settings".into(),
                AGY_ASKS.into(),
                // Without it agy cannot write in its own working directory.
                "--add-dir".into(),
                folder.into(),
            ],
            _ => vec!["--permission-mode".into(), "manual".into()],
        };
        if let Some(model) = model {
            args.extend(["--model".into(), model.into()]);
        }
        args.push(match self.id {
            "antigravity" => "--prompt-interactive".into(),
            _ => "--".into(),
        });
        args.push(prompt.into());
        args
    }
}

/// The CLI `--agent` asks for and where it is; with no name, the only one installed.
pub(crate) fn choose(name: &str) -> anyhow::Result<(&'static Cli, PathBuf)> {
    let name = name.trim();
    if name.is_empty() {
        let mut found: Vec<_> = CLIS
            .iter()
            .filter_map(|cli| Some((cli, cli.find()?)))
            .collect();
        return match found.len() {
            0 => bail!("no agent that can triage is installed{}", every_install()),
            1 => Ok(found.remove(0)),
            _ => {
                let mut list = String::new();
                for (cli, path) in &found {
                    let _ = write!(list, "\n  --agent {:<12} {}", cli.id, path.display());
                }
                bail!("more than one agent is installed; choose one:{list}")
            }
        };
    }
    let Some(cli) = CLIS
        .iter()
        .find(|cli| cli.id == name || cli.program == name)
    else {
        bail!(
            "`{name}` is not an agent that can triage (a summary goes before --agent){}",
            every_install()
        );
    };
    match cli.find() {
        Some(path) => Ok((cli, path)),
        None => bail!("{} is not installed: {}", cli.label, cli.install_help()),
    }
}

fn every_install() -> String {
    CLIS.iter().fold(String::new(), |mut list, cli| {
        let _ = write!(list, "\n  --agent {:<12} {}", cli.id, cli.install_help());
        list
    })
}

/// The first message: the playbook, then the problem in the user's words, masked. It opens with a
/// plain sentence, as a CLI may give a first character such as the playbook's `#` a meaning.
pub(crate) fn prompt(summary: &str, home: &str) -> String {
    let problem = match summary.trim() {
        "" => "(They have not said yet. Ask them.)".to_owned(),
        summary => redact(summary, home),
    };
    format!(
        "Triage a problem with OpenThrottle by following this playbook. The app may not start, so you \
         were started from a terminal.\n\n{}\n\n## What went wrong, in the person's words\n\n{problem}",
        PLAYBOOK.trim_end()
    )
}

/// Become the CLI at `program`, working in `folder`. Returns when that fails, and on Windows with the
/// code the CLI ended with.
pub(crate) fn start(
    cli: &Cli,
    program: &OsStr,
    folder: &Path,
    model: Option<&str>,
    prompt: &str,
) -> std::io::Result<i32> {
    let mut command = program::command(program, None);
    command
        .args(cli.args(folder, model, prompt))
        .current_dir(folder)
        // `current_dir` leaves the shell's PWD, which some programs trust over the real one.
        .env("PWD", folder);
    become_program(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_and_install_help_are_the_drivers() {
        let drivers = [
            ot_agents::claude::BINARY,
            ot_agents::codex::BINARY,
            ot_agents::antigravity::BINARY,
        ];
        for (cli, driver) in CLIS.iter().zip(drivers) {
            assert_eq!(cli.program, driver.name);
            assert_eq!(cli.override_env, driver.override_env);
            assert_eq!(cli.url, driver.install.url);
            assert_eq!(cli.install, driver.install.commands);
        }
    }

    #[test]
    fn the_prompt_holds_the_playbook_and_the_masked_problem() {
        let text = prompt("it reads /Users/pat/x", "/Users/pat");
        assert!(text.starts_with("Triage a problem"));
        assert!(text.contains(PLAYBOOK.trim_end()));
        assert!(text.ends_with("it reads ~/x"), "{text}");
        assert!(prompt(" ", "/Users/pat").ends_with("Ask them.)"));
    }
}
