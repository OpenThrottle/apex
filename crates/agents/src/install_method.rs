//! How an agent CLI was installed and the command that updates it (plan 01a2a1c2).
//!
//! The method comes from where the CLI's real path (symlinks resolved) leads: a Homebrew Cellar or
//! Caskroom, a `node_modules` folder, a pipx venv, `~/.cargo/bin`, or a folder of the vendor's own
//! installer. apex never installs Node, so an npm update command exists only for a CLI that was
//! already installed through npm. A method with no known command (and an unknown one) gets none:
//! the UI says to update it the way it was installed.

use std::path::{Component, Path};

use ot_api::domain::{AgentInstallKind, AgentInstallMethod};

/// What `agents.update` runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePlan {
    /// The command as shown to the user (`claude update`, `brew upgrade --cask claude-code`).
    pub display: String,
    /// The program to start: a bare name looked up on the daemon's PATH, or the CLI's own path.
    pub program: String,
    pub args: Vec<String>,
}

impl UpdatePlan {
    fn new(display: impl Into<String>, program: impl Into<String>, args: &[&str]) -> Self {
        Self {
            display: display.into(),
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }
}

/// The arguments of the native updater, by driver id.
fn native_args(driver: &str) -> Option<&'static [&'static str]> {
    match driver {
        "claude" => Some(&["update"]),
        "opencode" => Some(&["upgrade"]),
        "goose" => Some(&["update"]),
        "hermes" => Some(&["update"]),
        "cursor" | "copilot" => Some(&["update"]),
        _ => None,
    }
}

/// The npm package a driver's CLI is published as, for the latest version.
#[must_use]
pub fn npm_package(driver: &str) -> Option<&'static str> {
    match driver {
        "claude" => Some("@anthropic-ai/claude-code"),
        "codex" => Some("@openai/codex"),
        "opencode" => Some("opencode-ai"),
        "copilot" => Some("@github/copilot"),
        "pi" => Some("@earendil-works/pi-coding-agent"),
        "cline" => Some("cline"),
        _ => None,
    }
}

fn names(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn method(kind: AgentInstallKind, package: Option<String>) -> AgentInstallMethod {
    AgentInstallMethod { kind, package }
}

/// The method that installed the CLI whose real path is `real` (symlinks resolved). `home` is the
/// user's home folder; `driver` and `binary` are the driver id and the CLI's name.
#[must_use]
pub fn detect(real: &Path, home: Option<&Path>, driver: &str, binary: &str) -> AgentInstallMethod {
    let parts = names(real);
    // The segment after the last occurrence of `marker`.
    let after = |marker: &str| {
        parts
            .iter()
            .rposition(|p| p == marker)
            .and_then(|i| parts.get(i + 1))
            .cloned()
    };
    if let Some(formula) = after("Cellar") {
        return method(AgentInstallKind::Homebrew, Some(formula));
    }
    if let Some(cask) = after("Caskroom") {
        return method(AgentInstallKind::HomebrewCask, Some(cask));
    }
    if let Some(i) = parts.iter().rposition(|p| p == "node_modules")
        && let Some(first) = parts.get(i + 1)
    {
        let package = if first.starts_with('@') {
            parts.get(i + 2).map(|second| format!("{first}/{second}"))
        } else {
            Some(first.clone())
        };
        let kind = if parts.iter().any(|p| p == ".bun") {
            AgentInstallKind::Bun
        } else if parts.iter().any(|p| p == "pnpm" || p == ".pnpm") {
            AgentInstallKind::Pnpm
        } else {
            AgentInstallKind::Npm
        };
        return method(kind, package);
    }
    if parts.iter().any(|p| p == "pipx")
        && let Some(app) = after("venvs")
    {
        return method(AgentInstallKind::Pipx, Some(app));
    }
    if parts.windows(2).any(|w| w[0] == ".cargo" && w[1] == "bin") {
        return method(AgentInstallKind::Cargo, None);
    }
    // The vendor's installer keeps the CLI in a folder named for it, under the home folder
    // (`~/.local/share/claude/versions/2.1.3`, `~/.opencode/bin/opencode`).
    if let Some(home) = home
        && real.parent() == Some(&home.join(".local/bin"))
    {
        // An installer script that copies the CLI itself into the user's own bin folder.
        return method(AgentInstallKind::Native, None);
    }
    if home.is_some_and(|home| real.starts_with(home)) {
        let dirs = &parts[..parts.len().saturating_sub(1)];
        let own = |dir: &String| {
            let dir = dir.trim_start_matches('.');
            !dir.is_empty() && (dir == binary || dir == driver || dir.starts_with(binary))
        };
        if dirs.iter().any(own) {
            return method(AgentInstallKind::Native, None);
        }
    }
    method(AgentInstallKind::Unknown, None)
}

/// The command that updates a CLI installed by `method`, or `None` when apex has no way to (the
/// user updates it the way they installed it). `path` is the CLI as found on PATH.
#[must_use]
pub fn update_plan(
    method: &AgentInstallMethod,
    driver: &str,
    binary: &str,
    path: &Path,
) -> Option<UpdatePlan> {
    let package = method.package.as_deref();
    match method.kind {
        AgentInstallKind::Homebrew => {
            let name = package?;
            Some(UpdatePlan::new(
                format!("brew upgrade {name}"),
                "brew",
                &["upgrade", name],
            ))
        }
        AgentInstallKind::HomebrewCask => {
            let name = package?;
            Some(UpdatePlan::new(
                format!("brew upgrade --cask {name}"),
                "brew",
                &["upgrade", "--cask", name],
            ))
        }
        AgentInstallKind::Npm => {
            let spec = format!("{}@latest", package?);
            Some(UpdatePlan::new(
                format!("npm install -g {spec}"),
                "npm",
                &["install", "-g", &spec],
            ))
        }
        AgentInstallKind::Pnpm => {
            let spec = format!("{}@latest", package?);
            Some(UpdatePlan::new(
                format!("pnpm add -g {spec}"),
                "pnpm",
                &["add", "-g", &spec],
            ))
        }
        AgentInstallKind::Bun => {
            let spec = format!("{}@latest", package?);
            Some(UpdatePlan::new(
                format!("bun add -g {spec}"),
                "bun",
                &["add", "-g", &spec],
            ))
        }
        AgentInstallKind::Pipx => {
            let name = package?;
            Some(UpdatePlan::new(
                format!("pipx upgrade {name}"),
                "pipx",
                &["upgrade", name],
            ))
        }
        AgentInstallKind::Native => {
            let args = native_args(driver)?;
            Some(UpdatePlan::new(
                format!("{binary} {}", args.join(" ")),
                path.to_string_lossy(),
                args,
            ))
        }
        AgentInstallKind::Cargo | AgentInstallKind::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detect_at(path: &str, driver: &str, binary: &str) -> AgentInstallMethod {
        detect(
            Path::new(path),
            Some(Path::new("/Users/me")),
            driver,
            binary,
        )
    }

    #[test]
    fn homebrew_formula_names_the_cellar_folder() {
        let m = detect_at(
            "/opt/homebrew/Cellar/codex/0.5.0/bin/codex",
            "codex",
            "codex",
        );
        assert_eq!(m.kind, AgentInstallKind::Homebrew);
        assert_eq!(m.package.as_deref(), Some("codex"));
        let plan = update_plan(&m, "codex", "codex", Path::new("/opt/homebrew/bin/codex"));
        assert_eq!(plan.unwrap().display, "brew upgrade codex");
    }

    #[test]
    fn homebrew_cask_names_the_caskroom_folder() {
        let m = detect_at(
            "/opt/homebrew/Caskroom/claude-code/2.1.3/claude",
            "claude",
            "claude",
        );
        assert_eq!(m.kind, AgentInstallKind::HomebrewCask);
        let plan = update_plan(
            &m,
            "claude",
            "claude",
            Path::new("/opt/homebrew/bin/claude"),
        );
        assert_eq!(plan.unwrap().display, "brew upgrade --cask claude-code");
    }

    #[test]
    fn a_node_cli_inside_the_cellar_is_homebrews() {
        let m = detect_at(
            "/opt/homebrew/Cellar/codex/0.5.0/libexec/lib/node_modules/@openai/codex/bin/codex.js",
            "codex",
            "codex",
        );
        assert_eq!(m.kind, AgentInstallKind::Homebrew);
    }

    #[test]
    fn npm_reads_a_scoped_package_from_node_modules() {
        let m = detect_at(
            "/Users/me/.nvm/versions/node/v22.1.0/lib/node_modules/@openai/codex/bin/codex.js",
            "codex",
            "codex",
        );
        assert_eq!(m.kind, AgentInstallKind::Npm);
        assert_eq!(m.package.as_deref(), Some("@openai/codex"));
        let plan = update_plan(&m, "codex", "codex", Path::new("/x/codex")).unwrap();
        assert_eq!(plan.display, "npm install -g @openai/codex@latest");
        assert_eq!(plan.program, "npm");
        assert_eq!(plan.args, ["install", "-g", "@openai/codex@latest"]);
    }

    #[test]
    fn npm_reads_an_unscoped_package() {
        let m = detect_at(
            "/usr/local/lib/node_modules/cline/dist/cli.js",
            "cline",
            "cline",
        );
        assert_eq!(m.kind, AgentInstallKind::Npm);
        assert_eq!(m.package.as_deref(), Some("cline"));
    }

    #[test]
    fn bun_and_pnpm_keep_their_own_manager() {
        let bun = detect_at(
            "/Users/me/.bun/install/global/node_modules/opencode-ai/bin/opencode",
            "opencode",
            "opencode",
        );
        assert_eq!(bun.kind, AgentInstallKind::Bun);
        let pnpm = detect_at(
            "/Users/me/Library/pnpm/global/5/node_modules/cline/cli.js",
            "cline",
            "cline",
        );
        assert_eq!(pnpm.kind, AgentInstallKind::Pnpm);
    }

    #[test]
    fn a_native_install_is_the_vendors_folder_under_home() {
        let claude = detect_at(
            "/Users/me/.local/share/claude/versions/2.1.3",
            "claude",
            "claude",
        );
        assert_eq!(claude.kind, AgentInstallKind::Native);
        let plan = update_plan(
            &claude,
            "claude",
            "claude",
            Path::new("/Users/me/.local/bin/claude"),
        )
        .unwrap();
        assert_eq!(plan.display, "claude update");
        assert_eq!(plan.program, "/Users/me/.local/bin/claude");
        assert_eq!(plan.args, ["update"]);
        let opencode = detect_at("/Users/me/.opencode/bin/opencode", "opencode", "opencode");
        assert_eq!(opencode.kind, AgentInstallKind::Native);
    }

    #[test]
    fn a_native_install_without_a_known_updater_has_no_command() {
        let m = detect_at("/Users/me/.grok/bin/grok", "grok", "grok");
        assert_eq!(m.kind, AgentInstallKind::Native);
        assert_eq!(update_plan(&m, "grok", "grok", Path::new("/x/grok")), None);
    }

    #[test]
    fn a_cli_copied_into_local_bin_is_native() {
        let m = detect_at("/Users/me/.local/bin/goose", "goose", "goose");
        assert_eq!(m.kind, AgentInstallKind::Native);
        let plan = update_plan(
            &m,
            "goose",
            "goose",
            Path::new("/Users/me/.local/bin/goose"),
        );
        assert_eq!(plan.unwrap().display, "goose update");
    }

    #[test]
    fn pipx_and_cargo() {
        let pipx = detect_at(
            "/Users/me/.local/pipx/venvs/hermes-agent/bin/hermes",
            "hermes",
            "hermes",
        );
        assert_eq!(pipx.kind, AgentInstallKind::Pipx);
        assert_eq!(
            update_plan(&pipx, "hermes", "hermes", Path::new("/x"))
                .unwrap()
                .display,
            "pipx upgrade hermes-agent"
        );
        let cargo = detect_at("/Users/me/.cargo/bin/goose", "goose", "goose");
        assert_eq!(cargo.kind, AgentInstallKind::Cargo);
        assert_eq!(update_plan(&cargo, "goose", "goose", Path::new("/x")), None);
    }

    #[test]
    fn an_unknown_path_has_no_command() {
        let m = detect_at("/usr/local/bin/codex", "codex", "codex");
        assert_eq!(m.kind, AgentInstallKind::Unknown);
        assert_eq!(
            update_plan(&m, "codex", "codex", Path::new("/usr/local/bin/codex")),
            None
        );
    }

    #[test]
    fn a_folder_outside_home_is_not_native() {
        let m = detect(
            Path::new("/opt/claude/bin/claude"),
            Some(Path::new("/Users/me")),
            "claude",
            "claude",
        );
        assert_eq!(m.kind, AgentInstallKind::Unknown);
    }
}
