//! A pull request's files by the page (`pullRequests.files`), and all of them for whoever needs
//! every one.
//!
//! ```text
//! Files tab ──── pullRequests.files ──▶ one page ◀── kept 30 s, of one head commit ── forge
//! review guide ┐                          ▲
//! viewed marks ├─ every page, up to PULL_REQUEST_FILES_READ_MAX; short of all of them
//! revert, get  ┘  they say so
//! ```

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jsonrpsee::core::RpcResult;
use ot_api::domain::{
    PULL_REQUEST_FILES_READ_MAX, PullRequestDetail, PullRequestFile, PullRequestFilesPage,
    PullRequestPart, RepositoryId, UnixMillis,
};
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::pull_requests::{KEPT, TTL_MS, detail_error};

/// How often a reader of every file starts again because a push moved the pull request.
const RESTARTS_MAX: usize = 3;

type Key = (RepositoryId, u64);

/// The pages kept of one pull request, all of one head commit.
#[derive(Debug, Default)]
struct Kept {
    head_sha: Option<String>,
    /// By the cursor that asks for the page; none for the first.
    pages: HashMap<Option<String>, (UnixMillis, PullRequestFilesPage)>,
}

/// Pages of files read, by repository and number. A failure is never kept.
#[derive(Debug, Default)]
pub(crate) struct PullRequestFilesCache {
    kept: Mutex<HashMap<Key, Kept>>,
    /// Held while a page is read, so the Files tab and the viewed marks do not ask the forge for
    /// the same page at once.
    reading: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
}

impl PullRequestFilesCache {
    fn map(&self) -> MutexGuard<'_, HashMap<Key, Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(&self, key: Key) -> Arc<tokio::sync::Mutex<()>> {
        let mut reading = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        reading.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(reading.entry(key).or_default())
    }

    fn fresh(
        &self,
        key: Key,
        cursor: Option<&str>,
        now: UnixMillis,
    ) -> Option<PullRequestFilesPage> {
        let map = self.map();
        let (at, page) = map.get(&key)?.pages.get(&cursor.map(str::to_owned))?;
        (now.0.saturating_sub(at.0) < TTL_MS).then(|| page.clone())
    }

    fn keep(&self, key: Key, cursor: Option<&str>, now: UnixMillis, page: &PullRequestFilesPage) {
        let mut map = self.map();
        map.retain(|_, kept| {
            kept.pages
                .retain(|_, (at, _)| now.0.saturating_sub(at.0) < TTL_MS);
            !kept.pages.is_empty()
        });
        if map.len() >= KEPT {
            map.clear();
        }
        let kept = map.entry(key).or_default();
        if kept.head_sha != page.head_sha || page.restarted {
            kept.pages.clear();
            kept.head_sha.clone_from(&page.head_sha);
        }
        // The first page of what it is now, whatever was asked for.
        let cursor = cursor.filter(|_| !page.restarted).map(str::to_owned);
        let page = PullRequestFilesPage {
            restarted: false,
            ..page.clone()
        };
        kept.pages.insert(cursor, (now, page));
    }

    pub(crate) fn drop_one(&self, key: Key) {
        self.map().remove(&key);
    }

    /// Forget pages of a commit that is not `head`.
    pub(crate) fn drop_unless_at(&self, key: Key, head: &str) {
        let mut map = self.map();
        let old = map
            .get(&key)
            .and_then(|kept| kept.head_sha.as_deref())
            .is_some_and(|kept| kept != head);
        if old {
            map.remove(&key);
        }
    }
}

/// Every file of a pull request that could be read.
#[derive(Debug, Default)]
pub(crate) struct AllFiles {
    pub(crate) files: Vec<PullRequestFile>,
    pub(crate) head_sha: Option<String>,
    pub(crate) total: Option<u32>,
    pub(crate) diff_missing: Option<String>,
    /// Why `files` does not hold every file.
    pub(crate) left_out: Option<String>,
}

impl AllFiles {
    fn stop(&mut self, why: &str) {
        let read = self.files.len();
        self.left_out = Some(match self.total {
            Some(total) => format!("only {read} of the {total} files were read: {why}"),
            None => format!("only the first {read} files were read: {why}"),
        });
    }
}

fn differ(a: Option<&str>, b: Option<&str>) -> bool {
    a.zip(b).is_some_and(|(a, b)| a != b)
}

fn head_of(detail: &PullRequestDetail) -> Option<&str> {
    detail.head.as_ref().and_then(|head| head.sha.as_deref())
}

impl Service {
    pub(crate) async fn pull_requests_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<String>,
    ) -> RpcResult<PullRequestFilesPage> {
        self.files_page(repository_id, number, cursor.as_deref(), false)
            .await
    }

    /// One page of files. A kept one without its patches is given again only when `as_read`:
    /// whoever asks again wants them.
    async fn files_page(
        &self,
        repository_id: RepositoryId,
        number: u64,
        cursor: Option<&str>,
        as_read: bool,
    ) -> RpcResult<PullRequestFilesPage> {
        let key = (repository_id, number);
        let cache = &self.pull_request_files;
        let kept = || {
            cache
                .fresh(key, cursor, self.now())
                .filter(|page| as_read || page.diff_missing.is_none())
        };
        if let Some(page) = kept() {
            return Ok(page);
        }
        let turn = cache.turn(key);
        let _reading = turn.lock().await;
        if let Some(page) = kept() {
            return Ok(page);
        }
        let source = self.pull_request_forge(repository_id).await?;
        let page = source
            .pull_request_files(number, cursor, &CancellationToken::new())
            .await
            .map_err(detail_error)?;
        cache.keep(key, cursor, self.now(), &page);
        if let Some(head) = page.head_sha.as_deref() {
            self.pull_request_details.drop_unless_at(key, head);
        }
        Ok(page)
    }

    /// Which part of the files cannot be read now, going by the first page of them.
    pub(crate) async fn unread_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> Option<PullRequestPart> {
        match self.files_page(repository_id, number, None, true).await {
            Ok(page) => page.diff_missing.map(|_| PullRequestPart::Diff),
            Err(_) => Some(PullRequestPart::Files),
        }
    }

    /// Every file, page after page, up to [`PULL_REQUEST_FILES_READ_MAX`]. A page after the first
    /// that fails leaves the ones before it, and says so.
    pub(crate) async fn all_pull_request_files(
        &self,
        repository_id: RepositoryId,
        number: u64,
        as_read: bool,
    ) -> RpcResult<AllFiles> {
        let mut all = AllFiles::default();
        let mut cursor: Option<String> = None;
        let mut restarts = 0;
        loop {
            let read = self
                .files_page(repository_id, number, cursor.as_deref(), as_read)
                .await;
            let page = match read {
                Ok(page) => page,
                Err(err) if cursor.is_none() => return Err(err),
                Err(err) => {
                    all.stop(err.message());
                    return Ok(all);
                }
            };
            if page.restarted {
                restarts += 1;
                all = AllFiles::default();
            }
            all.files.extend(page.files);
            all.head_sha = page.head_sha;
            all.total = page.total;
            all.diff_missing = all.diff_missing.or(page.diff_missing);
            if page.next.is_none() {
                all.left_out = page.incomplete;
                return Ok(all);
            }
            if all.files.len() >= PULL_REQUEST_FILES_READ_MAX {
                all.stop(&format!(
                    "OpenThrottle reads no more than {PULL_REQUEST_FILES_READ_MAX} at once"
                ));
                return Ok(all);
            }
            if restarts > RESTARTS_MAX {
                all.stop("the pull request kept changing while they were read");
                return Ok(all);
            }
            cursor = page.next;
        }
    }

    /// Pull request `number` with its files, both of one head commit.
    pub(crate) async fn pull_request_in_full(
        &self,
        repository_id: RepositoryId,
        number: u64,
    ) -> RpcResult<PullRequestDetail> {
        let mut detail = self.pull_requests_get(repository_id, number).await?;
        let mut all = self
            .all_pull_request_files(repository_id, number, false)
            .await;
        // A push between the two: reading the files dropped the details kept of the old commit,
        // and reading those drops the files of an older one.
        if let Ok(read) = &all
            && differ(head_of(&detail), read.head_sha.as_deref())
        {
            detail = self.pull_requests_get(repository_id, number).await?;
            if differ(head_of(&detail), read.head_sha.as_deref()) {
                all = self
                    .all_pull_request_files(repository_id, number, false)
                    .await;
            }
        }
        match all {
            Ok(all) => {
                let apart = differ(head_of(&detail), all.head_sha.as_deref());
                detail.changed_files = detail.changed_files.or(all.total);
                detail.files = all.files;
                detail.files_left_out = all.left_out;
                if let Some(why) = all.diff_missing {
                    detail.mark_missing(PullRequestPart::Diff, why);
                }
                if apart {
                    let why = "the pull request changed while it was read";
                    detail.mark_missing(PullRequestPart::Diff, why);
                    detail.mark_missing(PullRequestPart::Files, why);
                }
            }
            Err(err) => {
                detail.mark_missing(PullRequestPart::Diff, err.message());
                detail.mark_missing(PullRequestPart::Files, err.message());
            }
        }
        Ok(detail)
    }
}

#[cfg(test)]
mod tests {
    use ot_issues::PULL_REQUEST_FILES_PAGE_SIZE as SIZE;

    use super::*;
    use crate::pull_requests::tests::fake_service;
    use ot_api::domain::PullRequestWrite;

    async fn push(service: &Service, repository: RepositoryId, number: u64) -> anyhow::Result<()> {
        let body = "/fake-push".to_owned();
        // Straight to the forge: otd is not told.
        let forge = service.pull_request_forge(repository).await?;
        forge
            .write_pull_request(
                number,
                &PullRequestWrite::Comment { body },
                &CancellationToken::new(),
            )
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn files_come_by_the_page_and_are_kept() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, fake, app) = fake_service(&dir).await?;
        fake.set_pull_request_files(485);
        let details = service.pull_requests_get(app, 15).await?;
        assert_eq!((details.files.len(), details.changed_files), (0, Some(485)));
        assert_eq!(fake.pull_request_files_read(), 0);

        let mut paths = Vec::new();
        let mut sizes = Vec::new();
        let mut cursor = None;
        loop {
            let page = service.pull_requests_files(app, 15, cursor.clone()).await?;
            assert_eq!(page.total, Some(485));
            sizes.push(page.files.len());
            paths.extend(page.files.into_iter().map(|file| file.path));
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(sizes, [SIZE, SIZE, SIZE, SIZE, 85]);
        let mut once = paths.clone();
        once.dedup();
        assert_eq!((paths.len(), once.len()), (485, 485));
        assert_eq!(fake.pull_request_files_read(), 5);

        // Everything that needs them all uses the same pages.
        let whole = service.pull_request_in_full(app, 15).await?;
        assert_eq!((whole.files.len(), whole.files_left_out), (485, None));
        assert_eq!(fake.pull_request_files_read(), 5);
        Ok(())
    }

    #[tokio::test]
    async fn past_the_limit_what_is_left_out_is_said() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, fake, app) = fake_service(&dir).await?;
        fake.set_pull_request_files(1234);
        let whole = service.pull_request_in_full(app, 15).await?;
        assert_eq!(whole.files.len(), PULL_REQUEST_FILES_READ_MAX);
        assert_eq!(whole.changed_files, Some(1234));
        assert_eq!(
            whole.files_left_out.as_deref(),
            Some(
                "only 1000 of the 1234 files were read: OpenThrottle reads no more than 1000 at once"
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failing_page_leaves_the_ones_before_it_and_is_asked_for_again() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let (service, fake, app) = fake_service(&dir).await?;
        fake.set_pull_request_files(250);
        fake.fail_pull_request_files_page(2);
        let first = service.pull_requests_files(app, 15, None).await?;
        let refused = service
            .pull_requests_files(app, 15, first.next.clone())
            .await;
        let why = refused.err().map(|err| err.message().to_owned());
        assert!(
            why.as_deref()
                .is_some_and(|why| why.contains("GitHub had a problem of its own")),
            "{why:?}"
        );
        let short = service.pull_request_in_full(app, 15).await?;
        assert_eq!(short.files.len(), SIZE);
        assert!(short.missing.is_empty());
        assert!(
            short
                .files_left_out
                .is_some_and(|why| why.starts_with("only 100 of the 250 files were read")),
        );

        fake.fail_pull_request_files_page(0);
        let second = service
            .pull_requests_files(app, 15, first.next.clone())
            .await?;
        assert_eq!(second.files.len(), SIZE);

        // Nothing at all: the details stay, and the files are unknown, not none.
        service.pull_request_files.drop_one((app, 15));
        fake.fail_pull_request_files_page(1);
        let none = service.pull_request_in_full(app, 15).await?;
        assert!(none.missing_reason(PullRequestPart::Files).is_some());
        assert!(none.diff_missing().is_some());
        Ok(())
    }

    #[tokio::test]
    async fn a_push_between_two_pages_starts_again() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (service, fake, app) = fake_service(&dir).await?;
        fake.set_pull_request_files(250);
        let old = service.pull_requests_get(app, 15).await?;
        let first = service.pull_requests_files(app, 15, None).await?;
        assert_eq!(first.head_sha.as_deref(), head_of(&old));
        push(&service, app, 15).await?;

        let again = service
            .pull_requests_files(app, 15, first.next.clone())
            .await?;
        assert!(again.restarted);
        assert_ne!(again.head_sha, first.head_sha);
        assert_eq!(again.files[0].path, first.files[0].path);
        // The details kept of the old commit went with it.
        let new = service.pull_requests_get(app, 15).await?;
        assert_eq!(again.head_sha.as_deref(), head_of(&new));
        // The new first page is kept as one.
        let reads = fake.pull_request_files_read();
        let first = service.pull_requests_files(app, 15, None).await?;
        assert!(!first.restarted);
        assert_eq!(fake.pull_request_files_read(), reads);

        // A reader of every file never mixes the two either.
        push(&service, app, 15).await?;
        let all = service.all_pull_request_files(app, 15, false).await?;
        assert_eq!((all.files.len(), all.left_out), (250, None));
        assert_ne!(all.head_sha, first.head_sha);
        let whole = service.pull_request_in_full(app, 15).await?;
        assert_eq!(head_of(&whole), all.head_sha.as_deref());
        assert!(whole.missing.is_empty());
        Ok(())
    }
}
