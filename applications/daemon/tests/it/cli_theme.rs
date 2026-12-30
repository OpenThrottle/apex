//! `ot theme` (plan 01a2c5ba): the real `ot` against a real `otd`, with the app's own client connected
//! to it, following what the machine publishes as a desktop app does.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ot_app_core::driver::{self, Options, Source, ViewSink};
use ot_app_core::published_themes::MachineThemes;
use ot_app_core::{AppView, AppearancePrefs, Platform, ThemeCatalogue};

use crate::common::{self, Daemon, Timing};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};
const DUSK: &str = r##"{"name":"Dusk","appearance":"dark","canvas":"#101820","accent":"#FFAA00","css":"[data-slot=\"button\"] { border-radius: 0 }"}"##;

/// What the app's window does with the machine's themes, without a window.
#[derive(Default)]
struct Desktop {
    prefs: Mutex<AppearancePrefs>,
    seen: Mutex<Option<MachineThemes>>,
}

impl Platform for Desktop {
    fn copy_text(&self, _text: &str) {}
    fn open_url(&self, _url: &str) {}
    fn machine_themes(&self, themes: MachineThemes) {
        let mut catalogue = ThemeCatalogue::built_in().clone();
        themes.add_to(&mut catalogue);
        let mut prefs = self.prefs.lock().expect("the prefs");
        if let Some(default) = &themes.default {
            *prefs = prefs.clone().with_machine_default(&catalogue, default);
        }
        *self.seen.lock().expect("the themes") = Some(themes);
    }
}

impl ViewSink for Desktop {
    fn render(&self, _view: AppView) {}
}

impl Desktop {
    /// The dark theme, once the machine's themes are as `wanted`.
    async fn dark_theme(&self, wanted: impl Fn(&MachineThemes) -> bool) -> anyhow::Result<String> {
        for _ in 0..1000 {
            let there = self
                .seen
                .lock()
                .expect("the themes")
                .as_ref()
                .is_some_and(&wanted);
            if there {
                return Ok(self.prefs.lock().expect("the prefs").dark_theme.clone());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        anyhow::bail!("the themes never came")
    }
}

struct Ot<'a>(&'a Daemon);

impl Ot<'_> {
    async fn run(&self, args: &[&str]) -> anyhow::Result<(bool, String)> {
        let out = tokio::process::Command::new(common::bins::ot()?)
            .arg("theme")
            .args(args)
            .arg("--socket")
            .arg(&self.0.socket)
            .env_remove("OTD_SOCKET")
            .env_remove("OTD_DB")
            .env("OT_CALL_TIMEOUT_MS", "30000")
            .stdin(std::process::Stdio::null())
            .output()
            .await?;
        let done = out.status.success();
        let said = if done { out.stdout } else { out.stderr };
        Ok((done, String::from_utf8_lossy(&said).into_owned()))
    }

    async fn ok(&self, args: &[&str]) -> anyhow::Result<String> {
        let (done, said) = self.run(args).await?;
        anyhow::ensure!(done, "ot theme {args:?}: {said}");
        Ok(said)
    }

    async fn err(&self, args: &[&str]) -> anyhow::Result<String> {
        let (done, said) = self.run(args).await?;
        anyhow::ensure!(!done, "ot theme {args:?} worked: {said}");
        Ok(said)
    }
}

#[tokio::test]
async fn a_published_theme_set_as_the_default_switches_a_connected_app() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let ot = Ot(&otd);
    let write = |name: &str, bytes: &[u8]| -> anyhow::Result<String> {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes)?;
        Ok(path.display().to_string())
    };

    let desktop = Arc::new(Desktop::default());
    let (platform, sink): (Arc<dyn Platform>, Arc<dyn ViewSink>) =
        (desktop.clone(), desktop.clone());
    let source = Source::Daemon {
        socket: otd.socket.clone(),
    };
    let options = Options {
        platform: Some(platform),
        appearance_commands: true,
        ..Options::default()
    };
    let _app = driver::spawn(source, options, sink);
    let first = desktop.dark_theme(|_| true).await?;
    anyhow::ensure!(first == "openthrottle", "{first}");

    // Published, with an image, but not switched to yet.
    let theme = write("mine.json", DUSK.as_bytes())?;
    let image = write("sky.bin", b"\x89PNG\r\n\x1a\nrest")?;
    let said = ot.ok(&["publish", &theme, "--image", &image]).await?;
    anyhow::ensure!(
        said.contains("Published Dusk as dusk (dark only)"),
        "{said}"
    );
    anyhow::ensure!(said.contains("until you allow it"), "{said}");
    let list = ot.ok(&["list"]).await?;
    for part in [
        "published, dark only, with CSS, with an image",
        "  nord ",
        "No default",
    ] {
        anyhow::ensure!(list.contains(part), "{part}: {list}");
    }

    let said = ot.ok(&["set", "dusk"]).await?;
    anyhow::ensure!(said.contains("The default theme is dusk"), "{said}");
    let now = desktop
        .dark_theme(|themes| themes.default.is_some())
        .await?;
    anyhow::ensure!(now == "otd--dusk", "{now}");
    let list = ot.ok(&["list"]).await?;
    anyhow::ensure!(list.contains("* dusk"), "{list}");
    let json: serde_json::Value = serde_json::from_str(&ot.ok(&["list", "--json"]).await?)?;
    anyhow::ensure!(json["default"]["id"] == "dusk", "{json}");
    anyhow::ensure!(json["builtIn"][0]["id"] == "openthrottle", "{json}");

    // What is shown can be published again; with no id it is the default.
    let shown = ot.ok(&["show"]).await?;
    anyhow::ensure!(shown == ot.ok(&["show", "dusk"]).await?);
    let again = write("again.json", shown.as_bytes())?;
    ot.ok(&["publish", &again]).await?;
    anyhow::ensure!(ot.ok(&["show", "dusk"]).await? == shown);
    let nord = ot.ok(&["show", "nord"]).await?;
    anyhow::ensure!(
        nord.contains("\"light\"") && nord.contains("\"dark\""),
        "{nord}"
    );

    // Cleared: no default, and the app stays as it is.
    ot.ok(&["clear"]).await?;
    let still = desktop
        .dark_theme(|themes| themes.default.is_none())
        .await?;
    anyhow::ensure!(still == "otd--dusk", "{still}");
    let none = ot.err(&["show"]).await?;
    anyhow::ensure!(none.contains("no default theme"), "{none}");

    // A built-in one, which is the way back too.
    ot.ok(&["set", "nord"]).await?;
    let now = desktop
        .dark_theme(|themes| themes.default.is_some())
        .await?;
    anyhow::ensure!(now == "nord", "{now}");
    ot.ok(&["remove", "dusk"]).await?;
    anyhow::ensure!(!ot.ok(&["list"]).await?.contains("dusk"));

    for (args, says) in [
        (&["remove", "nord"][..], "comes with the app"),
        (&["remove", "dusk"], "`ot theme list` shows the ids"),
        (&["set", "dusk"], "`ot theme list` shows the ids"),
        (&["show", "dusk"], "`ot theme list` shows the ids"),
    ] {
        let said = ot.err(args).await?;
        anyhow::ensure!(said.contains(says), "{args:?}: {said}");
    }
    otd.kill9().await
}

#[tokio::test]
async fn a_file_that_is_no_theme_is_refused_by_key_or_line() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let ot = Ot(&otd);
    let path = dir.path().join("bad.json");
    let file = path.display().to_string();
    for (text, says) in [
        ("{\n\"name\": }", "line 2"),
        (
            r##"{"name":"X","light":{"colors":{"surface":"#FFFFFF","tone-active":"#0088FF","text":"red"}}}"##,
            "`light.colors.text`",
        ),
        (
            r##"{"name":"X","appearance":"dark","canvas":"#101820","accent":"#FFAA00","css":"a {}\n@import 'x';"}"##,
            "line 2",
        ),
    ] {
        std::fs::write(&path, text)?;
        let said = ot.err(&["publish", &file]).await?;
        anyhow::ensure!(said.contains(says) && said.contains("bad.json"), "{said}");
    }
    std::fs::write(&path, DUSK)?;
    let said = ot.err(&["publish", &file, "--image", &file]).await?;
    anyhow::ensure!(said.contains("not a JPEG, PNG or WebP"), "{said}");
    anyhow::ensure!(ot.ok(&["list"]).await?.contains("No default"));
    otd.kill9().await
}
