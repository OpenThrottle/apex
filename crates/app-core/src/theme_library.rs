//! The user's own themes on this device (plan 01a2c5ba decision 9): one JSON file each in
//! `app-themes/`, beside the prefs file. The folder is the store: a [`ThemeLibrary`] is what it held
//! when it was read, and every change is written there first.
//!
//! A theme's id comes from its file's name, not from its name, so renaming a theme keeps it chosen.
//! A file that is not a theme is listed with its error and is never changed or deleted.
//!
//! A theme's background image is a file beside its own, with the same base name ([`ThemeImage`]). It
//! goes where the theme does: saved with it, copied with a duplicate and deleted with it.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ot_themes::files::{file_name, free_id, images_of, is_theme, with_extension};
use ot_themes::{MAX_THEME_BYTES, Theme, ThemeError, id_for_file, id_for_name};

use crate::theme_catalogue::ThemeCatalogue;
use crate::theme_image::ThemeImage;

/// The folder's name.
pub const THEMES_FOLDER: &str = "app-themes";

/// One of the user's themes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnTheme {
    pub id: String,
    /// The file's name in the folder.
    pub file: String,
    pub theme: Theme,
    /// Its background image.
    pub image: Option<ThemeImage>,
}

/// A file of the folder that could not be read as a theme, or as the image of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenTheme {
    pub file: String,
    pub error: String,
}

/// What the folder holds. The default has no folder, so nothing can be saved in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeLibrary {
    folder: Option<PathBuf>,
    themes: Vec<OwnTheme>,
    broken: Vec<BrokenTheme>,
}

impl ThemeLibrary {
    /// Read `folder`. One that does not exist yet is empty.
    #[must_use]
    pub fn load(folder: &Path) -> Self {
        let mut library = Self {
            folder: Some(folder.to_owned()),
            ..Self::default()
        };
        let all = match file_names(folder) {
            Ok(all) => all,
            Err(err) => {
                library.broken.push(BrokenTheme {
                    file: THEMES_FOLDER.to_owned(),
                    error: err.to_string(),
                });
                return library;
            }
        };
        let mut files: Vec<String> = all.iter().filter(|name| is_theme(name)).cloned().collect();
        // A file named as its id has it for good; the others take what is left, in name order.
        files.sort_by_key(|file| (*file != file_name(&id_for_file(file)), file.clone()));
        let mut ids = BTreeSet::new();
        for file in files {
            match read(&folder.join(&file)) {
                Ok(theme) => {
                    let id = free_id(&id_for_file(&file), |id| ids.contains(id));
                    ids.insert(id.clone());
                    let image = images_of(&all, &file).into_iter().next().and_then(|name| {
                        ThemeImage::stored(&folder.join(name))
                            .map_err(|error| {
                                library.broken.push(BrokenTheme {
                                    file: name.clone(),
                                    error,
                                });
                            })
                            .ok()
                    });
                    library.themes.push(OwnTheme {
                        id,
                        file,
                        theme,
                        image,
                    });
                }
                Err(error) => library.broken.push(BrokenTheme { file, error }),
            }
        }
        library
            .themes
            .sort_by_cached_key(|own| (own.theme.name.to_lowercase(), own.id.clone()));
        library
    }

    /// The folder read again; itself when it has none.
    #[must_use]
    pub fn reloaded(&self) -> Self {
        self.folder
            .as_deref()
            .map_or_else(|| self.clone(), Self::load)
    }

    #[must_use]
    pub fn themes(&self) -> &[OwnTheme] {
        &self.themes
    }

    #[must_use]
    pub fn broken(&self) -> &[BrokenTheme] {
        &self.broken
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&OwnTheme> {
        self.themes.iter().find(|own| own.id == id)
    }

    /// The built-in themes, then these.
    #[must_use]
    pub fn catalogue(&self) -> ThemeCatalogue {
        let mut catalogue = ThemeCatalogue::built_in().clone();
        for own in &self.themes {
            catalogue.add_with_image(&own.id, &own.theme, own.image.clone());
        }
        catalogue
    }

    /// Write `theme` over the one called `id`, or into a file of its own when there is none.
    /// Returns the folder as it is then, and the theme's id. A theme's image stays as it is.
    ///
    /// # Errors
    /// When there is no folder, the theme is not one a file can hold, the file cannot be written, or
    /// the file it would replace no longer reads as a theme.
    pub fn save(&self, id: Option<&str>, theme: &Theme) -> Result<(Self, String), String> {
        self.save_files(id, theme, None)
    }

    /// As [`ThemeLibrary::save`], with `image` as the theme's: another one is copied beside the
    /// theme's file, and with none the one there is deleted.
    ///
    /// # Errors
    /// As [`ThemeLibrary::save`], or the image cannot be read, written or deleted.
    pub fn save_with_image(
        &self,
        id: Option<&str>,
        theme: &Theme,
        image: Option<&ThemeImage>,
    ) -> Result<(Self, String), String> {
        self.save_files(id, theme, Some(image))
    }

    /// `image` is what the theme's becomes; none keeps it.
    fn save_files(
        &self,
        id: Option<&str>,
        theme: &Theme,
        image: Option<Option<&ThemeImage>>,
    ) -> Result<(Self, String), String> {
        let folder = self
            .folder
            .as_deref()
            .ok_or("Themes cannot be saved on this device")?;
        let json = theme.to_json().map_err(|err| err.to_string())?;
        // Another window or the user may have changed the folder since it was read.
        let now = Self::load(folder);
        let names = file_names(folder).unwrap_or_default();
        let file = match id {
            Some(id) => {
                let own = now
                    .get(id)
                    .or_else(|| self.get(id))
                    .ok_or("This theme is no longer in the themes folder")?;
                if now.broken.iter().any(|broken| broken.file == own.file) {
                    return Err(format!(
                        "{} was changed outside the app and no longer reads as a theme, so it was left as it is",
                        own.file
                    ));
                }
                own.file.clone()
            }
            None => file_name(&free_id(&id_for_name(&theme.name), |id| {
                // Whatever is there, a file that does not read as a theme too, stays.
                // An image with the name would become the new theme's.
                now.get(id).is_some()
                    || folder.join(file_name(id)).symlink_metadata().is_ok()
                    || !images_of(&names, &file_name(id)).is_empty()
            })),
        };
        let failed = |file: &str, err: std::io::Error| format!("{file} could not be saved: {err}");
        let had = now
            .themes
            .iter()
            .find(|own| own.file == file)
            .and_then(|own| own.image.as_ref());
        let change = image.filter(|image| *image != had);
        // The image is the long and likely part to fail: written whole before anything is replaced.
        let staged = match change.flatten() {
            Some(image) => {
                let name = with_extension(&file, image.extension());
                let bytes = image.bytes()?;
                let partial = stage(folder, &name, &bytes).map_err(|err| failed(&name, err))?;
                Some((name, partial))
            }
            None => None,
        };
        if let Err(err) = write(folder, &file, json.as_bytes()) {
            if let Some((_, partial)) = &staged {
                let _ = std::fs::remove_file(partial);
            }
            return Err(failed(&file, err));
        }
        if change.is_some() {
            // One name may be the other's in another case, so the old ones go first.
            let removed = remove_images(folder, &images_of(&names, &file));
            if let Some((name, partial)) = &staged {
                let placed = removed.and_then(|()| {
                    place(partial, &folder.join(name)).map_err(|err| failed(name, err))
                });
                if placed.is_err() {
                    let _ = std::fs::remove_file(partial);
                }
                placed?;
            } else {
                removed?;
            }
        }
        let saved = Self::load(folder);
        let id = saved
            .themes
            .iter()
            .find(|own| own.file == file)
            .map(|own| own.id.clone())
            .ok_or_else(|| format!("{file} could not be read back"))?;
        Ok((saved, id))
    }

    /// Delete the theme called `id`, its file and its image. Returns the folder as it is then.
    ///
    /// # Errors
    /// When a file cannot be deleted.
    pub fn delete(&self, id: &str) -> Result<Self, String> {
        let now = self.reloaded();
        if let (Some(folder), Some(own)) = (now.folder.as_deref(), now.get(id)) {
            // The theme's own file last: while it is there, all of this can be tried again.
            let names = file_names(folder).unwrap_or_default();
            remove_images(folder, &images_of(&names, &own.file))?;
            remove(folder, &own.file)?;
        }
        Ok(now.reloaded())
    }
}

fn remove(folder: &Path, file: &str) -> Result<(), String> {
    match std::fs::remove_file(folder.join(file)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{file} could not be deleted: {err}"))
        }
        _ => Ok(()),
    }
}

fn remove_images(folder: &Path, images: &[&String]) -> Result<(), String> {
    images.iter().try_for_each(|image| remove(folder, image))
}

/// The names of the folder's files; hidden ones (a write under way) are left out.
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
    Ok(files)
}

fn read(path: &Path) -> Result<Theme, String> {
    let size = std::fs::metadata(path).map_err(|err| err.to_string())?;
    let bytes = usize::try_from(size.len()).unwrap_or(usize::MAX);
    if bytes > MAX_THEME_BYTES {
        return Err(ThemeError::TooLarge(bytes).to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    Theme::parse(&text).map_err(|err| err.to_string())
}

/// The whole file or nothing: into a hidden file first, which then takes the name.
fn write(folder: &Path, file: &str, bytes: &[u8]) -> std::io::Result<()> {
    let partial = stage(folder, file, bytes)?;
    place(&partial, &folder.join(file))
}

/// `bytes` in a hidden file that can take the name `file`; none is left when it fails.
fn stage(folder: &Path, file: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let partial = folder.join(format!(".{file}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&partial).and_then(|mut out| {
        out.write_all(bytes)?;
        out.sync_all()
    });
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written.map(|()| partial)
}

fn place(partial: &Path, to: &Path) -> std::io::Result<()> {
    let placed = std::fs::rename(partial, to);
    if placed.is_err() {
        let _ = std::fs::remove_file(partial);
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme_image::tests::{JPEG, PNG};

    fn theme(name: &str) -> Theme {
        Theme::parse(&format!(
            r##"{{"name":"{name}","appearance":"dark","canvas":"#101820","accent":"#FFAA00","css":".x {{}}"}}"##
        ))
        .expect("a short-form theme")
    }

    fn files(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder)
            .expect("folder")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_saved_theme_is_there_after_a_restart() {
        let dir = tempfile::tempdir().expect("dir");
        let folder = dir.path().join(THEMES_FOLDER);
        let empty = ThemeLibrary::load(&folder);
        assert!(empty.themes().is_empty() && empty.broken().is_empty());
        let (saved, id) = empty.save(None, &theme("Late Dusk")).expect("saved");
        assert_eq!(id, "late-dusk");
        assert_eq!(files(&folder), ["late-dusk.json"]);
        let again = ThemeLibrary::load(&folder);
        assert_eq!(again, saved);
        assert_eq!(
            again.get(&id).map(|own| &own.theme),
            Some(&theme("Late Dusk"))
        );
        assert!(again.catalogue().get(&id).is_some());
    }

    #[test]
    fn saving_over_a_theme_keeps_its_id_and_a_new_one_never_takes_a_file() {
        let dir = tempfile::tempdir().expect("dir");
        let library = ThemeLibrary::load(dir.path());
        let (library, id) = library.save(None, &theme("Dusk")).expect("saved");
        let (library, renamed) = library.save(Some(&id), &theme("Dawn")).expect("renamed");
        assert_eq!(renamed, "dusk");
        assert_eq!(files(dir.path()), ["dusk.json"]);
        std::fs::write(dir.path().join("dusk-2.json"), "not json").expect("write");
        let (library, second) = library.save(None, &theme("Dusk")).expect("second");
        assert_eq!(second, "dusk-3");
        assert_eq!(library.themes().len(), 2);
        // A long name's number still fits, and its id is the one its file has.
        let long = "x".repeat(90);
        let (library, first) = library.save(None, &theme(&long)).expect("long");
        let (library, next) = library.save(None, &theme(&long)).expect("long again");
        assert_ne!(first, next);
        assert!(library.get(&first).is_some() && library.get(&next).is_some());
    }

    #[test]
    fn a_corrupt_file_is_listed_and_left_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("dusk.json");
        std::fs::write(dir.path().join("notes.txt"), "x").expect("write");
        std::fs::write(&path, r#"{"name": "Dusk", "light": {}}"#).expect("write");
        std::fs::write(dir.path().join("big.json"), vec![b' '; MAX_THEME_BYTES + 1])
            .expect("write");
        let library = ThemeLibrary::load(dir.path());
        assert!(library.themes().is_empty());
        let listed: Vec<&str> = library.broken().iter().map(|b| b.file.as_str()).collect();
        assert_eq!(listed, ["big.json", "dusk.json"]);
        assert!(
            library.broken()[1].error.contains("light.colors.surface"),
            "{:?}",
            library.broken()
        );
        let (library, id) = library.save(None, &theme("Dusk")).expect("saved");
        assert_eq!(id, "dusk-2");
        library.delete("dusk").expect("nothing to delete");
        assert_eq!(
            std::fs::read_to_string(&path).expect("still there"),
            r#"{"name": "Dusk", "light": {}}"#
        );
    }

    #[test]
    fn a_theme_that_broke_on_disk_is_not_overwritten() {
        let dir = tempfile::tempdir().expect("dir");
        let (library, id) = ThemeLibrary::load(dir.path())
            .save(None, &theme("Dusk"))
            .expect("saved");
        let path = dir.path().join("dusk.json");
        std::fs::write(&path, "{ half an edit").expect("write");
        let refused = library
            .save(Some(&id), &theme("Dusk"))
            .expect_err("refused");
        assert!(refused.contains("dusk.json"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(&path).expect("kept"),
            "{ half an edit"
        );
        // Deleted instead, it is written anew.
        std::fs::remove_file(&path).expect("remove");
        library.save(Some(&id), &theme("Dusk")).expect("saved");
        assert!(path.exists());
    }

    #[test]
    fn two_files_with_one_id_stay_apart() {
        let dir = tempfile::tempdir().expect("dir");
        for file in ["Late Dusk.json", "late-dusk.json", "nord.json"] {
            let json = theme(file).to_json().expect("json");
            std::fs::write(dir.path().join(file), json).expect("write");
        }
        let library = ThemeLibrary::load(dir.path());
        let id_of = |file: &str| {
            library
                .themes()
                .iter()
                .find(|own| own.file == file)
                .map(|own| own.id.as_str())
        };
        assert_eq!(id_of("late-dusk.json"), Some("late-dusk"));
        assert_eq!(id_of("Late Dusk.json"), Some("late-dusk-2"));
        assert_eq!(id_of("nord.json"), Some("nord-theme"));
        assert_eq!(
            library.catalogue().themes().len(),
            ThemeCatalogue::built_in().themes().len() + 3
        );
        let left = library.delete("late-dusk-2").expect("deleted");
        assert_eq!(left.themes().len(), 2);
        assert_eq!(files(dir.path()), ["late-dusk.json", "nord.json"]);
    }

    #[test]
    fn an_image_is_saved_beside_its_theme_and_goes_with_it() {
        let dir = tempfile::tempdir().expect("dir");
        let image = |bytes: &[u8]| ThemeImage::chosen("x.webp", bytes.to_vec()).expect("an image");
        let read = |file: &str| std::fs::read(dir.path().join(file)).expect("read");
        let library = ThemeLibrary::load(dir.path());
        let (library, id) = library
            .save_with_image(None, &theme("Dusk"), Some(&image(PNG)))
            .expect("saved");
        assert_eq!(files(dir.path()), ["dusk.json", "dusk.png"]);
        assert_eq!(read("dusk.png"), PNG);
        let stored = library.get(&id).expect("dusk").image.clone();
        assert!(stored.is_some());
        let shown = library.catalogue();
        assert_eq!(shown.get(&id).expect("dusk").image(), stored.as_ref());

        // A save of the colours alone keeps it, and so does one with the same image.
        let (library, _) = library.save(Some(&id), &theme("Dawn")).expect("renamed");
        let (library, _) = library
            .save_with_image(Some(&id), &theme("Dusk"), stored.as_ref())
            .expect("saved");
        assert_eq!(library.get(&id).expect("dusk").image, stored);

        // A copy has a file of its own.
        let (library, copy) = library
            .save_with_image(None, &theme("Dusk copy"), stored.as_ref())
            .expect("copied");
        assert_eq!(read("dusk-copy.png"), PNG);

        // Another one replaces it, whatever its extension.
        let (library, _) = library
            .save_with_image(Some(&id), &theme("Dusk"), Some(&image(JPEG)))
            .expect("replaced");
        assert_eq!(
            files(dir.path()),
            ["dusk-copy.json", "dusk-copy.png", "dusk.jpg", "dusk.json"]
        );
        // Removed, its file is gone at once.
        let (library, _) = library
            .save_with_image(Some(&id), &theme("Dusk"), None)
            .expect("removed");
        assert_eq!(library.get(&id).expect("dusk").image, None);
        assert_eq!(
            files(dir.path()),
            ["dusk-copy.json", "dusk-copy.png", "dusk.json"]
        );
        library.delete(&copy).expect("deleted");
        assert_eq!(files(dir.path()), ["dusk.json"]);
    }

    #[test]
    fn a_file_that_is_no_image_is_listed_and_left_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let json = theme("Dusk").to_json().expect("json");
        std::fs::write(dir.path().join("dusk.json"), json).expect("write");
        std::fs::write(dir.path().join("dusk.jpg"), "not a picture").expect("write");
        // No theme's: not looked at, but a new theme does not take it for its own.
        std::fs::write(dir.path().join("dawn.png"), PNG).expect("write");
        let library = ThemeLibrary::load(dir.path());
        assert_eq!(library.get("dusk").expect("dusk").image, None);
        assert_eq!(library.broken().len(), 1);
        assert_eq!(library.broken()[0].file, "dusk.jpg");
        assert!(
            library.broken()[0]
                .error
                .contains("not a JPEG, PNG or WebP")
        );
        let (library, _) = library
            .save_with_image(Some("dusk"), &theme("Dusk"), None)
            .expect("saved");
        let (_, id) = library.save(None, &theme("Dawn")).expect("saved");
        assert_eq!(id, "dawn-2");
        assert_eq!(
            files(dir.path()),
            ["dawn-2.json", "dawn.png", "dusk.jpg", "dusk.json"]
        );
    }

    #[test]
    fn an_image_that_cannot_be_read_saves_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let gone = dir.path().join("gone.png");
        std::fs::write(&gone, PNG).expect("write");
        let image = ThemeImage::stored(&gone).expect("a PNG");
        std::fs::remove_file(&gone).expect("remove");
        let refused = ThemeLibrary::load(dir.path())
            .save_with_image(None, &theme("Dusk"), Some(&image))
            .expect_err("refused");
        assert!(refused.contains("gone.png"), "{refused}");
        assert!(files(dir.path()).is_empty());
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_partial_one() {
        let dir = tempfile::tempdir().expect("dir");
        let target = dir.path().join("dusk.json");
        // A folder in the file's place: the rename fails.
        std::fs::create_dir(&target).expect("dir");
        std::fs::write(target.join("inside"), "x").expect("write");
        assert!(write(dir.path(), "dusk.json", b"{}").is_err());
        assert_eq!(files(dir.path()), ["dusk.json"]);
    }
}
