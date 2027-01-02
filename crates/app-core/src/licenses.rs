//! Settings › Open source licences (plan 01a2d21b): every component OpenThrottle ships, its
//! licence and the licence's full text.
//!
//! The list is the file `cargo xtask licenses` writes, built into the app, so the page needs no
//! otd and no network. It is decompressed only when the page is first opened, off the UI thread
//! ([`load`], run for [`Effect::LoadLicenses`]).

use std::io::Read;
use std::sync::{Arc, OnceLock};

use serde::Deserialize;

use crate::effect::Effect;

#[cfg(test)]
mod tests;

const BUNDLE: &[u8] = include_bytes!("../assets/licenses.json.gz");

/// The file's content: each licence text once, named by its index.
#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct Catalog {
    texts: Vec<String>,
    entries: Vec<Entry>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Entry {
    name: String,
    version: String,
    license: String,
    repository: String,
    authors: Vec<String>,
    note: String,
    files: Vec<File>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
struct File {
    name: String,
    text: usize,
}

impl Entry {
    /// Where the source is: the repository, or for a crate that names none, its crates.io page.
    fn source_url(&self) -> Option<String> {
        if crate::markdown::is_safe_link(&self.repository) {
            return Some(self.repository.clone());
        }
        (!self.version.is_empty())
            .then(|| format!("https://crates.io/crates/{}/{}", self.name, self.version))
    }
}

/// The bundled list, decompressed on the first call and kept. Call it off the UI thread.
///
/// # Errors
///
/// What was wrong with the file built into the app.
pub fn load() -> Result<Arc<Catalog>, String> {
    static LOADED: OnceLock<Result<Arc<Catalog>, String>> = OnceLock::new();
    LOADED.get_or_init(decode).clone()
}

fn decode() -> Result<Arc<Catalog>, String> {
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(BUNDLE)
        .read_to_end(&mut json)
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&json)
        .map(Arc::new)
        .map_err(|error| error.to_string())
}

/// What the user does on the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LicensesInput {
    /// Typed into the filter: words of a name or a licence.
    SetQuery { text: String },
    /// A row pressed, by its [`LicenseRow::index`].
    Open { index: u32 },
    /// The licence text closed.
    Close,
    /// Copy the open entry's licence text.
    Copy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Input(LicensesInput),
    Loaded(Result<Arc<Catalog>, String>),
}

/// One component in the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseRow {
    /// What [`LicensesInput::Open`] takes.
    pub index: u32,
    pub name: String,
    /// Empty for a component with no version.
    pub version: String,
    pub license: String,
}

/// One licence or notice file of a component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseFileView {
    pub name: String,
    pub text: String,
}

/// The component opened, with its full texts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LicenseDetailView {
    /// Its name and version.
    pub title: String,
    pub license: String,
    /// Empty when none are named.
    pub authors: String,
    /// Empty for most.
    pub note: String,
    pub source_url: Option<String>,
    pub files: Vec<LicenseFileView>,
}

/// The page. app-core decides every word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LicensesView {
    pub query: String,
    /// What the page says in place of the list: loading, a failure, or no match.
    pub status: Option<String>,
    /// How many are listed, out of how many.
    pub count: String,
    pub rows: Vec<LicenseRow>,
    pub detail: Option<LicenseDetailView>,
}

#[derive(Debug, Default)]
enum Load {
    #[default]
    NotAsked,
    Loading,
    Ready(Arc<Catalog>),
    Failed(String),
}

/// The page's state.
#[derive(Debug, Default)]
pub struct Licenses {
    shown: bool,
    load: Load,
    query: String,
    open: Option<usize>,
}

impl Licenses {
    /// Whether the page is on screen. Coming on screen the first time asks for the list.
    pub fn set_shown(&mut self, shown: bool) -> Vec<Effect> {
        if shown == self.shown {
            return Vec::new();
        }
        self.shown = shown;
        if !shown {
            self.open = None;
        } else if matches!(self.load, Load::NotAsked | Load::Failed(_)) {
            self.load = Load::Loading;
            return vec![Effect::LoadLicenses];
        }
        Vec::new()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Loaded(Ok(catalog)) => self.load = Load::Ready(catalog),
            Event::Loaded(Err(reason)) => self.load = Load::Failed(reason),
            Event::Input(LicensesInput::SetQuery { text }) => self.query = text,
            Event::Input(LicensesInput::Open { index }) => self.open = usize::try_from(index).ok(),
            Event::Input(LicensesInput::Close) => self.open = None,
            Event::Input(LicensesInput::Copy) => {
                if let Some(text) = self.open_text() {
                    return crate::app::toasts::copy_text_effects(text, "licence text");
                }
            }
        }
        Vec::new()
    }

    /// The open entry and its texts as one string, each file under its name when there are more
    /// than one.
    fn open_text(&self) -> Option<String> {
        let Load::Ready(catalog) = &self.load else {
            return None;
        };
        let entry = catalog.entries.get(self.open?)?;
        let many = entry.files.len() > 1;
        let parts: Vec<String> = entry
            .files
            .iter()
            .filter_map(|file| {
                let text = catalog.texts.get(file.text)?;
                Some(if many {
                    format!("{}\n\n{text}", file.name)
                } else {
                    text.clone()
                })
            })
            .collect();
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// Empty while the page is not on screen, so nothing is drawn or copied for it.
    #[must_use]
    pub fn view(&self) -> LicensesView {
        let mut view = LicensesView {
            query: self.query.clone(),
            ..LicensesView::default()
        };
        if !self.shown {
            return view;
        }
        let catalog = match &self.load {
            Load::Ready(catalog) => catalog,
            Load::Failed(reason) => {
                view.status = Some(format!("The licences could not be read: {reason}"));
                return view;
            }
            Load::NotAsked | Load::Loading => {
                view.status = Some("Loading…".to_owned());
                return view;
            }
        };
        let query = self.query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        view.rows = catalog
            .entries
            .iter()
            .zip(0_u32..)
            .filter(|(entry, _)| {
                let name = entry.name.to_lowercase();
                let license = entry.license.to_lowercase();
                words
                    .iter()
                    .all(|word| name.contains(word) || license.contains(word))
            })
            .map(|(entry, index)| LicenseRow {
                index,
                name: entry.name.clone(),
                version: entry.version.clone(),
                license: entry.license.clone(),
            })
            .collect();
        let total = catalog.entries.len();
        view.count = if words.is_empty() {
            format!("{total} components")
        } else {
            format!("{} of {total} components", view.rows.len())
        };
        if view.rows.is_empty() {
            view.status = Some(format!(
                "No name or licence matches “{}”.",
                self.query.trim()
            ));
        }
        view.detail = self
            .open
            .and_then(|index| catalog.entries.get(index))
            .map(|entry| LicenseDetailView {
                title: format!("{} {}", entry.name, entry.version)
                    .trim_end()
                    .to_owned(),
                license: entry.license.clone(),
                authors: entry.authors.join(", "),
                note: entry.note.clone(),
                source_url: entry.source_url(),
                files: entry
                    .files
                    .iter()
                    .filter_map(|file| {
                        Some(LicenseFileView {
                            name: file.name.clone(),
                            text: catalog.texts.get(file.text)?.clone(),
                        })
                    })
                    .collect(),
            });
        view
    }
}
