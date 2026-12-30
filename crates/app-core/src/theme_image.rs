//! A theme's background image (plan 01a2c5ba): one JPEG, PNG or WebP file beside the theme's, with
//! the same base name (`nightfall.jpg` by `nightfall.json`). What it is comes from its bytes, never
//! from its extension.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use ot_file_drop::{ImageFormat, sniff};
pub use ot_themes::files::MAX_THEME_IMAGE_BYTES;

const NOT_AN_IMAGE: &str = "This is not a JPEG, PNG or WebP image.";
const TOO_LARGE: &str = "A background image can be at most 16 MB.";

/// A theme's image: a file of the themes folder, or one just chosen in the editor. Two are equal
/// when they are the same file as it was then, so what draws it knows when to load it again.
#[derive(Clone, Debug)]
pub struct ThemeImage {
    key: String,
    name: String,
    kind: Kind,
    source: Source,
}

#[derive(Clone, Debug)]
enum Source {
    File(PathBuf),
    Bytes(Arc<[u8]>),
    Later(Arc<Later>),
}

type Load = dyn Fn() -> Result<Vec<u8>, String> + Send + Sync;

/// An image another process has, fetched when it is first drawn and kept from then on.
struct Later {
    load: Box<Load>,
    got: OnceLock<Arc<[u8]>>,
}

impl std::fmt::Debug for Later {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Later({})", self.got.get().is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Jpeg,
    Png,
    Webp,
}

impl Kind {
    const fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }

    fn of(bytes: &[u8]) -> Result<Self, String> {
        match sniff(bytes) {
            Some(ImageFormat::Jpeg) => Ok(Self::Jpeg),
            Some(ImageFormat::Png) => Ok(Self::Png),
            Some(ImageFormat::Webp) => Ok(Self::Webp),
            _ => Err(NOT_AN_IMAGE.to_owned()),
        }
    }
}

impl PartialEq for ThemeImage {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for ThemeImage {}

impl ThemeImage {
    /// The image in a file the user chose, which is called `name`.
    ///
    /// # Errors
    /// When it is over [`MAX_THEME_IMAGE_BYTES`], or its bytes are no JPEG, PNG or WebP.
    pub fn chosen(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        check_size(bytes.len())?;
        Ok(Self {
            key: format!("chosen {}", NEXT.fetch_add(1, Ordering::Relaxed)),
            name: name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned(),
            kind: Kind::of(&bytes)?,
            source: Source::Bytes(bytes.into()),
        })
    }

    /// The image in the themes folder's file at `path`, of which only the start is read.
    pub(crate) fn stored(path: &Path) -> Result<Self, String> {
        let mut file = std::fs::File::open(path).map_err(|err| err.to_string())?;
        let about = file.metadata().map_err(|err| err.to_string())?;
        check_size(usize::try_from(about.len()).unwrap_or(usize::MAX))?;
        let mut start = Vec::new();
        file.by_ref()
            .take(32)
            .read_to_end(&mut start)
            .map_err(|err| err.to_string())?;
        let changed = about
            .modified()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .unwrap_or_default();
        Ok(Self {
            key: format!("{} {} {}", about.len(), changed.as_nanos(), path.display()),
            name: path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            kind: Kind::of(&start)?,
            source: Source::File(path.to_owned()),
        })
    }

    /// The image of a theme `otd` publishes: `file` as `version`, `mime` being what `otd` found it to
    /// be. `load` may wait; it is called when the image is first asked for, never while drawing.
    pub(crate) fn later(
        theme: &str,
        file: &str,
        version: &str,
        mime: &str,
        load: impl Fn() -> Result<Vec<u8>, String> + Send + Sync + 'static,
    ) -> Option<Self> {
        let kind = [Kind::Jpeg, Kind::Png, Kind::Webp]
            .into_iter()
            .find(|kind| kind.mime() == mime)?;
        Some(Self {
            key: format!("published {theme} {version}"),
            name: file.to_owned(),
            kind,
            source: Source::Later(Arc::new(Later {
                load: Box::new(load),
                got: OnceLock::new(),
            })),
        })
    }

    /// Its bytes are here: no `load` is needed any more.
    pub(crate) fn is_loaded(&self) -> bool {
        match &self.source {
            Source::Later(later) => later.got.get().is_some(),
            Source::File(_) | Source::Bytes(_) => true,
        }
    }

    /// Different for every image, and for a file that was written again.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The file's name, without its folder.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `image/jpeg`, `image/png` or `image/webp`.
    #[must_use]
    pub const fn mime(&self) -> &'static str {
        self.kind.mime()
    }

    pub(crate) const fn extension(&self) -> &'static str {
        match self.kind {
            Kind::Jpeg => "jpg",
            Kind::Png => "png",
            Kind::Webp => "webp",
        }
    }

    /// The whole file. Reads the disk or asks `otd`, so not on the UI thread.
    ///
    /// # Errors
    /// When the file cannot be read, or is no longer an image a theme can have.
    pub fn bytes(&self) -> Result<Arc<[u8]>, String> {
        let path = match &self.source {
            Source::Bytes(bytes) => return Ok(bytes.clone()),
            Source::Later(later) => {
                if let Some(bytes) = later.got.get() {
                    return Ok(bytes.clone());
                }
                let bytes = (later.load)()?;
                check_size(bytes.len())?;
                Kind::of(&bytes)?;
                return Ok(later.got.get_or_init(|| bytes.into()).clone());
            }
            Source::File(path) => path,
        };
        let failed = |err: std::io::Error| format!("{} could not be read: {err}", self.name);
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(failed)?
            .take(MAX_THEME_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(failed)?;
        check_size(bytes.len())?;
        Kind::of(&bytes)?;
        Ok(bytes.into())
    }
}

fn check_size(bytes: usize) -> Result<(), String> {
    if bytes > MAX_THEME_IMAGE_BYTES {
        return Err(TOO_LARGE.to_owned());
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The start of a PNG, which is all that is looked at here.
    pub(crate) const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";
    pub(crate) const JPEG: &[u8] = b"\xff\xd8\xff\xe0rest";

    #[test]
    fn an_image_is_judged_by_its_bytes() {
        let image = ThemeImage::chosen("/tmp/night sky.jpg", PNG.to_vec()).expect("a PNG");
        assert_eq!(
            (image.name(), image.mime(), image.extension()),
            ("night sky.jpg", "image/png", "png")
        );
        assert_eq!(&*image.bytes().expect("bytes"), PNG);
        for refused in [&b"just text"[..], b"", b"GIF89a....", b"<svg/>"] {
            assert_eq!(
                ThemeImage::chosen("photo.png", refused.to_vec()),
                Err(NOT_AN_IMAGE.to_owned())
            );
        }
        let mut big = PNG.to_vec();
        big.resize(MAX_THEME_IMAGE_BYTES, 0);
        assert!(ThemeImage::chosen("a.png", big.clone()).is_ok());
        big.push(0);
        assert_eq!(ThemeImage::chosen("a.png", big), Err(TOO_LARGE.to_owned()));
    }

    #[test]
    fn a_stored_image_is_the_same_until_its_file_changes() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("dusk.jpg");
        std::fs::write(&path, JPEG).expect("write");
        let image = ThemeImage::stored(&path).expect("a JPEG");
        assert_eq!(ThemeImage::stored(&path), Ok(image.clone()));
        std::fs::write(&path, PNG).expect("write");
        assert_ne!(ThemeImage::stored(&path), Ok(image.clone()));
        // It stopped being an image between the two reads.
        std::fs::write(&path, "text").expect("write");
        assert_eq!(image.bytes(), Err(NOT_AN_IMAGE.to_owned()));
        std::fs::remove_file(&path).expect("remove");
        assert!(image.bytes().expect_err("gone").contains("dusk.jpg"));
    }
}
