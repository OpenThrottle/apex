//! The `themes` toolset (plan 01a2c5ba): list, read and publish the themes `otd` offers its apps, and
//! set the one its desktop apps switch to. Writing needs full access: `otd` refuses an outside agent of a
//! lower tier, and a thread below Full access is refused here, since these tools run without asking. A
//! theme's own CSS waits for the user on each device, whoever published it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ot_app_core::themes::{Theme, built_in_theme, built_in_themes};
use ot_client::domain::{AgentTier, ChatAccess, ChatId, MAX_INLINE_ATTACHMENT_BYTES};
use ot_client::{Base64Bytes, Client, ClientError, OtApiClient, PublishedTheme};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolError, ToolResult, id, is_not_found, to_json, tool};

/// The variable a chat turn's agent gets with its chat's id (`ot_chat::CHAT_ID_ENV`).
const CHAT_ID_ENV: &str = "OT_CHAT_ID";
/// JSON-RPC's code for a method this connection does not have: what a tier may not do.
const METHOD_NOT_FOUND: i32 = -32601;

const PUBLISH: &str = r##"Publish a colour theme to the user's OpenThrottle apps, where it is listed in Settings > Appearance. Nothing changes on screen until set_theme is called with the returned id. A published theme with the same `name` is replaced. Needs a thread or an agent with Full access: when it is refused, tell the user why and do not work around it.

`theme` is a JSON object. Colours are "#RRGGBB". Prefer the short form, which is for one side and derives every colour you leave out, with readable text:
{"name": "Dusk", "appearance": "dark", "canvas": "#101820", "accent": "#FFAA00", "colors": {"tone-success": "#7FD1AE"}, "syntax": {"keyword": "#FFAA00"}}
`canvas` is the page's background and `accent` the colour of links, selected controls and running work. For a theme with both sides use the full form instead, where each side needs at least `surface` and `tone-active` and the rest is derived:
{"name": "Dusk", "light": {"colors": {"surface": "#FFFFFF", "tone-active": "#9A5B00"}}, "dark": {"colors": {"surface": "#101820", "tone-active": "#FFAA00"}}}
Make both sides unless the user asked for one: a theme with one side is used only while the app is light, or only while it is dark.

The names in `colors`:
- surface: the page's background; surface-raised: cards, menus and bars; log-background: logs and command output; code-background: code
- text; text-muted: secondary text; border: lines between and around things; quote-rule: the line beside a quote
- input-background, input-border, input-border-focus: text fields
- tone-active: the accent; on-accent: text and icons on the accent
- tone-success (also added lines), tone-warning, tone-danger (errors, also removed lines), tone-neutral: status text and icons
- diff-added-alt, diff-removed-alt: added and removed lines in the colourblind palette
- chart-claude, chart-codex, chart-other: agents in the usage charts
`syntax` colours code: comment, text (strings), number, keyword.

Contrast: a colour you give is used as it is, never corrected. Keep text, text-muted, the tones and syntax at 4.5:1 or more against surface, surface-raised, log-background and code-background, and on-accent at 4.5:1 on tone-active. When unsure, leave a colour out: a derived one is readable. Keep success, warning and danger easy to tell apart.

`css` (optional, a string beside `name`) styles the app's page. It is NOT applied until the user reads and allows that exact text on each device, in Settings > Appearance, so leave it out unless they asked for more than colours, and tell them to allow it. It may load nothing: no @import, and no url() but data: or #id. Select only [data-slot="..."]: sidebar, header, conversation, message, composer, permission-card, details, terminal-panel, settings, button. Colours are variables such as var(--ot-color-surface).

An error names the key, or the line in `css`: fix it and call again."##;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![
        tool::<NoArgs, _, _>(
            "list_themes",
            "List the colour themes of the user's OpenThrottle apps: `themes` (published here, with \
             their sides and whether they have CSS or an image), `builtIn` (ids that come with the \
             app), `default` (the one set_theme last set, if any) and `problems` (theme files that \
             cannot be read, with why). A theme the user made in the app is their device's own and \
             is not listed, nor is which theme a device shows.",
            list_themes,
        ),
        tool::<IdArgs, _, _>(
            "get_theme",
            "Read a published or built-in theme by id (from list_themes): `theme` is its file in \
             the full form, every colour written out. Change it and pass it to publish_theme to \
             make a variant.",
            get_theme,
        ),
        tool::<Publish, _, _>("publish_theme", PUBLISH, publish_theme),
        tool::<IdArgs, _, _>(
            "set_theme",
            "Switch the user's OpenThrottle desktop apps to a published or built-in theme by id. \
             Each app switches once, now or when it next connects, and the user can pick another \
             afterwards; an iPhone or iPad does not switch by itself. `openthrottle` is the app's \
             own colours. Call it only when the user asked for a theme. Needs a thread or an \
             agent with Full access.",
            set_theme,
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    /// The theme's id, from list_themes or publish_theme, such as `nord`.
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Publish {
    /// The theme file: `name`, then `appearance`, `canvas` and `accent`, or `light` and `dark`.
    #[serde(deserialize_with = "object_or_text")]
    theme: Map<String, Value>,
    /// The path of a background image on this computer: a JPEG, PNG or WebP of at most 10 MiB,
    /// shown faintly behind a thread's conversation. Left out, a replaced theme keeps its own.
    #[serde(default)]
    image_path: Option<String>,
}

/// An object, or its JSON as a string, which some models send.
fn object_or_text<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Map<String, Value>, D::Error> {
    use serde::de::Error as _;
    match Value::deserialize(deserializer)? {
        Value::Object(map) => Ok(map),
        Value::String(text) => serde_json::from_str(&text)
            .map_err(|err| D::Error::custom(format!("`theme` is not a JSON object: {err}"))),
        _ => Err(D::Error::custom("`theme` must be a JSON object")),
    }
}

async fn list_themes(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let list = shared.client().await?.themes_list().await?;
    let mut data = to_json(&list)?;
    data["builtIn"] = built_in_themes()
        .iter()
        .map(|(id, theme)| json!({"id": id, "name": theme.name}))
        .collect();
    let mut text = String::new();
    for theme in &list.themes {
        text.push_str(&format!("{}: {} (published)\n", theme.id, theme.name));
    }
    for (id, theme) in built_in_themes() {
        text.push_str(&format!("{id}: {} (built in)\n", theme.name));
    }
    match &list.default {
        Some(default) => text.push_str(&format!("Default: {}", default.id)),
        None => text.push_str("No default is set."),
    }
    for problem in &list.problems {
        text.push_str(&format!(
            "\n{} cannot be used: {}",
            problem.file, problem.error
        ));
    }
    Ok(Outcome::new(text, data))
}

async fn get_theme(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let id = args.id.trim();
    let file = match built_in_theme(id) {
        Some(theme) => theme
            .to_json()
            .map_err(|err| ToolError::new(err.to_string()))?,
        None => {
            let client = shared.client().await?;
            client
                .themes_read(id.to_owned())
                .await
                .map_err(no_such_theme)?
                .json
        }
    };
    let theme: Value = serde_json::from_str(&file)?;
    Ok(Outcome::new(file, json!({"id": id, "theme": theme})))
}

async fn publish_theme(shared: Arc<Shared>, args: Publish) -> ToolResult {
    let client = shared.client().await?;
    thread_may(&client, "publish a theme").await?;
    let image = match args.image_path.filter(|path| !path.trim().is_empty()) {
        Some(path) => Some(read_image(shared.cwd(), path.trim()).await?),
        None => None,
    };
    let unknown = unknown_colors(&args.theme);
    let made = client
        .themes_publish(None, Value::Object(args.theme).to_string(), image)
        .await;
    let theme = match made {
        Ok(theme) => theme,
        Err(err) => return Err(refused(&client, err, "publish a theme").await),
    };
    let mut data = json!({"theme": to_json(&theme)?});
    if !unknown.is_empty() {
        data["ignored"] = json!(unknown);
    }
    Ok(Outcome::new(published(&theme, &unknown), data))
}

fn published(theme: &PublishedTheme, unknown: &[String]) -> String {
    let mut text = format!(
        "Published {} as `{}`. Call set_theme with that id to switch the user's desktop apps to it.",
        theme.name, theme.id
    );
    match (theme.light, theme.dark) {
        (true, false) => {
            text.push_str(" It has only a light side: it shows while the app is light.")
        }
        (false, true) => text.push_str(" It has only a dark side: it shows while the app is dark."),
        _ => {}
    }
    if theme.has_css {
        text.push_str(
            " Its colours apply at once, but its CSS waits: tell the user to read and allow it in \
             Settings > Appearance, on each device.",
        );
    }
    if !unknown.is_empty() {
        text.push_str(&format!(
            " Ignored, as there are no such colours: {}.",
            unknown.join(", ")
        ));
    }
    text
}

async fn set_theme(shared: Arc<Shared>, args: IdArgs) -> ToolResult {
    let client = shared.client().await?;
    thread_may(&client, "set the theme").await?;
    let default = match client.themes_set_default(args.id.trim().to_owned()).await {
        Ok(default) => default,
        Err(err) if is_not_found(&err) => return Err(no_such_theme(err)),
        Err(err) => return Err(refused(&client, err, "set the theme").await),
    };
    Ok(Outcome::new(
        format!(
            "The default theme is now `{}`: connected desktop apps switch to it, and others when \
             they next connect. The user goes back in Settings > Appearance, or with `ot theme set`.",
            default.id
        ),
        json!({"default": to_json(&default)?}),
    ))
}

fn no_such_theme(err: ClientError) -> ToolError {
    if is_not_found(&err) {
        ToolError::new(format!("{}; list_themes has the ids", ToolError::from(err)))
    } else {
        err.into()
    }
}

/// Refuses when this server works for a thread whose access is below Full access.
async fn thread_may(client: &Client, what: &str) -> Result<(), ToolError> {
    let Some(chat) = std::env::var(CHAT_ID_ENV)
        .ok()
        .filter(|chat| !chat.trim().is_empty())
    else {
        return Ok(());
    };
    let chat: ChatId = id(CHAT_ID_ENV, &chat)?;
    let access = client.chat_get(chat).await?.map(|item| item.chat.access);
    if access == Some(ChatAccess::FullAccess) {
        return Ok(());
    }
    Err(ToolError::new(format!(
        "Only a thread with Full access may {what}, because it changes how the user's apps look, and \
         this thread has less. Nothing was changed. The user can change the thread's access in \
         its message box, or do it themselves with `ot theme`."
    )))
}

/// `err`, or why this agent may not `what`: below full access `otd` has no such method for it.
async fn refused(client: &Client, err: ClientError, what: &str) -> ToolError {
    if !matches!(&err, ClientError::Call(call) if call.code() == METHOD_NOT_FOUND) {
        return err.into();
    }
    match client.agent_client_current().await {
        Ok(Some(agent)) if agent.tier != AgentTier::Full => ToolError::new(format!(
            "Only an agent with full access may {what}, because it changes how the user's apps \
             look, and this one is connected with \"{}\". Nothing was changed. The user can change \
             that in OpenThrottle's Settings > Connected agents, or do it themselves with \
             `ot theme`.",
            agent.tier.display_name()
        )),
        _ => ToolError::new(format!(
            "This otd cannot {what}: it is older than this ot-mcp. Nothing was changed."
        )),
    }
}

/// The names under a `colors` that are no colour of the app, as paths; `otd` ignores them.
fn unknown_colors(theme: &Map<String, Value>) -> Vec<String> {
    let known = |name: &str| {
        built_in_themes()
            .first()
            .and_then(|(_, theme): &(String, Theme)| theme.light.as_ref())
            .is_some_and(|side| side.color(name).is_some())
    };
    let of = |colors: Option<&Value>, path: &str| -> Vec<String> {
        colors
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(Map::keys)
            .filter(|name| !known(name))
            .map(|name| format!("{path}.{name}"))
            .collect()
    };
    let mut unknown = of(theme.get("colors"), "colors");
    for side in ["light", "dark"] {
        let colors = theme.get(side).and_then(|side| side.get("colors"));
        unknown.extend(of(colors, &format!("{side}.colors")));
    }
    unknown
}

async fn read_image(cwd: Option<&Path>, path: &str) -> Result<Base64Bytes, ToolError> {
    let failed = |err: std::io::Error| ToolError::new(format!("imagePath: {path}: {err}"));
    let full = cwd.map_or_else(|| PathBuf::from(path), |cwd| cwd.join(path));
    let about = tokio::fs::metadata(&full).await.map_err(failed)?;
    if !about.is_file() || about.len() > MAX_INLINE_ATTACHMENT_BYTES as u64 {
        return Err(ToolError::new(format!(
            "imagePath: {path} must be a JPEG, PNG or WebP file of at most 10 MiB"
        )));
    }
    tokio::fs::read(&full)
        .await
        .map(Base64Bytes)
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent writes a theme from the description alone, so it has to name every colour, and its
    /// examples have to work.
    #[test]
    fn the_publish_description_names_every_colour_and_its_examples_parse() {
        let (_, theme) = built_in_themes().swap_remove(0);
        for token in theme.light.expect("a light side").colors().keys() {
            let named = PUBLISH
                .split(|c: char| !c.is_ascii_lowercase() && c != '-')
                .any(|word| word == token);
            assert!(named, "{token} is not described");
        }
        let examples: Vec<&str> = PUBLISH.lines().filter(|l| l.starts_with('{')).collect();
        assert_eq!(examples.len(), 2);
        for example in examples {
            assert!(Theme::parse(example).is_ok(), "{example}");
            let example = serde_json::from_str(example).expect("an object");
            assert_eq!(unknown_colors(&example), [""; 0]);
        }
        assert!(PUBLISH.contains("NOT applied until the user reads and allows"));
    }

    #[test]
    fn a_colour_that_does_not_exist_is_named() {
        let theme = json!({"colors": {"background": "#000000", "text": "#FFFFFF"},
            "dark": {"colors": {"link": "#000000"}}});
        let theme = theme.as_object().expect("an object");
        assert_eq!(
            unknown_colors(theme),
            ["colors.background", "dark.colors.link"]
        );
    }
}
