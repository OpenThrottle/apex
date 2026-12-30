//! The themes this machine publishes (`themes.*`, plan 01a2c5ba): one JSON file each in
//! `<data dir>/themes/`, an image beside it under the same base name, and the machine's default.
//!
//! The folder is the store, and people and agents write in it, so it is watched. A file that does
//! not read as a theme (half written, or broken by an edit) keeps the theme as it last read, for as
//! long as this `otd` runs, and is reported with its error.
//!
//! The user's own themes are not here: they are each device's, in the app's `app-themes/`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use jsonrpsee::core::RpcResult;
use ot_api::domain::{ATTACHMENT_CHUNK_BYTES, AgentTier, MAX_INLINE_ATTACHMENT_BYTES, UnixMillis};
use ot_api::{
    ApiError, Base64Bytes, PublishedTheme, PublishedThemeFile, PublishedThemeImage,
    PublishedThemes, ThemeDefault, ThemeImageChunk, ThemeProblem,
};
use ot_file_drop::{ImageFormat, sniff};
use ot_file_index::DirWatcher;
use ot_themes::files::{
    MAX_THEME_IMAGE_BYTES, file_name, free_id, images_of, is_theme, with_extension,
};
use ot_themes::{MAX_THEME_BYTES, Theme, ThemeError, id_for_file, id_for_name, is_built_in};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::settings_file::{load_json, save_bytes, save_json};
use crate::{Caller, Service, pairing};

/// The folder's name, in the data folder.
const FOLDER: &str = "themes";
/// The default's file, in the data folder.
const DEFAULT_FILE: &str = "theme-default.json";
/// An editor's save is often several writes.
const DEBOUNCE: Duration = Duration::from_millis(150);
/// How much of an image's start tells what it is.
const SNIFFED: u64 = 32;

/// The default as it is saved. The revision outlives a cleared default, so the next is higher.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SavedDefault {
    id: Option<String>,
    revision: u64,
}

/// A theme as its file last read.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Kept {
    file: String,
    json: String,
    about: PublishedTheme,
}

/// What the folder holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Held {
    themes: Vec<Kept>,
    problems: Vec<ThemeProblem>,
    default: SavedDefault,
}

impl Held {
    fn get(&self, id: &str) -> Result<&Kept, ApiError> {
        self.themes
            .iter()
            .find(|kept| kept.about.id == id)
            .ok_or_else(|| ApiError::NotFound(format!("the published theme {id:?}")))
    }
}

#[derive(Debug)]
pub(crate) struct Themes {
    folder: PathBuf,
    default_file: PathBuf,
    /// Held while the folder is read or written, so two changes never overlap.
    held: Mutex<Held>,
    changed: watch::Sender<()>,
    watcher: Mutex<Option<DirWatcher>>,
}

impl Themes {
    /// Beside the database at `db`. The folder is read on first use.
    pub(crate) fn new(db: &Path) -> Self {
        let default_file = db.with_file_name(DEFAULT_FILE);
        Self {
            folder: db.with_file_name(FOLDER),
            held: Mutex::new(Held {
                default: load_json(&default_file, "default theme file"),
                ..Held::default()
            }),
            default_file,
            changed: watch::Sender::new(()),
            watcher: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Told whenever what `themes.list` returns changed.
    pub(crate) fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Tell every follower to look again.
    pub(crate) fn announce(&self) {
        self.changed.send_replace(());
    }

    /// Read the folder into `held`.
    fn reload(&self, held: &mut Held) {
        let (themes, problems) = read_folder(&self.folder, &held.themes);
        if themes != held.themes || problems != held.problems {
            for problem in &problems {
                if !held.problems.contains(problem) {
                    tracing::warn!(file = problem.file, error = problem.error, "themes: a file");
                }
            }
            held.themes = themes;
            held.problems = problems;
            self.announce();
        }
    }

    fn refreshed(&self) -> MutexGuard<'_, Held> {
        let mut held = self.held();
        self.reload(&mut held);
        held
    }

    /// Watch the folder, making it when it is not there.
    fn watch(self: &Arc<Self>) -> Result<(), String> {
        std::fs::create_dir_all(&self.folder).map_err(|err| err.to_string())?;
        let themes = Arc::downgrade(self);
        let watcher = DirWatcher::start_with_contents(&self.folder, DEBOUNCE, move || {
            if let Some(themes) = themes.upgrade() {
                drop(themes.refreshed());
            }
        })
        .map_err(|err| err.to_string())?;
        *self.watcher.lock().unwrap_or_else(PoisonError::into_inner) = Some(watcher);
        // What was written before the watcher was up.
        drop(self.refreshed());
        Ok(())
    }

    fn list(&self, machine: String) -> PublishedThemes {
        let held = self.refreshed();
        PublishedThemes {
            machine,
            themes: held.themes.iter().map(|kept| kept.about.clone()).collect(),
            problems: held.problems.clone(),
            default: held.default.id.clone().map(|id| ThemeDefault {
                id,
                revision: held.default.revision,
            }),
        }
    }

    pub(crate) fn read(&self, id: &str) -> Result<PublishedThemeFile, ApiError> {
        let held = self.refreshed();
        let kept = held.get(id)?;
        Ok(PublishedThemeFile {
            theme: kept.about.clone(),
            json: kept.json.clone(),
        })
    }

    pub(crate) fn image(&self, id: &str, offset: u64) -> Result<ThemeImageChunk, ApiError> {
        let missing = || ApiError::NotFound(format!("a background image of the theme {id:?}"));
        let file = {
            let held = self.held();
            held.get(id)?.about.image.clone().ok_or_else(missing)?.file
        };
        // As it is now, so a reader sees that it was replaced under it.
        let path = self.folder.join(&file);
        let image = read_image(&path, &file).map_err(ApiError::Invalid)?;
        let mut data = Vec::new();
        std::fs::File::open(&path)
            .and_then(|mut open| {
                open.seek(SeekFrom::Start(offset))?;
                open.take(ATTACHMENT_CHUNK_BYTES as u64)
                    .read_to_end(&mut data)
            })
            .map_err(|_| missing())?;
        Ok(ThemeImageChunk {
            image,
            offset,
            data: Base64Bytes(data),
        })
    }

    pub(crate) fn publish(
        &self,
        name: Option<&str>,
        json: &str,
        image: Option<&[u8]>,
    ) -> Result<PublishedTheme, ApiError> {
        let invalid = |err: ThemeError| ApiError::Invalid(err.to_string());
        let mut theme = Theme::parse(json).map_err(invalid)?;
        if let Some(name) = name {
            name.trim().clone_into(&mut theme.name);
        }
        // Read back, so a new name is held to the same rules as one in the file.
        let json = theme.to_json().map_err(invalid)?;
        let theme = Theme::parse(&json).map_err(invalid)?;
        let extension = image.map(image_extension).transpose()?;

        let mut held = self.refreshed();
        std::fs::create_dir_all(&self.folder).map_err(|err| not_written(FOLDER, &err))?;
        let names = file_names(&self.folder).map_err(|err| not_written(FOLDER, &err))?;
        let same = theme.name.to_lowercase();
        let file = held
            .themes
            .iter()
            .find(|kept| kept.about.name.to_lowercase() == same)
            .map_or_else(
                || {
                    file_name(&free_id(&id_for_name(&theme.name), |id| {
                        // An image with the name would become the new theme's.
                        held.get(id).is_ok()
                            || self.folder.join(file_name(id)).symlink_metadata().is_ok()
                            || !images_of(&names, &file_name(id)).is_empty()
                    }))
                },
                |kept| kept.file.clone(),
            );
        if let (Some(bytes), Some(extension)) = (image, extension) {
            let name = with_extension(&file, extension);
            save_bytes(&self.folder.join(&name), bytes).map_err(|err| not_written(&name, &err))?;
            for old in images_of(&names, &file) {
                // One name may be the other's in another case, on a disk that ignores case.
                if !old.eq_ignore_ascii_case(&name) {
                    remove(&self.folder, old)?;
                }
            }
        }
        save_bytes(&self.folder.join(&file), json.as_bytes())
            .map_err(|err| not_written(&file, &err))?;
        self.reload(&mut held);
        held.themes
            .iter()
            .find(|kept| kept.file == file)
            .map(|kept| kept.about.clone())
            .ok_or_else(|| ApiError::Internal(format!("{file} could not be read back")))
    }

    pub(crate) fn remove(&self, id: &str) -> Result<(), ApiError> {
        let mut held = self.refreshed();
        let file = held.get(id)?.file.clone();
        let names = file_names(&self.folder).map_err(|err| not_written(FOLDER, &err))?;
        // The theme's own file last: while it is there, all of this can be tried again.
        for image in images_of(&names, &file) {
            remove(&self.folder, image)?;
        }
        remove(&self.folder, &file)?;
        if held.default.id.as_deref() == Some(id) {
            self.save_default(&mut held, None, None)?;
        }
        self.reload(&mut held);
        Ok(())
    }

    pub(crate) fn set_default(&self, id: &str, now: UnixMillis) -> Result<ThemeDefault, ApiError> {
        let mut held = self.refreshed();
        if !is_built_in(id) {
            held.get(id)?;
        }
        let now = u64::try_from(now.0).unwrap_or_default();
        let revision = now.max(held.default.revision.saturating_add(1));
        self.save_default(&mut held, Some(id.to_owned()), Some(revision))?;
        Ok(ThemeDefault {
            id: id.to_owned(),
            revision,
        })
    }

    pub(crate) fn clear_default(&self) -> Result<(), ApiError> {
        self.save_default(&mut self.held(), None, None)
    }

    /// Without a `revision` the last one stays.
    fn save_default(
        &self,
        held: &mut Held,
        id: Option<String>,
        revision: Option<u64>,
    ) -> Result<(), ApiError> {
        let default = SavedDefault {
            id,
            revision: revision.unwrap_or(held.default.revision),
        };
        if default != held.default {
            save_json(&self.default_file, &default)
                .map_err(|err| not_written(DEFAULT_FILE, &err))?;
            held.default = default;
            self.announce();
        }
        Ok(())
    }
}

/// The themes of `folder` by name, and the files that cannot be used. `before` is what it held: a
/// file that no longer reads keeps its theme.
fn read_folder(folder: &Path, before: &[Kept]) -> (Vec<Kept>, Vec<ThemeProblem>) {
    let all = match file_names(folder) {
        Ok(all) => all,
        Err(err) => {
            let problem = ThemeProblem {
                file: FOLDER.to_owned(),
                error: err.to_string(),
            };
            return (before.to_vec(), vec![problem]);
        }
    };
    let mut files: Vec<&String> = all.iter().filter(|name| is_theme(name)).collect();
    // A file named as its id has it for good; the others take what is left, in name order.
    files.sort_by_key(|file| (**file != file_name(&id_for_file(file)), (*file).clone()));
    let last: BTreeMap<&str, &Kept> = before
        .iter()
        .map(|kept| (kept.file.as_str(), kept))
        .collect();
    let (mut themes, mut problems, mut ids) = (Vec::new(), Vec::new(), BTreeSet::new());
    for file in files {
        let read = read_theme(&folder.join(file));
        let mut kept = match read {
            Ok((theme, json)) => Kept {
                file: file.clone(),
                about: PublishedTheme {
                    id: String::new(),
                    light: theme.light.is_some(),
                    dark: theme.dark.is_some(),
                    has_css: theme.css.is_some_and(|css| !css.trim().is_empty()),
                    version: pairing::sha256_hex(&json),
                    name: theme.name,
                    image: None,
                },
                json,
            },
            Err(error) => {
                problems.push(ThemeProblem {
                    file: file.clone(),
                    error,
                });
                match last.get(file.as_str()) {
                    Some(kept) => (*kept).clone(),
                    None => continue,
                }
            }
        };
        kept.about.id = free_id(&id_for_file(file), |id| ids.contains(id));
        ids.insert(kept.about.id.clone());
        kept.about.image = images_of(&all, file).first().and_then(|name| {
            read_image(&folder.join(name), name)
                .map_err(|error| {
                    problems.push(ThemeProblem {
                        file: (*name).clone(),
                        error,
                    });
                })
                .ok()
        });
        themes.push(kept);
    }
    themes.sort_by_cached_key(|kept| (kept.about.name.to_lowercase(), kept.about.id.clone()));
    (themes, problems)
}

/// The names of the folder's files; hidden ones are left out.
fn file_names(folder: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.starts_with('.') && !entry.path().is_dir() {
            files.push(name);
        }
    }
    files.sort_unstable();
    Ok(files)
}

fn read_theme(path: &Path) -> Result<(Theme, String), String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_THEME_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|err| err.to_string())?;
    let text = String::from_utf8(bytes).map_err(|_| "the file is not UTF-8 text".to_owned())?;
    let theme = Theme::parse(&text).map_err(|err| err.to_string())?;
    let json = theme.to_json().map_err(|err| err.to_string())?;
    Ok((theme, json))
}

fn read_image(path: &Path, name: &str) -> Result<PublishedThemeImage, String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let about = file.metadata().map_err(|err| err.to_string())?;
    if about.len() > MAX_THEME_IMAGE_BYTES as u64 {
        return Err("a background image can be at most 16 MB".to_owned());
    }
    let mut start = Vec::new();
    file.take(SNIFFED)
        .read_to_end(&mut start)
        .map_err(|err| err.to_string())?;
    let mime = match extension_of(&start) {
        Some("jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some(_) => "image/webp",
        None => return Err("this is not a JPEG, PNG or WebP image".to_owned()),
    };
    let written = about
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    Ok(PublishedThemeImage {
        file: name.to_owned(),
        mime: mime.to_owned(),
        size: about.len(),
        version: format!("{}-{}", about.len(), written.as_nanos()),
    })
}

fn extension_of(bytes: &[u8]) -> Option<&'static str> {
    match sniff(bytes)? {
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Png => Some("png"),
        ImageFormat::Webp => Some("webp"),
        _ => None,
    }
}

fn image_extension(bytes: &[u8]) -> Result<&'static str, ApiError> {
    if bytes.len() > MAX_INLINE_ATTACHMENT_BYTES {
        return Err(ApiError::Invalid(
            "a published background image can be at most 10 MiB".to_owned(),
        ));
    }
    extension_of(bytes)
        .ok_or_else(|| ApiError::Invalid("the image is not a JPEG, PNG or WebP".to_owned()))
}

fn not_written(what: &str, err: &std::io::Error) -> ApiError {
    ApiError::Internal(format!("{what} could not be written: {err}"))
}

fn remove(folder: &Path, file: &str) -> Result<(), ApiError> {
    match std::fs::remove_file(folder.join(file)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(ApiError::Internal(format!(
            "{file} could not be deleted: {err}"
        ))),
        _ => Ok(()),
    }
}

impl Service {
    /// Keep the published themes current with their folder. Call once, inside a runtime; without it
    /// the folder is read when a client asks.
    pub fn watch_themes(&self) {
        let themes = Arc::clone(&self.themes);
        tokio::task::spawn_blocking(move || {
            if let Err(error) = themes.watch() {
                tracing::warn!(error, "themes: could not watch the folder");
            }
        });
    }

    pub(crate) async fn published_themes(&self) -> RpcResult<PublishedThemes> {
        let machine = self.environment().await?.name;
        self.themes_blocking(move |themes| Ok(themes.list(machine)))
            .await
    }

    /// `work` on the themes, which reads or writes files.
    pub(crate) async fn themes_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Themes) -> Result<T, ApiError> + Send + 'static,
    ) -> RpcResult<T> {
        let themes = Arc::clone(&self.themes);
        tokio::task::spawn_blocking(move || work(&themes))
            .await
            .map_err(|err| ApiError::Internal(err.to_string()))?
            .map_err(Into::into)
    }

    pub(crate) fn theme_reader(&self) -> RpcResult<()> {
        if matches!(self.caller, Caller::Anonymous) {
            return Err(ApiError::Forbidden("not authenticated".to_owned()).into());
        }
        Ok(())
    }

    /// Who may change the published themes and the default: a local client, an agent with full
    /// access, or a device with `admin`. The method lists ([`crate::agent`]) already say so; this
    /// is the second lock.
    pub(crate) fn theme_writer(&self, what: &str) -> RpcResult<()> {
        match self.caller {
            Caller::Local
            | Caller::Device(_)
            | Caller::Agent {
                tier: AgentTier::Full,
                ..
            } => Ok(()),
            Caller::Agent { .. } => Err(ApiError::Forbidden(format!(
                "only an agent with full access may {what}"
            ))
            .into()),
            Caller::Anonymous => Err(ApiError::Forbidden("not authenticated".to_owned()).into()),
        }
    }
}
