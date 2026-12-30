//! `ot theme list|show|set|clear|publish|remove` (plan 01a2c5ba): the themes this machine's `otd`
//! offers its apps, and the one its desktop apps switch to.
//!
//! Thin clients over `themes.*`. A file is read with `ot-themes` here too, so its error comes with the
//! file's name and without a daemon.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use clap::{Args as ClapArgs, Subcommand};
use ot_client::domain::MAX_INLINE_ATTACHMENT_BYTES;
use ot_client::{Base64Bytes, Client, ClientError, OtApiClient, PublishedTheme, PublishedThemes};
use ot_themes::{MAX_THEME_BYTES, Theme, ThemeError, built_in_theme, built_in_themes, is_built_in};
use serde_json::json;

use crate::daemon::{Where, call_timeout, connect};
use crate::repo::rpc_error;

/// Printed by `ot theme --help`.
pub(crate) const HELP: &str = r##"The shortest theme file; the other colours are made from the background and the accent:

  {"name": "Dusk", "appearance": "dark", "canvas": "#101820", "accent": "#FFAA00"}

  ot theme publish dusk.json    offer it to the apps, or replace the one of that name
  ot theme set dusk             switch the desktop apps to it, once
  ot theme set openthrottle     back to OpenThrottle's own colours

A theme's own CSS is not applied until you allow it in Settings > Appearance on each device.
The format: docs/themes.md."##;

#[derive(Debug, Subcommand)]
pub(crate) enum Action {
    /// List the published themes, the built-in ones, and files that cannot be used, each with why.
    List(ListArgs),
    /// Print a theme's file: the default theme's when no id is given.
    Show(ShowArgs),
    /// Make a published or built-in theme the default. Each desktop app switches to it once; an
    /// iPhone or iPad does not switch by itself.
    Set(IdArgs),
    /// Have no default theme. The apps keep the theme they are in.
    Clear(ClearArgs),
    /// Offer a theme file to the apps. A published theme with the same name is replaced, and keeps
    /// its image unless another is given.
    Publish(PublishArgs),
    /// Delete a published theme and its image. An app that is in it shows the default colours.
    Remove(IdArgs),
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ListArgs {
    #[command(flatten)]
    at: Where,
    /// The result as JSON, for scripts.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ShowArgs {
    #[command(flatten)]
    at: Where,
    /// The theme's id, as `ot theme list` shows it.
    id: Option<String>,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct IdArgs {
    #[command(flatten)]
    at: Where,
    /// The theme's id, as `ot theme list` shows it.
    id: String,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct ClearArgs {
    #[command(flatten)]
    at: Where,
}

#[derive(Debug, ClapArgs)]
pub(crate) struct PublishArgs {
    #[command(flatten)]
    at: Where,
    /// The theme's JSON file, in the full or the short form.
    file: PathBuf,
    /// A background image for it: a JPEG, PNG or WebP of at most 10 MiB.
    #[arg(long, value_name = "FILE")]
    image: Option<PathBuf>,
}

pub(crate) fn run(action: Action) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(call_timeout(), dispatch(action))
            .await
            .context("timed out asking the daemon")?
    })
}

async fn dispatch(action: Action) -> anyhow::Result<()> {
    match action {
        Action::List(args) => {
            let themes = open(&args.at)
                .await?
                .themes_list()
                .await
                .map_err(rpc_error)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&as_json(&themes)?)?);
            } else {
                print!("{}", as_text(&themes));
            }
        }
        Action::Show(args) => print!("{}", file_of(&args).await?),
        Action::Set(args) => {
            let client = open(&args.at).await?;
            let default = client
                .themes_set_default(args.id.trim().to_owned())
                .await
                .map_err(no_such_theme)?;
            println!(
                "The default theme is {}. Each desktop app switches to it once, now or when it next \
                 connects.",
                default.id
            );
        }
        Action::Clear(args) => {
            let client = open(&args.at).await?;
            client.themes_clear_default().await.map_err(rpc_error)?;
            println!("There is no default theme now. The apps keep the theme they are in.");
        }
        Action::Publish(args) => {
            // Read before connecting: a wrong file needs no daemon to say so.
            let json = theme_file(&args.file)?;
            let image = args.image.as_deref().map(image_file).transpose()?;
            let client = open(&args.at).await?;
            let theme = client
                .themes_publish(None, json, image)
                .await
                .map_err(rpc_error)?;
            println!("{}", published(&theme));
        }
        Action::Remove(args) => {
            let id = args.id.trim();
            anyhow::ensure!(
                !is_built_in(id),
                "{id} comes with the app and cannot be removed"
            );
            let client = open(&args.at).await?;
            client
                .themes_remove(id.to_owned())
                .await
                .map_err(no_such_theme)?;
            println!("Removed {id}.");
        }
    }
    Ok(())
}

async fn open(at: &Where) -> anyhow::Result<Client> {
    connect(&at.socket()?).await
}

/// `err`, with where the ids are when it is that there is no such theme.
fn no_such_theme(err: ClientError) -> anyhow::Error {
    let missing =
        matches!(&err, ClientError::Call(call) if call.code() == ot_client::codes::NOT_FOUND);
    let err = rpc_error(err);
    if missing {
        anyhow::anyhow!("{err}; `ot theme list` shows the ids")
    } else {
        err
    }
}

async fn file_of(args: &ShowArgs) -> anyhow::Result<String> {
    let id = match args.id.as_deref().map(str::trim) {
        Some(id) => id.to_owned(),
        None => {
            let list = open(&args.at)
                .await?
                .themes_list()
                .await
                .map_err(rpc_error)?;
            let default = list
                .default
                .context("there is no default theme; name one of the ids `ot theme list` shows")?;
            default.id
        }
    };
    if let Some(theme) = built_in_theme(&id) {
        return Ok(theme.to_json()?);
    }
    let client = open(&args.at).await?;
    Ok(client.themes_read(id).await.map_err(no_such_theme)?.json)
}

/// The text of the theme file at `path`, once it reads as a theme.
fn theme_file(path: &Path) -> anyhow::Result<String> {
    let name = path.display();
    let size = size_of(path)?;
    if size > MAX_THEME_BYTES {
        anyhow::bail!("{name}: {}", ThemeError::TooLarge(size));
    }
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {name}"))?;
    if let Err(err) = Theme::parse(&text) {
        anyhow::bail!("{name}: {err}");
    }
    Ok(text)
}

fn image_file(path: &Path) -> anyhow::Result<Base64Bytes> {
    let name = path.display();
    anyhow::ensure!(
        size_of(path)? <= MAX_INLINE_ATTACHMENT_BYTES,
        "{name}: a published background image can be at most 10 MiB"
    );
    let bytes = std::fs::read(path).with_context(|| format!("reading {name}"))?;
    Ok(Base64Bytes(bytes))
}

fn size_of(path: &Path) -> anyhow::Result<usize> {
    let about = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    anyhow::ensure!(about.is_file(), "{} is not a file", path.display());
    Ok(usize::try_from(about.len()).unwrap_or(usize::MAX))
}

/// What was published, and what is left to do for it to show.
fn published(theme: &PublishedTheme) -> String {
    let mut text = format!(
        "Published {} as {} ({}). `ot theme set {}` switches the desktop apps to it.",
        theme.name,
        theme.id,
        sides(theme.light, theme.dark),
        theme.id
    );
    if theme.has_css {
        text.push_str(
            "\nIts CSS is not applied until you allow it on each device, in Settings > Appearance. \
             Its colours apply at once.",
        );
    }
    text
}

const fn sides(light: bool, dark: bool) -> &'static str {
    match (light, dark) {
        (true, false) => "light only",
        (false, true) => "dark only",
        _ => "light and dark",
    }
}

fn as_text(themes: &PublishedThemes) -> String {
    let default = themes.default.as_ref().map(|default| default.id.as_str());
    let built_in = built_in_themes();
    let mut rows: Vec<(&str, &str, String)> = themes
        .themes
        .iter()
        .map(|theme| {
            let mut about = format!("published, {}", sides(theme.light, theme.dark));
            if theme.has_css {
                about.push_str(", with CSS");
            }
            if theme.image.is_some() {
                about.push_str(", with an image");
            }
            (theme.id.as_str(), theme.name.as_str(), about)
        })
        .collect();
    rows.extend(
        built_in
            .iter()
            .map(|(id, theme)| (id.as_str(), theme.name.as_str(), "built in".to_owned())),
    );
    let wide = |text: fn(&(&str, &str, String)) -> usize| rows.iter().map(text).max().unwrap_or(0);
    let (ids, names) = (
        wide(|(id, ..)| id.chars().count()),
        wide(|(_, name, _)| name.chars().count()),
    );
    let mut text = String::new();
    for (id, name, about) in &rows {
        let mark = if default == Some(*id) { '*' } else { ' ' };
        text.push_str(&format!("{mark} {id:<ids$}  {name:<names$}  {about}\n"));
    }
    text.push_str(match default {
        Some(_) => "\n* the default theme\n",
        None => "\nNo default theme is set.\n",
    });
    for problem in &themes.problems {
        text.push_str(&format!(
            "{} cannot be used: {}\n",
            problem.file, problem.error
        ));
    }
    text
}

/// What `themes.list` returns, and `builtIn`: the ids that come with the app.
fn as_json(themes: &PublishedThemes) -> serde_json::Result<serde_json::Value> {
    let mut value = serde_json::to_value(themes)?;
    value["builtIn"] = built_in_themes()
        .iter()
        .map(|(id, theme)| json!({"id": id, "name": theme.name}))
        .collect();
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    #[test]
    fn the_subcommands_parse() {
        let parse = |args: &[&str]| Cli::try_parse_from([&["theme"], args].concat());
        for good in [
            &["list", "--json"][..],
            &["show"],
            &["show", "nord"],
            &["set", "nord"],
            &["clear"],
            &["publish", "dusk.json", "--image", "dusk.jpg"],
            &["remove", "dusk"],
        ] {
            assert!(parse(good).is_ok(), "{good:?}");
        }
        for bad in [&["set"][..], &["remove"], &["publish"], &["clear", "nord"]] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_help_shows_a_theme_that_parses() {
        let line = HELP.lines().find(|line| line.trim().starts_with('{'));
        assert!(Theme::parse(line.expect("an example")).is_ok());
        assert!(is_built_in("openthrottle"));
    }
}
