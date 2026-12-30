//! The demo daemon's published themes: none, until a test publishes one.

use ot_client::domain::ATTACHMENT_CHUNK_BYTES;
use ot_client::{
    Base64Bytes, PublishedTheme, PublishedThemeFile, PublishedThemeImage, PublishedThemes,
    ThemeDefault, ThemeImageChunk,
};
use tokio::sync::mpsc;

use super::MemoryDaemon;
use crate::client::{ClientFailure, FailureKind, Fallible, ThemesStream};
use crate::themes::Theme;

#[derive(Debug)]
struct Published {
    file: PublishedThemeFile,
    image: Vec<u8>,
}

#[derive(Debug, Default)]
pub(super) struct Themes {
    themes: Vec<Published>,
    default: Option<ThemeDefault>,
    /// How many times one was published, for versions.
    count: u64,
    followers: Vec<mpsc::UnboundedSender<PublishedThemes>>,
}

impl Themes {
    fn list(&self) -> PublishedThemes {
        PublishedThemes {
            machine: "demo".to_owned(),
            themes: self
                .themes
                .iter()
                .map(|own| own.file.theme.clone())
                .collect(),
            problems: Vec::new(),
            default: self.default.clone(),
        }
    }

    fn announce(&mut self) {
        let list = self.list();
        self.followers
            .retain(|follower| follower.send(list.clone()).is_ok());
    }

    fn get(&self, id: &str) -> Fallible<&Published> {
        self.themes
            .iter()
            .find(|own| own.file.theme.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "theme not found"))
    }
}

impl MemoryDaemon {
    fn themes(&self) -> std::sync::MutexGuard<'_, Themes> {
        self.inner
            .themes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Publish `json` as `id`, in place of any before it. It is not checked.
    pub fn publish_theme(&self, id: &str, json: &str, image: Option<Vec<u8>>) {
        let mut themes = self.themes();
        themes.count += 1;
        let version = themes.count.to_string();
        let theme = Theme::parse(json).ok();
        let theme = theme.as_ref();
        let own = Published {
            file: PublishedThemeFile {
                theme: PublishedTheme {
                    id: id.to_owned(),
                    name: theme.map_or_else(|| id.to_owned(), |theme| theme.name.clone()),
                    light: theme.is_some_and(|theme| theme.light.is_some()),
                    dark: theme.is_some_and(|theme| theme.dark.is_some()),
                    has_css: theme.is_some_and(|theme| theme.css.is_some()),
                    version: version.clone(),
                    image: image.as_ref().map(|image| PublishedThemeImage {
                        file: format!("{id}.png"),
                        mime: "image/png".to_owned(),
                        size: image.len() as u64,
                        version,
                    }),
                },
                json: json.to_owned(),
            },
            image: image.unwrap_or_default(),
        };
        themes.themes.retain(|other| other.file.theme.id != id);
        themes.themes.push(own);
        themes.announce();
    }

    pub fn remove_theme(&self, id: &str) {
        let mut themes = self.themes();
        themes.themes.retain(|own| own.file.theme.id != id);
        themes.announce();
    }

    pub fn set_default_theme(&self, id: &str, revision: u64) {
        let mut themes = self.themes();
        themes.default = Some(ThemeDefault {
            id: id.to_owned(),
            revision,
        });
        themes.announce();
    }

    pub(super) fn subscribe_themes_now(&self) -> ThemesStream {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut themes = self.themes();
        let _ = tx.send(themes.list());
        themes.followers.push(tx);
        rx
    }

    pub(super) fn theme_read_now(&self, id: &str) -> Fallible<PublishedThemeFile> {
        Ok(self.themes().get(id)?.file.clone())
    }

    pub(super) fn theme_image_now(&self, id: &str, offset: u64) -> Fallible<ThemeImageChunk> {
        let themes = self.themes();
        let own = themes.get(id)?;
        let image = own.file.theme.image.clone();
        let image =
            image.ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "no such image"))?;
        let from = usize::try_from(offset).unwrap_or(usize::MAX);
        let data = own.image.iter().skip(from).take(ATTACHMENT_CHUNK_BYTES);
        Ok(ThemeImageChunk {
            image,
            offset,
            data: Base64Bytes(data.copied().collect()),
        })
    }
}
