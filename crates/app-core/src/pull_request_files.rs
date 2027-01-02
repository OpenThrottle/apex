//! The files of a pull request's page, which arrive by the page after its details.
//!
//! The first page is asked for with the details, and the rest on "Load more files". All of them
//! are of one head commit: when otd answers that the pull request moved, what was loaded is
//! dropped for the new first page. Each patch is read into a [`FileDiff`] once, when it arrives.

use std::collections::HashSet;

use ot_client::FileDiff;
use ot_client::domain::{PullRequestFile, PullRequestFilesPage};

use crate::app::Intent;
use crate::pull_request_detail::file_diff;

/// How many files of a pull request are kept on the device: the first page.
pub(crate) const SAVED_MAX: usize = 100;

const MOVED: &str = "New commits were pushed, so the files were loaded again from the first.";

/// A file with what the page needs of it at every draw.
#[derive(Clone, Debug)]
pub(crate) struct LoadedFile {
    pub(crate) file: PullRequestFile,
    pub(crate) diff: FileDiff,
    /// What a viewed mark on it holds.
    pub(crate) hash: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    First,
    More,
}

/// What became of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answered {
    /// To a question nobody has any more.
    Stale,
    /// The files on the page are others than before.
    Changed,
    /// The same, or only more of them.
    Kept,
    /// Nothing was read, and the files that were there still are.
    Failed(String),
}

/// The files known so far.
#[derive(Clone, Debug, Default)]
pub(crate) struct LoadedFiles {
    list: Vec<LoadedFile>,
    /// A first page was read: an empty list is no files.
    known: bool,
    head_sha: Option<String>,
    next: Option<String>,
    total: Option<u32>,
    incomplete: Option<String>,
    diff_missing: Option<String>,
    /// Why the first page could not be read, with no files to show instead.
    failed: Option<String>,
    more_failed: Option<String>,
    notice: Option<String>,
    /// The linked machine they are read through.
    via: Option<String>,
    ask: u64,
    asked: Option<Asked>,
    /// Load more was pressed while the first page is read again.
    more_after: bool,
}

impl LoadedFiles {
    /// Nothing loaded, for another pull request: answers still on their way are not for it.
    pub(crate) fn emptied(&self) -> Self {
        Self {
            ask: self.ask + 1,
            ..Self::default()
        }
    }

    pub(crate) fn list(&self) -> &[LoadedFile] {
        &self.list
    }

    pub(crate) fn get(&self, path: &str) -> Option<&LoadedFile> {
        self.list.iter().find(|file| file.file.path == path)
    }

    pub(crate) const fn known(&self) -> bool {
        self.known
    }

    pub(crate) const fn loading(&self) -> bool {
        self.asked.is_some()
    }

    pub(crate) const fn loading_first(&self) -> bool {
        matches!(self.asked, Some(Asked::First))
    }

    pub(crate) fn head_sha(&self) -> Option<&str> {
        self.head_sha.as_deref()
    }

    pub(crate) fn via(&self) -> Option<&str> {
        self.via.as_deref()
    }

    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Why the patches, or all of the files, could not be read.
    pub(crate) fn diff_missing(&self) -> Option<&str> {
        self.diff_missing.as_deref().or(self.failed.as_deref())
    }

    /// Nothing follows what is loaded.
    pub(crate) const fn complete(&self) -> bool {
        self.known && self.next.is_none() && self.incomplete.is_none()
    }

    /// The last page asked for did not come: only the user asks for it again.
    pub(crate) const fn last_failed(&self) -> bool {
        self.more_failed.is_some()
    }

    pub(crate) const fn can_load_more(&self) -> bool {
        self.next.is_some()
    }

    /// How many files the pull request changes, as far as is known. `stated` is what its details
    /// say.
    pub(crate) fn total(&self, stated: Option<u32>) -> Option<u32> {
        let loaded = u32::try_from(self.list.len()).unwrap_or(u32::MAX);
        if self.complete() {
            return Some(loaded);
        }
        self.total.or(stated).map(|total| total.max(loaded))
    }

    /// Ask for the first page, through `via`: what the answer echoes.
    pub(crate) fn ask_first(&mut self, via: Option<String>) -> u64 {
        self.more_after |= self.asked == Some(Asked::More);
        self.via = via;
        self.asked = Some(Asked::First);
        self.ask += 1;
        self.ask
    }

    /// Ask for the next page: what the answer echoes, and its cursor.
    pub(crate) fn ask_more(&mut self) -> Option<(u64, String)> {
        let next = self.next.clone()?;
        match self.asked {
            Some(Asked::More) => return None,
            Some(Asked::First) => {
                self.more_after = true;
                return None;
            }
            None => {}
        }
        self.more_failed = None;
        self.notice = None;
        self.asked = Some(Asked::More);
        self.ask += 1;
        Some((self.ask, next))
    }

    /// Whether the next page is still wanted, now that the first one was read again.
    pub(crate) fn take_more_after(&mut self) -> bool {
        self.asked.is_none() && std::mem::take(&mut self.more_after)
    }

    /// The connection was lost: no answer comes.
    pub(crate) fn cut_off(&mut self) {
        self.ask += 1;
        self.asked = None;
        self.more_after = false;
    }

    /// Take the files from an otd that gives them with the details, or from the device's copy.
    pub(crate) fn install(&mut self, page: PullRequestFilesPage, failed: Option<String>) {
        self.cut_off();
        self.replace(page);
        self.known = failed.is_none();
        self.failed = failed;
    }

    /// Drop files that are of another commit than the page, which could not be read again.
    pub(crate) fn give_up(&mut self, why: String) {
        *self = Self {
            via: self.via.take(),
            failed: Some(why),
            ..self.emptied()
        };
    }

    fn replace(&mut self, page: PullRequestFilesPage) {
        let head = page.head_sha;
        self.list = loaded(page.files, head.as_deref());
        self.known = true;
        self.head_sha = head;
        self.next = page.next;
        self.total = page.total;
        self.incomplete = page.incomplete;
        self.diff_missing = page.diff_missing;
        self.failed = None;
        self.more_failed = None;
        self.notice = None;
    }

    pub(crate) fn answered(
        &mut self,
        ask: u64,
        outcome: Result<PullRequestFilesPage, String>,
    ) -> Answered {
        if ask != self.ask {
            return Answered::Stale;
        }
        let Some(asked) = self.asked.take() else {
            return Answered::Stale;
        };
        match (asked, outcome) {
            (Asked::First, Ok(page)) => self.take_first(page),
            (Asked::First, Err(why)) => {
                self.more_after = false;
                if self.list.is_empty() || self.diff_missing.is_some() {
                    if self.diff_missing.is_some() {
                        self.diff_missing = Some(why);
                    } else {
                        self.failed = Some(why);
                        self.known = false;
                    }
                    Answered::Kept
                } else {
                    Answered::Failed(why)
                }
            }
            (Asked::More, Ok(page)) => self.take_more(page),
            (Asked::More, Err(why)) => {
                self.more_failed = Some(why);
                Answered::Kept
            }
        }
    }

    fn take_first(&mut self, page: PullRequestFilesPage) -> Answered {
        let count = page.files.len();
        let same = self.head_sha == page.head_sha
            && page.diff_missing.is_none()
            && self.diff_missing.is_none()
            && self.list.len() > count
            && self
                .list
                .iter()
                .zip(&page.files)
                .all(|(had, now)| had.file == *now);
        if same {
            // What was loaded after it is still what follows.
            self.total = page.total;
            return Answered::Kept;
        }
        let moved = self.list.len() > count && self.head_sha != page.head_sha;
        self.replace(page);
        self.notice = moved.then(|| MOVED.to_owned());
        Answered::Changed
    }

    fn take_more(&mut self, page: PullRequestFilesPage) -> Answered {
        if page.restarted {
            self.replace(page);
            self.notice = Some(MOVED.to_owned());
            return Answered::Changed;
        }
        if let Some(why) = page.diff_missing.as_ref().filter(|_| {
            // Files without their patches are no page to add to files that have them.
            self.diff_missing.is_none()
        }) {
            self.more_failed = Some(why.clone());
            return Answered::Kept;
        }
        let mut more = loaded(page.files, self.head_sha.as_deref());
        {
            let had: HashSet<&str> = self.list.iter().map(|f| f.file.path.as_str()).collect();
            more.retain(|file| !had.contains(file.file.path.as_str()));
        }
        self.list.extend(more);
        self.next = page.next;
        self.total = page.total;
        self.incomplete = page.incomplete;
        Answered::Kept
    }

    /// The files to keep on the device.
    pub(crate) fn to_save(&self) -> Vec<PullRequestFile> {
        self.list
            .iter()
            .take(SAVED_MAX)
            .map(|file| file.file.clone())
            .collect()
    }

    /// The row after the last file, while there are more.
    pub(crate) fn more_view(
        &self,
        stated: Option<u32>,
        forge_url: &str,
        offline: bool,
    ) -> Option<PullRequestMoreFilesView> {
        if !self.known || self.complete() {
            return None;
        }
        let loaded = self.list.len();
        let loading = self.asked == Some(Asked::More) || (self.loading_first() && self.more_after);
        let can_ask = self.next.is_some();
        Some(PullRequestMoreFilesView {
            count_label: match self.total(stated) {
                Some(total) => format!("{loaded} of {total} files"),
                None => format!("{loaded} files so far"),
            },
            button_label: can_ask.then(|| {
                if loading {
                    "Loading more files…"
                } else if self.more_failed.is_some() {
                    "Try again"
                } else {
                    "Load more files"
                }
                .to_owned()
            }),
            loading,
            can_load: can_ask && !loading && !offline,
            error: self.more_failed.clone(),
            note: if can_ask {
                offline.then(|| "Offline: the rest loads once the connection is back.".to_owned())
            } else {
                self.incomplete.as_ref().map(|why| format!("{why}."))
            },
            open: (!can_ask && !forge_url.is_empty()).then(|| Intent::OpenUrl {
                url: forge_url.to_owned(),
            }),
        })
    }
}

fn loaded(files: Vec<PullRequestFile>, head: Option<&str>) -> Vec<LoadedFile> {
    files
        .into_iter()
        .map(|file| LoadedFile {
            diff: file_diff(&file),
            hash: file.viewed_hash(head),
            file,
        })
        .collect()
}

/// The row under the last loaded file: how many there are, and "Load more files".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMoreFilesView {
    /// "100 of 485 files".
    pub count_label: String,
    /// "Load more files", or "Try again" after a page that failed; none when the forge gives no
    /// more.
    pub button_label: Option<String>,
    pub loading: bool,
    pub can_load: bool,
    /// Why the last page could not be loaded.
    pub error: Option<String>,
    /// Why not every file can be loaded here.
    pub note: Option<String>,
    /// The pull request on its forge, which has the files that cannot be loaded here.
    pub open: Option<Intent>,
}

/// Said where the diff of a file goes that the forge gave no patch for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestFileNoteView {
    pub text: String,
    /// The file's changes on the forge.
    pub open: Option<Intent>,
}
