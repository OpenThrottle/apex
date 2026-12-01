//! The avatar cache, keyed by (project id, avatar version) and part of the iOS offline cache
//! (ADR-16, ADR-25): images are kept in memory and, when the app has a cache directory, as files
//! beside the JSON cache, so a phone away from its daemon still shows them.
//!
//! The screen models never hold image bytes. They ask for [`Effect::LoadAvatar`](crate::Effect)
//! for each badge whose (id, version) is not cached; the driver fetches the image, stores it here
//! and reports [`Event::Loaded`]. A view then asks this cache (`Controller::avatar`) for the bytes
//! of the [`AvatarRef`](crate::badge::AvatarRef) a badge carries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use ot_client::domain::{AvatarMime, ProjectId};

/// A project's avatar at one version: the cache key.
pub type AvatarKey = (ProjectId, u32);

/// An avatar image as stored: the encoded bytes (PNG, JPEG or WebP) and their MIME type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvatarImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// What can happen to the avatars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// What the cache directory already holds, reported once at startup.
    Known(Vec<AvatarKey>),
    /// The image is now in the cache.
    Loaded(AvatarKey),
    /// It could not be fetched; the badge keeps showing the abbreviation.
    Failed(AvatarKey),
}

fn extension(mime: &str) -> Option<&'static str> {
    match mime.parse::<AvatarMime>().ok()? {
        AvatarMime::Png => Some("png"),
        AvatarMime::Jpeg => Some("jpg"),
        AvatarMime::Webp => Some("webp"),
    }
}

fn mime_of(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some(AvatarMime::Png.as_str()),
        "jpg" => Some(AvatarMime::Jpeg.as_str()),
        "webp" => Some(AvatarMime::Webp.as_str()),
        _ => None,
    }
}

/// `<project id>-<version>.<ext>` as (key, mime).
fn parse_name(name: &str) -> Option<(AvatarKey, &'static str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let mime = mime_of(ext)?;
    let (id, version) = stem.rsplit_once('-')?;
    // A project id is a UUID, which has dashes of its own: the version is after the last one.
    Some(((id.parse().ok()?, version.parse().ok()?), mime))
}

/// The avatar images, in memory and on disk. Shared (`Arc`) between the driver and the UI's
/// handle; every method is cheap and never blocks on the network.
#[derive(Debug, Default)]
pub struct AvatarCache {
    dir: Option<PathBuf>,
    memory: Mutex<HashMap<AvatarKey, AvatarImage>>,
}

impl AvatarCache {
    /// A cache that also keeps its images as files in `dir` (created on the first write).
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            memory: Mutex::new(HashMap::new()),
        }
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, HashMap<AvatarKey, AvatarImage>> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn files(&self) -> Vec<(AvatarKey, &'static str, PathBuf)> {
        let Some(entries) = self.dir.as_deref().and_then(|d| std::fs::read_dir(d).ok()) else {
            return Vec::new();
        };
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let (key, mime) = parse_name(&name)?;
                Some((key, mime, entry.path()))
            })
            .collect()
    }

    /// Every (id, version) held, in memory or on disk.
    #[must_use]
    pub fn keys(&self) -> Vec<AvatarKey> {
        let mut keys: Vec<AvatarKey> = self.memory().keys().copied().collect();
        for (key, ..) in self.files() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    /// The image of this project at this version, if cached.
    #[must_use]
    pub fn get(&self, project_id: ProjectId, version: u32) -> Option<AvatarImage> {
        let key = (project_id, version);
        if let Some(image) = self.memory().get(&key) {
            return Some(image.clone());
        }
        let (_, mime, path) = self.files().into_iter().find(|(k, ..)| *k == key)?;
        let image = AvatarImage {
            mime: mime.to_owned(),
            bytes: std::fs::read(path).ok()?,
        };
        self.memory().insert(key, image.clone());
        Some(image)
    }

    /// Keep `image` as the avatar of `project_id` at `version`, dropping its older versions. A
    /// file that cannot be written only costs the offline copy.
    pub fn put(&self, project_id: ProjectId, version: u32, image: AvatarImage) {
        if let (Some(dir), Some(ext)) = (self.dir.as_deref(), extension(&image.mime)) {
            let _ = write_file(dir, project_id, version, ext, &image.bytes);
        }
        for (key, _, path) in self.files() {
            if key.0 == project_id && key.1 != version {
                let _ = std::fs::remove_file(path);
            }
        }
        let mut memory = self.memory();
        memory.retain(|key, _| key.0 != project_id);
        memory.insert((project_id, version), image);
    }

    /// Forget every avatar whose project is not in `projects` (a deleted project's, or one whose
    /// avatar was cleared or replaced: pass each project's current `(id, version)`).
    pub fn retain(&self, projects: &[AvatarKey]) {
        for (key, _, path) in self.files() {
            if !projects.contains(&key) {
                let _ = std::fs::remove_file(path);
            }
        }
        self.memory().retain(|key, _| projects.contains(key));
    }
}

/// Write atomically: a crash leaves the old file, never half of a new one.
fn write_file(
    dir: &Path,
    project_id: ProjectId,
    version: u32,
    ext: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{project_id}-{version}.tmp"));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(temp, dir.join(format!("{project_id}-{version}.{ext}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(bytes: &[u8]) -> AvatarImage {
        AvatarImage {
            mime: "image/png".to_owned(),
            bytes: bytes.to_vec(),
        }
    }

    fn dir() -> anyhow::Result<PathBuf> {
        Ok(tempfile::tempdir()?.keep())
    }

    #[test]
    fn an_image_is_cached_by_id_and_version_and_survives_a_restart() -> anyhow::Result<()> {
        let dir = dir()?;
        let id = ProjectId::new_v7();
        let cache = AvatarCache::new(Some(dir.clone()));
        assert_eq!(cache.get(id, 1), None);
        cache.put(id, 1, png(b"one"));
        assert_eq!(cache.get(id, 1), Some(png(b"one")));
        assert_eq!(cache.get(id, 2), None, "another version is another key");

        let reopened = AvatarCache::new(Some(dir));
        assert_eq!(reopened.keys(), [(id, 1)]);
        assert_eq!(reopened.get(id, 1), Some(png(b"one")));
        Ok(())
    }

    #[test]
    fn a_new_version_replaces_the_old_one_and_retain_drops_the_gone() -> anyhow::Result<()> {
        let dir = dir()?;
        let (a, b) = (ProjectId::new_v7(), ProjectId::new_v7());
        let cache = AvatarCache::new(Some(dir.clone()));
        cache.put(a, 1, png(b"a1"));
        cache.put(b, 1, png(b"b1"));
        cache.put(a, 2, png(b"a2"));
        assert_eq!(cache.get(a, 1), None);
        assert_eq!(
            AvatarCache::new(Some(dir.clone())).get(a, 1),
            None,
            "the old file is gone too"
        );
        cache.retain(&[(a, 2)]);
        assert_eq!(cache.get(b, 1), None);
        assert_eq!(cache.get(a, 2), Some(png(b"a2")));
        assert_eq!(AvatarCache::new(Some(dir)).keys(), [(a, 2)]);
        Ok(())
    }

    #[test]
    fn without_a_directory_it_is_memory_only() {
        let id = ProjectId::new_v7();
        let cache = AvatarCache::new(None);
        cache.put(id, 4, png(b"x"));
        assert_eq!(cache.get(id, 4), Some(png(b"x")));
        assert_eq!(cache.keys(), [(id, 4)]);
    }
}
