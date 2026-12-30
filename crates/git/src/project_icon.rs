//! The image a repository's `.openthrottle/project.json` names as its `icon` (plan 01a2bf50).
//!
//! Read like the file that names it: from the primary checkout, bounded (to
//! [`MAX_AVATAR_BYTES`], what an uploaded avatar may have), and refused when a link leads out of
//! the checkout. Its type is told from its bytes, so an SVG is refused whatever it is called.
//!
//! Projects are listed all the time, so [`ProjectIcons`] remembers what a file held for as long as
//! its path, size and modification time stay the same; an unchanged image costs a `stat`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use ot_domain::{AvatarMime, MAX_AVATAR_BYTES, ProjectConfig, file_avatar_version};
use sha2::{Digest as _, Sha256};

use crate::custom_worktree::{open_bounded, read_open, resolve_in_checkout};
use crate::project_config::{CONFIG_PATH, read_project_config};

/// An icon's image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectIcon {
    pub mime: AvatarMime,
    pub bytes: Vec<u8>,
    /// The project's `avatar_version` while this is its image: it follows from the bytes.
    pub version: u32,
}

/// What a file held: its version, or why it cannot be an icon.
type Judged = Result<u32, String>;

#[derive(Debug)]
struct Seen {
    len: u64,
    modified: SystemTime,
    judged: Judged,
}

/// The icons read so far, by the image's resolved path. Every method reads files: call it off the
/// async threads.
#[derive(Debug, Default)]
pub struct ProjectIcons {
    seen: Mutex<HashMap<PathBuf, Seen>>,
}

impl ProjectIcons {
    /// The version of the icon the checkout's file names now; `None` without a usable one.
    #[must_use]
    pub fn version(&self, primary: &Path) -> Option<u32> {
        let icon = read_project_config(primary).icon?;
        self.judge(primary, &icon).ok()
    }

    /// The icon the checkout's file names now, with its image.
    #[must_use]
    pub fn read(&self, primary: &Path) -> Option<ProjectIcon> {
        let icon = read_project_config(primary).icon?;
        self.load(primary, &icon).ok()
    }

    /// Take an icon that cannot be used out of `config`, read from `primary`, with a warning.
    pub fn check(&self, primary: &Path, config: &mut ProjectConfig) {
        let Some(icon) = &config.icon else { return };
        if let Err(why) = self.judge(primary, icon) {
            config.warnings.push(format!(
                "{CONFIG_PATH}: the \"icon\" {icon:?} {why} and was ignored"
            ));
            config.icon = None;
        }
    }

    fn seen(&self) -> MutexGuard<'_, HashMap<PathBuf, Seen>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn judge(&self, primary: &Path, icon: &str) -> Judged {
        let path = resolve(primary, icon)?;
        if let Ok(metadata) = std::fs::metadata(&path)
            && let Ok(modified) = metadata.modified()
            && let Some(seen) = self.seen().get(&path)
            && (seen.len, seen.modified) == (metadata.len(), modified)
        {
            return seen.judged.clone();
        }
        self.load(primary, icon).map(|icon| icon.version)
    }

    /// Read the image, and remember what it was.
    fn load(&self, primary: &Path, icon: &str) -> Result<ProjectIcon, String> {
        let path = resolve(primary, icon)?;
        let (file, metadata) = open_bounded(&path, MAX_AVATAR_BYTES as u64)?;
        let bytes = read_open(file, MAX_AVATAR_BYTES as u64)?;
        let found = AvatarMime::sniff(&bytes)
            .map(|mime| ProjectIcon {
                mime,
                version: version_of(&bytes),
                bytes,
            })
            .ok_or_else(|| "is not a PNG, JPEG or WebP image".to_owned());
        // The time is from before the read, so a write during it is noticed the next time.
        if let Ok(modified) = metadata.modified() {
            let judged = found
                .as_ref()
                .map(|icon| icon.version)
                .map_err(Clone::clone);
            let seen = Seen {
                len: metadata.len(),
                modified,
                judged,
            };
            self.seen().insert(path, seen);
        }
        found
    }
}

fn resolve(primary: &Path, icon: &str) -> Result<PathBuf, String> {
    resolve_in_checkout(primary, icon)?.ok_or_else(|| "does not exist".to_owned())
}

fn version_of(bytes: &[u8]) -> u32 {
    let hash = Sha256::digest(bytes);
    file_avatar_version(u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]))
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::time::Duration;

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

    fn png(tail: &[u8]) -> Vec<u8> {
        [PNG, tail].concat()
    }

    /// A checkout whose file names `icon`.
    fn checkout(icon: &str) -> anyhow::Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join(".openthrottle"))?;
        fs::write(
            dir.path().join(CONFIG_PATH),
            serde_json::json!({ "icon": icon }).to_string(),
        )?;
        Ok(dir)
    }

    /// The warning `icon` gets, after checking that it is not served.
    fn refusal(icons: &ProjectIcons, primary: &Path) -> String {
        assert_eq!(icons.version(primary), None);
        assert_eq!(icons.read(primary), None);
        let mut config = read_project_config(primary);
        icons.check(primary, &mut config);
        assert_eq!(config.icon, None);
        assert_eq!(config.warnings.len(), 1, "{:?}", config.warnings);
        config.warnings.remove(0)
    }

    #[test]
    fn the_type_comes_from_the_bytes_and_the_version_from_the_image() -> anyhow::Result<()> {
        let dir = checkout("logo.txt")?;
        let logo = dir.path().join("logo.txt");
        let icons = ProjectIcons::default();
        fs::write(&logo, png(b"one"))?;
        let one = icons.read(dir.path()).expect("an icon");
        assert_eq!(one.mime, AvatarMime::Png);
        assert_eq!(one.bytes, png(b"one"));
        assert!(one.version >= 1 << 31, "never an uploaded one's version");
        assert_eq!(icons.version(dir.path()), Some(one.version));
        let mut config = read_project_config(dir.path());
        icons.check(dir.path(), &mut config);
        assert_eq!(config.icon.as_deref(), Some("logo.txt"));
        assert!(config.warnings.is_empty());

        fs::write(&logo, png(b"another"))?;
        let another = icons.version(dir.path()).expect("an icon");
        assert_ne!(another, one.version);
        fs::write(&logo, png(b"one"))?;
        File::open(&logo)?.set_modified(SystemTime::now() + Duration::from_secs(5))?;
        assert_eq!(icons.version(dir.path()), Some(one.version));
        Ok(())
    }

    #[test]
    fn an_image_is_read_again_only_when_its_size_or_time_moved() -> anyhow::Result<()> {
        let dir = checkout("logo.png")?;
        let logo = dir.path().join("logo.png");
        let icons = ProjectIcons::default();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let write = |tail: &[u8], at| -> anyhow::Result<()> {
            fs::write(&logo, png(tail))?;
            File::options().write(true).open(&logo)?.set_modified(at)?;
            Ok(())
        };
        write(b"one", at)?;
        let one = icons.version(dir.path());
        write(b"two", at)?;
        assert_eq!(icons.version(dir.path()), one, "not read again");
        write(b"two", at + Duration::from_secs(1))?;
        let two = icons.version(dir.path());
        assert!(two.is_some() && two != one);
        // Serving the image reads it, and what it finds is what the list says from then on.
        write(b"six", at + Duration::from_secs(1))?;
        let six = icons.read(dir.path()).expect("an icon").version;
        assert_ne!(Some(six), two);
        assert_eq!(icons.version(dir.path()), Some(six));
        Ok(())
    }

    #[test]
    fn a_missing_oversized_or_svg_icon_is_a_warning() -> anyhow::Result<()> {
        let dir = checkout("logo.png")?;
        let logo = dir.path().join("logo.png");
        let icons = ProjectIcons::default();
        assert!(refusal(&icons, dir.path()).contains("\"logo.png\" does not exist"));

        fs::create_dir(&logo)?;
        assert!(refusal(&icons, dir.path()).contains("is not a regular file"));
        fs::remove_dir(&logo)?;

        fs::write(&logo, "<svg xmlns=\"http://www.w3.org/2000/svg\"/>")?;
        assert!(refusal(&icons, dir.path()).contains("is not a PNG, JPEG or WebP image"));

        let mut big = png(b"");
        big.resize(MAX_AVATAR_BYTES, 0);
        fs::write(&logo, &big)?;
        assert!(icons.version(dir.path()).is_some(), "exactly the limit");
        big.push(0);
        fs::write(&logo, &big)?;
        assert!(refusal(&icons, dir.path()).contains("is larger than 524288 bytes"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_checkout_is_refused() -> anyhow::Result<()> {
        let dir = checkout("logo.png")?;
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("secret.png"), png(b""))?;
        let logo = dir.path().join("logo.png");
        std::os::unix::fs::symlink(outside.path().join("secret.png"), &logo)?;
        let icons = ProjectIcons::default();
        assert!(refusal(&icons, dir.path()).contains("points outside the repository's checkout"));

        // One that stays inside is fine.
        fs::remove_file(&logo)?;
        fs::write(dir.path().join("real.png"), png(b""))?;
        std::os::unix::fs::symlink("real.png", &logo)?;
        assert!(icons.version(dir.path()).is_some());
        Ok(())
    }
}
