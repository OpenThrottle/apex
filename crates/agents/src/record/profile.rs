//! What the recorder needs to know per CLI, beyond the argv its driver builds: the default model,
//! how the temp directory pins the CLI's permission default, which JSON keys and paths are host or
//! account configuration, and which line means the run is streaming. Driver knowledge for
//! recording stays here, in `ot-agents`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::sanitize::{PathToken, REDACT_KEYS, is_codex_host_config_warning, is_host_only_line};

/// One CLI's recording profile ([`profile`]).
#[derive(Clone, Copy, Debug)]
pub struct Profile {
    /// The model scenarios record with; `None` is the CLI's own default (the header says `null`).
    pub default_model: Option<&'static str>,
    /// Pins the CLI's permission default inside the run's fresh directory, so the recording host's
    /// own settings cannot change what a default-posture scenario records.
    pub setup: fn(&Path) -> std::io::Result<()>,
    /// JSON keys whose values are account or host configuration, replaced wholesale.
    pub redact_keys: &'static [&'static str],
    /// The CLI's configuration directory when it holds the recording host's account, tokenized.
    pub config_home: fn() -> Option<PathToken>,
    /// A stdout line that describes the recording host, not the protocol; left out.
    pub host_only: fn(&str) -> bool,
    /// A substring of the first stdout line that shows the model has started answering: an
    /// interrupt scenario sends SIGTERM a moment after it.
    pub streaming_marker: &'static str,
    /// How long after the marker an interrupt scenario sends SIGTERM.
    pub interrupt_after: Duration,
    /// What the scenarios' `max` effort is for this CLI: the highest its default model accepts.
    pub top_effort: &'static str,
    /// How long one turn may run before it is killed.
    pub run_limit: Duration,
}

/// The profile of the driver named `driver_id`.
#[must_use]
pub fn profile(driver_id: &str) -> Option<Profile> {
    match driver_id {
        "claude" => Some(CLAUDE),
        "codex" => Some(CODEX),
        "antigravity" => Some(ANTIGRAVITY),
        "cursor" => Some(CURSOR),
        "grok" => Some(GROK),
        "opencode" => Some(OPENCODE),
        "copilot" => Some(COPILOT),
        "local" => Some(LOCAL),
        _ => None,
    }
}

fn no_host_only(_: &str) -> bool {
    false
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

const CLAUDE: Profile = Profile {
    default_model: Some("sonnet"),
    // The host may set `permissions.defaultMode` (`auto`, say) in its user settings. Project
    // settings win over user settings, so pin the CLI's own default.
    setup: |cwd| {
        let dir = cwd.join(".claude");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("settings.json"),
            "{\"permissions\":{\"defaultMode\":\"default\"}}\n",
        )
    },
    redact_keys: REDACT_KEYS,
    config_home: || None,
    host_only: is_host_only_line,
    streaming_marker: "\"text_delta\"",
    interrupt_after: super::INTERRUPT_AFTER,
    top_effort: "max",
    run_limit: super::RUN_LIMIT,
};

/// Codex pins its posture in the argv: every turn passes `--sandbox read-only` (or `-c
/// sandbox_mode=` on a resume), which beats `~/.codex/config.toml`, so the directory needs nothing.
const CODEX: Profile = Profile {
    default_model: None,
    setup: |_| Ok(()),
    redact_keys: &[
        "account",
        "account_id",
        "apiKeySource",
        "chatgpt_account_id",
        "email",
        "organization",
        "organizationName",
        "organization_id",
        "plugins",
        "user_id",
    ],
    config_home: || {
        let path = std::env::var_os("CODEX_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".codex")))?;
        Some(PathToken {
            path: path.to_string_lossy().into_owned(),
            token: "<CODEX_HOME>",
        })
    },
    host_only: is_codex_host_config_warning,
    // Codex streams whole items, never deltas, and the 300-number answer is one item that arrives
    // just before `turn.completed` (0.172 finished it before a SIGTERM on the answer landed), so
    // the start of the turn is the signal.
    streaming_marker: "\"turn.started\"",
    interrupt_after: super::INTERRUPT_AFTER,
    top_effort: "max",
    run_limit: super::RUN_LIMIT,
};

/// agy pins its posture in the argv, as codex does: a default turn passes `--settings
/// {"agentMode":"","permissions":{"allow":[]}}`, which beats the host's saved mode and agy's own Auto default (since 1.5.19 a
/// headless run with no saved mode starts in Auto, which writes files and runs sandboxed shell
/// commands unasked), so the directory needs nothing. Its `init`
/// carries the host's tool list (`tools`), which is protocol, and `expanded_commands`; neither names
/// an account.
const ANTIGRAVITY: Profile = Profile {
    default_model: None,
    setup: |_| Ok(()),
    // None of these appears in agy 1.5.21's stream (`init` holds `cwd`, `permission_mode`, the
    // tool names and `expanded_commands`; no account); they stay as a defence, and the sanitizer
    // still scrubs emails and Google tokens in any string.
    redact_keys: &[
        "account",
        "account_id",
        "apiKeySource",
        "email",
        "organization",
        "organizationName",
        "plugins",
        "user_email",
        "user_id",
    ],
    config_home: || {
        Some(PathToken {
            path: home()?.join(".gemini").to_string_lossy().into_owned(),
            token: "<GEMINI_HOME>",
        })
    },
    host_only: no_host_only,
    // agy sends the answer in a burst a fraction of a second long, so 2s after it starts is after
    // it ended: SIGTERM almost at once.
    streaming_marker: "\"text_delta\"",
    interrupt_after: Duration::from_millis(200),
    // `agy --help` lists `max`, but the default model refuses it (low, medium, high, xhigh).
    top_effort: "xhigh",
    run_limit: super::RUN_LIMIT,
};

/// cursor-agent pins its posture in the argv (`--mode ask`, nothing, or `--force`), so the directory
/// needs nothing. A host allowlist in `~/.cursor/cli-config.json` can still let an accept-edits
/// shell command run; the recordings were made with one that allows nothing the prompts ask for.
/// Its `init` names the key source (`apiKeySource`) and nothing else of the account; a shell tool
/// call carries the chat and request ids (`conversationId`, `requestId`), which the sanitizer
/// renumbers like every other UUID.
const CURSOR: Profile = Profile {
    default_model: None,
    setup: |_| Ok(()),
    redact_keys: &[
        "account",
        "account_id",
        "apiKeySource",
        "email",
        "organization",
        "organizationName",
        "plugins",
        "userEmail",
        "user_id",
    ],
    config_home: || {
        Some(PathToken {
            path: home()?.join(".cursor").to_string_lossy().into_owned(),
            token: "<CURSOR_HOME>",
        })
    },
    host_only: no_host_only,
    // With partial output every piece of the answer is an `assistant` event; the first one is the
    // start of the answer.
    streaming_marker: "\"type\":\"assistant\"",
    interrupt_after: Duration::from_millis(500),
    // No effort setting: the recorder drops the scenarios' effort for it.
    top_effort: "max",
    run_limit: super::RUN_LIMIT,
};

/// OpenCode pins its posture in `OPENCODE_CONFIG_CONTENT` (the driver's command sets it; it is not
/// part of the recorded argv), which beats the host's own config, so the directory needs nothing.
/// The recordings use OpenCode Zen's free model, which needs no provider key.
const OPENCODE: Profile = Profile {
    default_model: Some("opencode/big-pickle"),
    setup: |_| Ok(()),
    redact_keys: &[
        "account",
        "account_id",
        "apiKeySource",
        "email",
        "organization",
        "organizationName",
        "plugins",
        "responseHeaders",
        "user_id",
    ],
    config_home: || {
        Some(PathToken {
            path: home()?
                .join(".local/share/opencode")
                .to_string_lossy()
                .into_owned(),
            token: "<OPENCODE_DATA>",
        })
    },
    host_only: no_host_only,
    // Text arrives whole at the end of a call, so the first step is the signal.
    streaming_marker: "\"type\":\"step_start\"",
    interrupt_after: Duration::from_millis(500),
    // No effort setting: the recorder drops the scenarios' effort for it.
    top_effort: "max",
    run_limit: super::RUN_LIMIT,
};

/// Lines that describe the recording host's Copilot setup, not the run: its MCP servers (with their
/// instructions), skills, custom agents, tool lists, the runtime's instruction updates, and usage
/// checkpoints that carry the whole tool list. The decoder ignores all of them.
fn is_copilot_host_line(line: &str) -> bool {
    [
        "\"type\":\"session.mcp_servers_loaded\"",
        "\"type\":\"session.mcp_server_tools_loaded\"",
        "\"type\":\"session.skills_loaded\"",
        "\"type\":\"session.custom_agents_updated\"",
        "\"type\":\"session.tools_updated\"",
        "\"type\":\"session.usage_checkpoint\"",
        "\"type\":\"instruction.update\"",
    ]
    .iter()
    .any(|tag| line.contains(tag))
}

/// Copilot pins its posture in the argv (no allow rule, `--allow-tool=write` or `--allow-all`), and
/// a `-p` run denies whatever no rule approves, so the directory needs nothing; it is not a trusted
/// folder, so no repository hook or MCP config loads. The recordings use the free plan's `auto`
/// model. Every call carries opaque request ids, which are replaced.
const COPILOT: Profile = Profile {
    default_model: None,
    setup: |_| Ok(()),
    redact_keys: &[
        "account",
        "apiCallId",
        "apiKeySource",
        "email",
        "encryptedContent",
        "github_request_id",
        "model_call_id",
        "organization",
        "organizationName",
        "plugins",
        "providerCallId",
        "reasoningOpaque",
        "request_id",
        "serviceRequestId",
        "usageId",
    ],
    config_home: || {
        Some(PathToken {
            path: crate::copilot::copilot_home(|name| std::env::var_os(name))?
                .to_string_lossy()
                .into_owned(),
            token: "<COPILOT_HOME>",
        })
    },
    host_only: is_copilot_host_line,
    streaming_marker: "\"type\":\"assistant.message_delta\"",
    interrupt_after: Duration::from_millis(200),
    // No effort setting on `auto`: the recorder drops the scenarios' effort for it.
    top_effort: "max",
    run_limit: super::RUN_LIMIT,
};

/// The local models driver is OpenCode on an injected provider, so its profile is OpenCode's: the
/// posture and the endpoint are in `OPENCODE_CONFIG_CONTENT`, which is not part of the recorded
/// argv. The recordings were made on Ollama with the model named here; a model served on the
/// recording machine answers far slower than a hosted one (the first turn also loads it), so a
/// turn gets longer.
const LOCAL: Profile = Profile {
    default_model: Some("qwen3.5:latest"),
    run_limit: Duration::from_secs(900),
    ..OPENCODE
};

/// grok pins its posture in the argv (`--permission-mode`, and a `--tools` allowlist for
/// accept-edits), so the directory needs nothing. Its `available_commands` events list the host's
/// own tools, skills and slash commands (`tools`, `commands`), replaced wholesale.
const GROK: Profile = Profile {
    default_model: None,
    setup: |_| Ok(()),
    redact_keys: &[
        "account",
        "account_id",
        "apiKeySource",
        "commands",
        "email",
        "organization",
        "organizationName",
        "plugins",
        "tools",
        "user_id",
    ],
    config_home: || {
        let path = std::env::var_os("GROK_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".grok")))?;
        Some(PathToken {
            path: path.to_string_lossy().into_owned(),
            token: "<GROK_HOME>",
        })
    },
    host_only: no_host_only,
    streaming_marker: "\"type\":\"text\"",
    interrupt_after: Duration::from_millis(500),
    top_effort: "xhigh",
    run_limit: super::RUN_LIMIT,
};

#[cfg(test)]
mod tests {
    use super::super::sanitize::DEFAULT_REDACT_KEYS;
    use super::*;

    #[test]
    fn every_driver_with_a_skeleton_has_a_profile() {
        for id in [
            "claude",
            "codex",
            "antigravity",
            "cursor",
            "grok",
            "opencode",
            "copilot",
            "local",
        ] {
            assert!(profile(id).is_some(), "{id}");
        }
        assert!(profile("nobody").is_none());
        assert!(DEFAULT_REDACT_KEYS.iter().all(|k| {
            [
                "codex",
                "antigravity",
                "cursor",
                "grok",
                "opencode",
                "copilot",
            ]
            .iter()
            .all(|id| profile(id).is_some_and(|p| p.redact_keys.contains(k)))
        }));
    }

    #[test]
    fn claude_pins_its_default_mode_in_the_directory() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        (CLAUDE.setup)(dir.path())?;
        let text = std::fs::read_to_string(dir.path().join(".claude/settings.json"))?;
        assert!(text.contains("\"defaultMode\":\"default\""));
        Ok(())
    }

    #[test]
    fn the_config_homes_are_tokenized_paths() {
        let gemini = (ANTIGRAVITY.config_home)();
        assert!(gemini.is_none_or(|t| t.path.ends_with("/.gemini") && t.token == "<GEMINI_HOME>"));
        let codex = (CODEX.config_home)();
        assert!(codex.is_none_or(|t| t.token == "<CODEX_HOME>"));
    }
}
