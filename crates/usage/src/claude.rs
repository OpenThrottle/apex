//! Claude Code: `~/.claude/projects/**/*.jsonl`. Each assistant line carries its API call's
//! `message.usage`; a call whose reply streams as several content blocks repeats the same
//! `message.id` and usage on each line, and a resumed session copies earlier calls into its new
//! file, so the `(provider, message id)` key counts each call once.

use std::path::{Path, PathBuf};

use ot_store::domain::{SkillCallPath, SkillEvent, SkillOutcome, UsageEntry};
use serde_json::Value;

use crate::pricing::{CallTokens, Pricing};
use crate::reader::{FileContext, TranscriptReader, count, file_stem, parse_timestamp};
use crate::skills::{Place, Remotes, branch, is_skill_name, outcome_reports};

/// The provider id.
pub const CLAUDE: &str = "claude";

/// The model Claude Code writes on lines it made up itself (an error notice), which cost nothing.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// The usage modes [`Pricing`] models; any other `speed` or `service_tier` is unpriced.
const STANDARD: &str = "standard";
/// `inference_geo` values billed at the global price.
const STANDARD_GEOGRAPHIES: [&str; 2] = ["global", "not_available"];
/// US-only inference is billed at 1.1× every token kind.
const US_GEOGRAPHY: &str = "us";
const US_GEOGRAPHY_MULTIPLIER: f64 = 1.1;

/// The text Claude Code puts first in a skill's expanded instructions.
const SKILL_BASE: &str = "Base directory for this skill:";

/// Reads Claude Code transcripts.
#[derive(Debug)]
pub struct ClaudeReader {
    roots: Vec<PathBuf>,
    remotes: Remotes,
}

impl ClaudeReader {
    #[must_use]
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            remotes: Remotes::default(),
        }
    }

    /// `$CLAUDE_CONFIG_DIR/projects`, else `~/.claude/projects`.
    #[must_use]
    pub fn default_roots() -> Vec<PathBuf> {
        if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
            return vec![PathBuf::from(dir).join("projects")];
        }
        std::env::var_os("HOME")
            .map(|home| vec![PathBuf::from(home).join(".claude").join("projects")])
            .unwrap_or_default()
    }
}

/// `field` is absent, null or `standard`.
fn is_standard(value: Option<&Value>) -> bool {
    value.is_none_or(|value| value.is_null() || value.as_str() == Some(STANDARD))
}

/// The price multiplier for `inference_geo`, or `None` for one the table does not model.
fn geography(value: Option<&Value>) -> Option<f64> {
    match value.and_then(Value::as_str) {
        None => Some(1.0),
        Some(US_GEOGRAPHY) => Some(US_GEOGRAPHY_MULTIPLIER),
        Some(geo) if STANDARD_GEOGRAPHIES.contains(&geo) => Some(1.0),
        Some(_) => None,
    }
}

/// The list-price estimate for one call's raw usage, or `None` when it cannot be priced exactly:
/// an unknown model, a non-standard speed or tier, an unknown geography, or cache writes without
/// their 5-minute / 1-hour split.
fn estimate(model: &str, usage: &Value, tokens: (u64, u64, u64, u64)) -> Option<f64> {
    let (input, output, cache_read, cache_write) = tokens;
    if !is_standard(usage.get("speed")) || !is_standard(usage.get("service_tier")) {
        return None;
    }
    let multiplier = geography(usage.get("inference_geo"))?;
    let (five_minute, one_hour) = match usage.get("cache_creation") {
        Some(split) if split.is_object() => (
            count(split.get("ephemeral_5m_input_tokens")),
            count(split.get("ephemeral_1h_input_tokens")),
        ),
        _ if cache_write == 0 => (0, 0),
        _ => return None,
    };
    if five_minute.saturating_add(one_hour) != cache_write {
        return None;
    }
    let tokens = CallTokens {
        input,
        output,
        cache_read,
        cache_write_5m: five_minute,
        cache_write_1h: one_hour,
    };
    let usd = Pricing::standard().estimate(CLAUDE, model, &tokens)?;
    Some(usd * multiplier)
}

impl TranscriptReader for ClaudeReader {
    fn provider(&self) -> &'static str {
        CLAUDE
    }

    fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    fn start(&self, path: &Path) -> FileContext {
        FileContext {
            session_id: file_stem(path),
            ..FileContext::default()
        }
    }

    fn read_line(&self, context: &mut FileContext, line: &Value) -> Vec<UsageEntry> {
        if let Some(session) = line.get("sessionId").and_then(Value::as_str) {
            context.session_id = Some(session.to_owned());
        }
        if line.get("type").and_then(Value::as_str) != Some("assistant") {
            return Vec::new();
        }
        let Some(message) = line.get("message") else {
            return Vec::new();
        };
        let Some(usage) = message.get("usage").filter(|usage| usage.is_object()) else {
            return Vec::new();
        };
        let model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if model.is_empty() || model == SYNTHETIC_MODEL {
            return Vec::new();
        }
        let message_id = message.get("id").and_then(Value::as_str);
        let request_id = line.get("requestId").and_then(Value::as_str);
        let key = match (message_id, request_id) {
            (Some(message), Some(request)) => format!("{message}:{request}"),
            (Some(id), None) | (None, Some(id)) => id.to_owned(),
            (None, None) => match line.get("uuid").and_then(Value::as_str) {
                Some(uuid) => uuid.to_owned(),
                None => return Vec::new(),
            },
        };
        let Some(at) = parse_timestamp(line.get("timestamp")) else {
            return Vec::new();
        };
        let input = count(usage.get("input_tokens"));
        let output = count(usage.get("output_tokens"));
        let cache_read = count(usage.get("cache_read_input_tokens"));
        let cache_write = count(usage.get("cache_creation_input_tokens"));
        if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
            return Vec::new();
        }
        let reasoning = count(
            usage
                .get("output_tokens_details")
                .and_then(|details| details.get("thinking_tokens")),
        );
        // A cost the CLI reported wins over the estimate.
        let reported = line.get("costUSD").and_then(Value::as_f64);
        let (cost_usd, cost_estimated) = match reported {
            Some(cost) => (Some(cost), false),
            None => {
                let cost = estimate(model, usage, (input, output, cache_read, cache_write));
                (cost, cost.is_some())
            }
        };
        vec![UsageEntry {
            provider: CLAUDE.to_owned(),
            session_id: context.session_id.clone().unwrap_or_default(),
            message_id: key,
            model: model.to_owned(),
            at,
            input,
            output,
            cache_read,
            cache_write,
            reasoning,
            cost_usd,
            cost_estimated,
        }]
    }

    fn read_skills(&self, context: &mut FileContext, line: &Value) -> Vec<SkillEvent> {
        let kind = line.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("assistant" | "user")) {
            return Vec::new();
        }
        let Some(at) = parse_timestamp(line.get("timestamp")) else {
            return Vec::new();
        };
        // A subagent's lines carry its parent's session id.
        let sidechain = line.get("isSidechain").and_then(Value::as_bool) == Some(true);
        let place = || Place {
            agent: CLAUDE,
            session_id: context.session_id.clone().unwrap_or_default(),
            path: if sidechain {
                SkillCallPath::Subagent
            } else {
                SkillCallPath::Tool
            },
            remote: self
                .remotes
                .of(line.get("cwd").and_then(Value::as_str).unwrap_or_default()),
            branch: branch(line.get("gitBranch").and_then(Value::as_str)),
            at,
        };
        if kind == Some("assistant") {
            // A typed command expands before the agent answers; after that it is not pending.
            context.pending_command = None;
            let found = tool_uses(line);
            if found.is_empty() {
                return Vec::new();
            }
            let place = place();
            return found
                .into_iter()
                .map(|found| match found {
                    Found::Call { key, skill } => place.call(&key, &skill, SkillCallPath::Tool),
                    Found::Outcome {
                        key,
                        report: (skill, outcome),
                    } => place.outcome(key, skill, outcome),
                })
                .collect();
        }
        let content = line
            .get("message")
            .and_then(|message| message.get("content"));
        let text = text_of(content);
        if let Some(name) = command_name(&text) {
            context.pending_command = Some(name.to_owned()).filter(|name| is_skill_name(name));
            return Vec::new();
        }
        // A typed `/skill` expands to a meta line with the skill's instructions. The `Skill` tool
        // expands the same way, but names its tool use and comes after an assistant line.
        let meta = line.get("isMeta").and_then(Value::as_bool) == Some(true);
        if !meta || line.get("sourceToolUseID").is_some() || !text.starts_with(SKILL_BASE) {
            return Vec::new();
        }
        let Some(skill) = context.pending_command.take() else {
            return Vec::new();
        };
        let Some(key) = line.get("uuid").and_then(Value::as_str) else {
            return Vec::new();
        };
        vec![place().call(key, &skill, SkillCallPath::Command)]
    }
}

/// The text of a message's content: a string, or its text blocks joined.
fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The `/name` in a typed command's `<command-name>/name</command-name>`.
fn command_name(text: &str) -> Option<&str> {
    let (_, rest) = text.split_once("<command-name>")?;
    let (name, _) = rest.split_once("</command-name>")?;
    Some(name.trim().trim_start_matches('/'))
}

/// What one tool use says about skills, before it is placed in its session.
enum Found {
    Call {
        key: String,
        skill: String,
    },
    Outcome {
        key: String,
        report: (String, SkillOutcome),
    },
}

/// Skill calls through the `Skill` tool, and outcomes reported from a `Bash` command.
fn tool_uses(line: &Value) -> Vec<Found> {
    let Some(Value::Array(blocks)) = line.get("message").and_then(|m| m.get("content")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for block in blocks {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }
        let Some(id) = block.get("id").and_then(Value::as_str) else {
            continue;
        };
        let input = |name: &str| {
            block
                .get("input")
                .and_then(|input| input.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        match block.get("name").and_then(Value::as_str) {
            Some("Skill") => {
                let skill = input("skill").trim();
                if is_skill_name(skill) {
                    found.push(Found::Call {
                        key: id.to_owned(),
                        skill: skill.to_owned(),
                    });
                }
            }
            Some("Bash") => {
                for (index, report) in outcome_reports(input("command")).into_iter().enumerate() {
                    found.push(Found::Outcome {
                        key: format!("{id}:{index}"),
                        report,
                    });
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn read(line: &Value) -> Vec<UsageEntry> {
        let reader = ClaudeReader::new(Vec::new());
        let mut context = reader.start(Path::new("/p/s-file.jsonl"));
        reader.read_line(&mut context, line)
    }

    fn assistant(model: &str, usage: &Value) -> Value {
        json!({
            "type": "assistant",
            "sessionId": "s1",
            "requestId": "req_1",
            "timestamp": "2026-12-01T12:00:00.000Z",
            "message": { "id": "msg_1", "model": model, "usage": usage },
        })
    }

    #[test]
    fn an_assistant_line_is_one_priced_call() {
        let usage = json!({
            "input_tokens": 1000, "output_tokens": 500,
            "cache_read_input_tokens": 10000, "cache_creation_input_tokens": 2000,
            "cache_creation": { "ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 2000 },
            "output_tokens_details": { "thinking_tokens": 40 },
            "service_tier": "standard", "speed": "standard", "inference_geo": "global",
        });
        let entries = read(&assistant("claude-opus-5-5", &usage));
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.message_id, "msg_1:req_1");
        assert_eq!(entry.session_id, "s1");
        assert_eq!(entry.at.0, 1_796_126_400_000);
        assert_eq!(
            (
                entry.input,
                entry.output,
                entry.cache_read,
                entry.cache_write
            ),
            (1000, 500, 10000, 2000)
        );
        assert_eq!(entry.reasoning, 40);
        assert!(entry.cost_estimated);
        // $4/M in, $20/M out, $0.20/M cache read, $8/M 1h write.
        let expected = (1000.0 * 4.0 + 500.0 * 20.0 + 10000.0 * 0.2 + 2000.0 * 8.0) / 1e6;
        assert!(
            entry
                .cost_usd
                .is_some_and(|cost| (cost - expected).abs() < 1e-12)
        );
    }

    #[test]
    fn a_reported_cost_wins() {
        let mut line = assistant(
            "claude-opus-5-5",
            &json!({ "input_tokens": 1, "output_tokens": 1 }),
        );
        line["costUSD"] = json!(0.5);
        let entries = read(&line);
        assert_eq!(entries[0].cost_usd, Some(0.5));
        assert!(!entries[0].cost_estimated);
    }

    #[test]
    fn what_cannot_be_priced_exactly_is_unpriced() {
        let unknown = read(&assistant(
            "claude-future-9",
            &json!({ "input_tokens": 5, "output_tokens": 5 }),
        ));
        assert_eq!(unknown[0].cost_usd, None);
        assert!(!unknown[0].cost_estimated);
        let fast = read(&assistant(
            "claude-opus-5-5",
            &json!({ "input_tokens": 5, "speed": "fast" }),
        ));
        assert_eq!(fast[0].cost_usd, None);
        let no_split = read(&assistant(
            "claude-opus-5-5",
            &json!({ "input_tokens": 5, "cache_creation_input_tokens": 9 }),
        ));
        assert_eq!(no_split[0].cost_usd, None);
    }

    #[test]
    fn other_lines_carry_no_usage() {
        assert!(read(&json!({ "type": "user", "message": { "content": "hi" } })).is_empty());
        assert!(read(&assistant("<synthetic>", &json!({ "input_tokens": 0 }))).is_empty());
        assert!(read(&assistant("claude-opus-5-5", &json!({ "input_tokens": 0 }))).is_empty());
    }
}
