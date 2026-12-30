//! The themes this machine's `otd` publishes (plan 01a2c5ba decisions 9, 11 and 12), as a device
//! holds them: read as they change, added to the catalogue under ids of their own, and never stored.
//! What the device keeps is in [`AppearancePrefs`]: the last default it switched to, and which CSS its
//! user allowed.
//!
//! A theme's own CSS could hide or disguise a permission card, and an agent may have published it. So
//! it is held until the user allows that exact text on this device ([`AppearancePrefs::held_css`]).
//! Everything that applies a theme's CSS or copies it asks there first.

use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::appearance::AppearancePrefs;
use crate::client::{AppClient, FailureKind};
use crate::theme_catalogue::{CatalogueTheme, ThemeCatalogue, has_css};
use crate::theme_image::ThemeImage;
use crate::theme_library::BrokenTheme;
use crate::themes::Theme;
use crate::toasts::Platform;

/// What a published theme's id begins with on a device. No id of the user's own themes has two
/// dashes in a row, so the two never meet.
pub const ID_PREFIX: &str = "otd--";
/// How long an image may take to arrive.
const IMAGE_TIMEOUT: Duration = Duration::from_secs(120);
/// How often an image that is replaced while it is read is started again.
const IMAGE_TRIES: usize = 3;
/// How many allowed texts are remembered.
const ALLOWED_CSS: usize = 100;

/// One published theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineTheme {
    /// Its id in the catalogue: [`ID_PREFIX`] and the id `otd` has.
    pub id: String,
    about: ot_client::PublishedTheme,
    theme: Theme,
    image: Option<ThemeImage>,
}

/// The theme the machine asks its desktop clients to switch to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineDefault {
    /// In the catalogue.
    pub id: String,
    pub revision: u64,
}

/// What the machine publishes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MachineThemes {
    pub machine: String,
    themes: Vec<MachineTheme>,
    /// Files of its themes folder that cannot be used as they are.
    pub problems: Vec<BrokenTheme>,
    pub default: Option<MachineDefault>,
}

impl MachineThemes {
    /// Add the themes to `catalogue`, after the ones it has.
    pub fn add_to(&self, catalogue: &mut ThemeCatalogue) {
        for own in &self.themes {
            catalogue.add_published(&own.id, &own.theme, own.image.clone(), &self.machine);
        }
    }
}

/// A published theme's card, beside what every card has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineCardView {
    pub id: String,
    pub label: String,
    pub machine: String,
    /// Its own CSS, while it waits for the user.
    pub held_css: Option<String>,
}

fn css_hash(css: &str) -> String {
    Sha256::digest(css.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

impl AppearancePrefs {
    /// The CSS of `theme` that is not applied because the user has not allowed that exact text on
    /// this device. None for a theme that is not published, or has no CSS.
    #[must_use]
    pub fn held_css<'a>(&self, theme: &'a CatalogueTheme) -> Option<&'a str> {
        theme.machine()?;
        let css = theme.theme().css.as_deref()?;
        (has_css(theme.theme()) && !self.allowed_css.contains(&css_hash(css))).then_some(css)
    }

    /// The user allowed `css`, as it was shown to them, on this device.
    #[must_use]
    pub fn with_css_allowed(mut self, css: &str) -> Self {
        let hash = css_hash(css);
        self.allowed_css.retain(|allowed| *allowed != hash);
        self.allowed_css.push(hash);
        let over = self.allowed_css.len().saturating_sub(ALLOWED_CSS);
        self.allowed_css.drain(..over);
        self
    }

    /// Switched to the machine's default, unless this device already switched to that revision (or a
    /// later one): what the user chose since stays. A theme that is not here yet waits.
    #[must_use]
    pub fn with_machine_default(
        self,
        catalogue: &ThemeCatalogue,
        default: &MachineDefault,
    ) -> Self {
        if default.revision <= self.theme_revision || catalogue.get(&default.id).is_none() {
            return self;
        }
        let mut prefs = self.with_theme(catalogue, &default.id);
        prefs.theme_revision = default.revision;
        prefs
    }

    /// The published themes of `catalogue`, for their cards.
    #[must_use]
    pub fn machine_cards(&self, catalogue: &ThemeCatalogue) -> Vec<MachineCardView> {
        catalogue
            .themes()
            .iter()
            .filter_map(|theme| {
                Some(MachineCardView {
                    id: theme.id.clone(),
                    label: theme.label.clone(),
                    machine: theme.machine()?.to_owned(),
                    held_css: self.held_css(theme).map(str::to_owned),
                })
            })
            .collect()
    }
}

fn lock(kept: &Mutex<MachineThemes>) -> std::sync::MutexGuard<'_, MachineThemes> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Follow what `client`'s machine publishes until the connection ends, handing it to `platform`.
/// `kept` is what it was handed last, over connections: nothing is taken back while there is none.
pub(crate) async fn follow<C: AppClient>(
    client: Arc<C>,
    platform: Arc<dyn Platform>,
    kept: Arc<Mutex<MachineThemes>>,
) {
    let mut lists = match client.subscribe_themes().await {
        Ok(lists) => lists,
        Err(failure) => {
            // An `otd` from before this has none. A lost connection is the status follow's to report.
            if failure.kind == FailureKind::MethodNotFound {
                *lock(&kept) = MachineThemes::default();
                platform.machine_themes(MachineThemes::default());
            }
            return;
        }
    };
    while let Some(mut list) = lists.recv().await {
        while let Ok(newer) = lists.try_recv() {
            list = newer;
        }
        let before = lock(&kept).clone();
        let now = read(&client, list, &before).await;
        *lock(&kept) = now.clone();
        platform.machine_themes(now);
    }
}

/// `list` with its themes' files. One that cannot be read now stays as it is in `before`.
async fn read<C: AppClient>(
    client: &Arc<C>,
    list: ot_client::PublishedThemes,
    before: &MachineThemes,
) -> MachineThemes {
    let mut themes = Vec::with_capacity(list.themes.len());
    for about in list.themes {
        let id = format!("{ID_PREFIX}{}", about.id);
        let old = before.themes.iter().find(|old| old.id == id);
        let mut own = match old.filter(|old| old.about.version == about.version) {
            Some(same) => MachineTheme {
                about,
                ..same.clone()
            },
            None => match read_theme(client, &about.id).await {
                Ok((about, theme)) => MachineTheme {
                    id,
                    about,
                    theme,
                    image: None,
                },
                Err(error) => {
                    tracing::warn!(theme = about.id, error, "a published theme was not read");
                    themes.extend(old.cloned());
                    continue;
                }
            },
        };
        own.image = image(client, &own.about, old.and_then(|old| old.image.as_ref()));
        themes.push(own);
    }
    MachineThemes {
        machine: list.machine,
        themes,
        problems: list
            .problems
            .into_iter()
            .map(|problem| BrokenTheme {
                file: problem.file,
                error: problem.error,
            })
            .collect(),
        default: list.default.map(|default| MachineDefault {
            id: if crate::themes::is_built_in(&default.id) {
                default.id
            } else {
                format!("{ID_PREFIX}{}", default.id)
            },
            revision: default.revision,
        }),
    }
}

async fn read_theme<C: AppClient>(
    client: &Arc<C>,
    id: &str,
) -> Result<(ot_client::PublishedTheme, Theme), String> {
    let file = client
        .theme_read(id.to_owned())
        .await
        .map_err(|failure| failure.message)?;
    // Parsed here too: this device does not take the machine's word for what a theme may hold.
    let theme = Theme::parse(&file.json).map_err(|err| err.to_string())?;
    Ok((file.theme, theme))
}

/// The theme's image, whose bytes are asked for when it is first drawn: a phone does not fetch the
/// images of themes it is not in. `old` is used again when it is the same one and here already.
fn image<C: AppClient>(
    client: &Arc<C>,
    about: &ot_client::PublishedTheme,
    old: Option<&ThemeImage>,
) -> Option<ThemeImage> {
    let stored = about.image.as_ref()?;
    let runtime = tokio::runtime::Handle::current();
    let (client, id) = (Arc::clone(client), about.id.clone());
    let image = ThemeImage::later(
        &about.id,
        &stored.file,
        &stored.version,
        &stored.mime,
        move || {
            let (done, arrived) = std::sync::mpsc::channel();
            let (client, id) = (Arc::clone(&client), id.clone());
            runtime.spawn(async move {
                let _ = done.send(download(&*client, &id).await);
            });
            arrived
                .recv_timeout(IMAGE_TIMEOUT)
                .unwrap_or_else(|_| Err("it did not arrive in time".to_owned()))
        },
    )?;
    Some(match old {
        Some(old) if *old == image && old.is_loaded() => old.clone(),
        _ => image,
    })
}

async fn download<C: AppClient>(client: &C, id: &str) -> Result<Vec<u8>, String> {
    'again: for _ in 0..IMAGE_TRIES {
        let mut bytes = Vec::new();
        let mut first = None;
        loop {
            let offset = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            let chunk = client
                .theme_image(id.to_owned(), offset)
                .await
                .map_err(|failure| failure.message)?;
            if *first.get_or_insert_with(|| chunk.image.clone()) != chunk.image {
                continue 'again;
            }
            bytes.extend_from_slice(&chunk.data.0);
            if chunk.data.0.is_empty() || bytes.len() as u64 >= chunk.image.size {
                return Ok(bytes);
            }
            if bytes.len() > crate::theme_image::MAX_THEME_IMAGE_BYTES {
                return Err("it is over 16 MB".to_owned());
            }
        }
    }
    Err("it kept changing while it was read".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{Demo, MemoryDaemon};
    use crate::theme_catalogue::ThemeSide;
    use crate::theme_editor::ThemeDraft;

    const CSS: &str = ".x { color: red }";

    fn theme(name: &str, canvas: &str, css: &str) -> String {
        serde_json::json!({
            "name": name, "appearance": "dark", "canvas": canvas, "accent": "#FFAA00", "css": css,
        })
        .to_string()
    }

    async fn held(daemon: &Arc<MemoryDaemon>, before: &MachineThemes) -> MachineThemes {
        let mut lists = daemon.subscribe_themes().await.expect("a stream");
        let list = lists.recv().await.expect("the list");
        read(daemon, list, before).await
    }

    fn catalogue(themes: &MachineThemes) -> ThemeCatalogue {
        let mut catalogue = ThemeCatalogue::built_in().clone();
        themes.add_to(&mut catalogue);
        catalogue
    }

    #[tokio::test]
    async fn a_published_theme_joins_the_catalogue_and_follows_its_edits() {
        let daemon = Arc::new(MemoryDaemon::new(Demo::default()));
        daemon.publish_theme("dusk", &theme("Dusk", "#101820", ""), None);
        let first = held(&daemon, &MachineThemes::default()).await;
        let prefs = AppearancePrefs::default().with_theme(&catalogue(&first), "otd--dusk");
        assert_eq!(prefs.dark_theme, "otd--dusk");
        assert_eq!(prefs.light_theme, "openthrottle", "it has no light side");
        let surface = |themes: &MachineThemes| {
            let catalogue = catalogue(themes);
            let shown = catalogue.resolve(&prefs.dark_theme, ThemeSide::Dark);
            shown
                .and_then(|theme| theme.color(ThemeSide::Dark, "surface"))
                .map(str::to_owned)
        };
        assert_eq!(surface(&first).as_deref(), Some("#101820"));

        daemon.publish_theme("dusk", &theme("Dusk", "#203040", ""), None);
        let edited = held(&daemon, &first).await;
        assert_eq!(surface(&edited).as_deref(), Some("#203040"));
        assert_eq!(
            catalogue(&edited)
                .get("otd--dusk")
                .and_then(|t| t.machine()),
            Some(edited.machine.as_str())
        );

        // Its file cannot be read on this device: it stays as it was.
        daemon.publish_theme("dusk", "{", None);
        assert_eq!(surface(&held(&daemon, &edited).await), surface(&edited));

        // Gone: the choice stays, and says whose theme it is.
        daemon.remove_theme("dusk");
        let gone = held(&daemon, &edited).await;
        let page = prefs.page(&catalogue(&gone), crate::TextScale::default());
        assert_eq!(
            page.theme_sides[1].missing.as_deref(),
            Some("dusk, published by otd, is not available")
        );
    }

    #[test]
    fn a_default_switches_a_device_once_and_a_later_choice_stays() {
        let catalogue = ThemeCatalogue::built_in();
        let default = |id: &str, revision| MachineDefault {
            id: id.to_owned(),
            revision,
        };
        let nord = default("nord", 10);
        let switched = AppearancePrefs::default().with_machine_default(catalogue, &nord);
        assert_eq!(
            (&*switched.light_theme, &*switched.dark_theme),
            ("nord", "nord")
        );
        // The user's own choice, through a restart and a reconnect that brings the same default.
        let chosen = switched.with_theme(catalogue, "dracula");
        let restarted = AppearancePrefs::from_json(&chosen.to_json());
        assert_eq!(restarted, chosen);
        assert_eq!(
            restarted.clone().with_machine_default(catalogue, &nord),
            chosen
        );
        // Set again, or another one, while it was away.
        let again = restarted.with_machine_default(catalogue, &default("nord", 11));
        assert_eq!((&*again.dark_theme, again.theme_revision), ("nord", 11));
        // Not here yet: it is not used up.
        let waiting = again
            .clone()
            .with_machine_default(catalogue, &default("otd--dusk", 12));
        assert_eq!(waiting, again);
    }

    #[tokio::test]
    async fn published_css_waits_for_the_user_and_again_once_it_changed() {
        let daemon = Arc::new(MemoryDaemon::new(Demo::default()));
        daemon.publish_theme("dusk", &theme("Dusk", "#101820", CSS), None);
        let first = held(&daemon, &MachineThemes::default()).await;
        let themes = catalogue(&first);
        let prefs = AppearancePrefs::default().with_theme(&themes, "otd--dusk");
        let applied = |prefs: &AppearancePrefs, themes: &ThemeCatalogue| {
            prefs.custom_css(themes, ThemeSide::Dark)
        };
        assert_eq!(applied(&prefs, &themes), "");
        assert_eq!(
            prefs.machine_cards(&themes)[0].held_css.as_deref(),
            Some(CSS)
        );
        // The colours are there at once, and the CSS of neither side is.
        assert!(prefs.view(&themes).theme_css.contains("#101820"));

        let prefs = prefs.with_css_allowed(CSS);
        assert_eq!(applied(&prefs, &themes), CSS);
        assert_eq!(prefs.machine_cards(&themes)[0].held_css, None);
        // On this device for good.
        let prefs = AppearancePrefs::from_json(&prefs.to_json());
        assert_eq!(applied(&prefs, &themes), CSS);

        daemon.publish_theme("dusk", &theme("Dusk", "#101820", ".y {}"), None);
        let themes = catalogue(&held(&daemon, &first).await);
        assert_eq!(applied(&prefs, &themes), "");
        assert_eq!(
            prefs.machine_cards(&themes)[0].held_css.as_deref(),
            Some(".y {}")
        );
        // A copy is the device's own theme, so it must not carry what was not allowed.
        let theme = themes.get("otd--dusk").expect("it is there").without_css();
        let copy = ThemeDraft::duplicate(&theme, &themes, ThemeSide::Dark);
        assert_eq!(copy.theme().css, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_image_is_fetched_when_it_is_asked_for_and_kept() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(3_000_000, 7);
        let daemon = Arc::new(MemoryDaemon::new(Demo::default()));
        daemon.publish_theme("dusk", &theme("Dusk", "#101820", CSS), Some(png.clone()));
        let first = held(&daemon, &MachineThemes::default()).await;
        let image = first.themes[0].image.clone().expect("an image");
        assert!(!image.is_loaded());
        let fetched = image.clone();
        let bytes = tokio::task::spawn_blocking(move || fetched.bytes())
            .await
            .expect("no panic");
        assert_eq!(bytes.as_deref(), Ok(&*png));
        // The same one again, on another connection, without asking for it again.
        let again = held(&daemon, &first).await;
        assert!(
            again.themes[0]
                .image
                .as_ref()
                .is_some_and(ThemeImage::is_loaded)
        );
        // While the CSS waits, the app draws the image itself.
        let themes = catalogue(&first);
        let prefs = AppearancePrefs::default().with_theme(&themes, "otd--dusk");
        let by_css = |prefs: &AppearancePrefs| {
            let look = prefs.theme_image_look(&themes, ThemeSide::Dark);
            look.map(|look| look.by_css)
        };
        assert_eq!(by_css(&prefs), Some(false));
        assert_eq!(by_css(&prefs.with_css_allowed(CSS)), Some(true));
    }
}
