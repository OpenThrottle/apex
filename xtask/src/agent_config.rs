//! `cargo xtask agent-config`: one hand-written source, `.agents/agent-config.json`, for the MCP
//! servers and permission policy every agent tool gets. This generates each tool's own files from
//! it; `--check` fails on drift. Claude Code is the only tool required at cutover (ADR-20), so it
//! is the only target today; add a target here when another agent is adopted.
//!
//! `claudePlugins` maps a Claude Code plugin (`name@marketplace`) to whether it runs in this repo;
//! it becomes `enabledPlugins`. v1's `openthrottle` plugin is off here: its hooks post skill usage
//! to v1, and apex reads skill usage from transcripts instead.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Mode;

const SOURCE: &str = ".agents/agent-config.json";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AgentConfig {
    #[serde(rename = "_readme", default)]
    _readme: Vec<String>,
    #[serde(default)]
    mcp_servers: BTreeMap<String, McpServer>,
    #[serde(default)]
    claude_plugins: BTreeMap<String, bool>,
    permissions: Permissions,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase", deny_unknown_fields)]
enum McpServer {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(rename = "defaultOn")]
        default_on: bool,
        #[expect(
            dead_code,
            reason = "for people reading the source file; no tool reads it"
        )]
        description: String,
    },
    Http {
        url: String,
        #[serde(rename = "defaultOn")]
        default_on: bool,
        #[expect(
            dead_code,
            reason = "for people reading the source file; no tool reads it"
        )]
        description: String,
    },
}

impl McpServer {
    fn default_on(&self) -> bool {
        match self {
            Self::Stdio { default_on, .. } | Self::Http { default_on, .. } => *default_on,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Permissions {
    #[serde(default)]
    allow: Vec<Rule>,
    #[serde(default)]
    deny: Vec<Rule>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", untagged)]
enum Rule {
    Shell {
        shell: String,
    },
    McpServer {
        #[serde(rename = "mcpServer")]
        mcp_server: String,
    },
}

impl Rule {
    fn claude(&self) -> String {
        match self {
            Self::Shell { shell } => format!("Bash({shell})"),
            Self::McpServer { mcp_server } => format!("mcp__{mcp_server}__*"),
        }
    }
}

#[derive(Debug)]
struct Generated {
    path: &'static str,
    contents: String,
}

pub(crate) fn run(root: &Path, mode: Mode) -> anyhow::Result<()> {
    let source =
        fs::read_to_string(root.join(SOURCE)).with_context(|| format!("reading {SOURCE}"))?;
    let config: AgentConfig =
        serde_json::from_str(&source).with_context(|| format!("parsing {SOURCE}"))?;
    let outputs = generate(&config)?;
    let mut stale = Vec::new();
    for output in &outputs {
        let path = root.join(output.path);
        match mode {
            Mode::Write => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&path, &output.contents)?;
                println!("agent-config: wrote {}", output.path);
            }
            Mode::Check => {
                if fs::read_to_string(&path).ok().as_deref() != Some(output.contents.as_str()) {
                    stale.push(output.path);
                }
            }
        }
    }
    if !stale.is_empty() {
        for path in &stale {
            eprintln!("error: {path} is out of date with {SOURCE}");
        }
        bail!("agent-config: run `cargo xtask agent-config` and commit the result");
    }
    Ok(())
}

fn generate(config: &AgentConfig) -> anyhow::Result<Vec<Generated>> {
    let enabled: Vec<&String> = config
        .mcp_servers
        .iter()
        .filter(|(_, server)| server.default_on())
        .map(|(name, _)| name)
        .collect();
    let mcp_servers: serde_json::Map<String, Value> = config
        .mcp_servers
        .iter()
        .map(|(name, server)| {
            let entry = match server {
                McpServer::Stdio { command, args, .. } => {
                    json!({ "command": command, "args": args })
                }
                // Claude Code skips a url entry silently unless it says `"type": "http"`.
                McpServer::Http { url, .. } => json!({ "type": "http", "url": url }),
            };
            (name.clone(), entry)
        })
        .collect();
    let settings = json!({
        "attribution": { "commit": "", "pr": "" },
        "enabledMcpjsonServers": enabled,
        "enabledPlugins": config.claude_plugins,
        "hooks": {
            "WorktreeCreate": [{
                "hooks": [{
                    "type": "command",
                    "command": "skills/ot-worktree/scripts/create.sh",
                    "statusMessage": "Creating worktree..."
                }]
            }]
        },
        "permissions": {
            "allow": config.permissions.allow.iter().map(Rule::claude).collect::<Vec<_>>(),
            "deny": config.permissions.deny.iter().map(Rule::claude).collect::<Vec<_>>(),
        }
    });
    Ok(vec![
        Generated {
            path: ".claude/settings.json",
            contents: pretty(&settings)?,
        },
        Generated {
            path: ".mcp.json",
            contents: pretty(&json!({ "mcpServers": mcp_servers }))?,
        },
    ])
}

fn pretty(value: &Value) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(value)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "mcpServers": {
        "on": { "transport": "stdio", "command": "x", "args": ["y"], "defaultOn": true, "description": "" },
        "off": { "transport": "http", "url": "http://localhost:1/mcp", "defaultOn": false, "description": "" }
      },
      "claudePlugins": { "v1@market": false },
      "permissions": {
        "allow": [{ "shell": "cargo xtask *" }, { "mcpServer": "openthrottle-mcp" }],
        "deny": [{ "shell": "git push*main*" }]
      }
    }"#;

    #[test]
    fn rules_render_in_claude_syntax_and_only_default_on_servers_are_enabled() {
        let config: AgentConfig = serde_json::from_str(SAMPLE).unwrap();
        let outputs = generate(&config).unwrap();
        let settings: Value = serde_json::from_str(&outputs[0].contents).unwrap();
        assert_eq!(
            settings["permissions"]["allow"],
            json!(["Bash(cargo xtask *)", "mcp__openthrottle-mcp__*"])
        );
        assert_eq!(
            settings["permissions"]["deny"],
            json!(["Bash(git push*main*)"])
        );
        assert_eq!(settings["enabledMcpjsonServers"], json!(["on"]));
        assert_eq!(settings["enabledPlugins"], json!({ "v1@market": false }));
        let mcp: Value = serde_json::from_str(&outputs[1].contents).unwrap();
        assert_eq!(mcp["mcpServers"]["off"]["type"], "http");
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let bad = r#"{ "permissions": {}, "extra": 1 }"#;
        assert!(serde_json::from_str::<AgentConfig>(bad).is_err());
    }
}
