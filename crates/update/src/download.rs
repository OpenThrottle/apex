use std::io::Write as _;
use std::path::{Path, PathBuf};

use reqwest::header::USER_AGENT;
use sha2::{Digest, Sha256};

use crate::Asset;
use crate::feed::{Feed, FeedError};
use crate::sums::{VerifyError, hex};

/// Why a download was refused. The partial file is deleted in every case.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("`{0}` is not a plain file name")]
    BadName(String),
    #[error(transparent)]
    Feed(#[from] FeedError),
    #[error("the download stopped early: {0}")]
    Interrupted(String),
    #[error("{name} is {actual} bytes, not the {expected} the release lists")]
    SizeMismatch {
        name: String,
        expected: u64,
        actual: u64,
    },
    #[error("{name} does not match its SHA-256 in SHA256SUMS")]
    ChecksumMismatch { name: String },
    #[error("could not write the download: {0}")]
    Io(#[from] std::io::Error),
}

impl From<VerifyError> for DownloadError {
    fn from(e: VerifyError) -> Self {
        Self::Feed(e.into())
    }
}

impl Feed {
    /// Download `asset` into `dir` (created if missing) and return its path.
    ///
    /// It checks the signature on `SHA256SUMS` first, then streams to a temp file in `dir`, counting
    /// bytes and hashing as they arrive. The size must equal the asset's and the SHA-256 must be the
    /// one `SHA256SUMS` lists. Only then is the file renamed to the asset's name: any failure
    /// deletes the temp file, so `dir` never holds a file that was not checked.
    pub async fn download(&self, asset: &Asset, dir: &Path) -> Result<PathBuf, DownloadError> {
        self.download_with_progress(asset, dir, &mut |_| {}).await
    }

    /// [`Feed::download`], calling `on_progress` with the bytes received so far after each chunk.
    pub async fn download_with_progress(
        &self,
        asset: &Asset,
        dir: &Path,
        on_progress: &mut (dyn FnMut(u64) + Send),
    ) -> Result<PathBuf, DownloadError> {
        let name = &asset.name;
        if name.is_empty() || name == ".." || name == "." || name.contains(['/', '\\', '\0']) {
            return Err(DownloadError::BadName(name.clone()));
        }
        let sums = self.signed_sums(&asset.sums_url, &asset.sig_url).await?;
        let expected_hash = sums.hash_of(name)?.to_owned();

        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::Builder::new()
            .prefix(".ot-update-")
            .suffix(".part")
            .tempfile_in(dir)?;

        let mut response = self
            .client
            .get(&asset.url)
            .header(USER_AGENT, "ot-update")
            .send()
            .await
            .map_err(|e| DownloadError::Feed(crate::feed::offline(e)))?;
        if !response.status().is_success() {
            return Err(DownloadError::Feed(FeedError::Status(
                response.status().as_u16(),
            )));
        }
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| DownloadError::Interrupted(e.without_url().to_string()))?
        {
            received += chunk.len() as u64;
            if received > asset.size {
                return Err(DownloadError::SizeMismatch {
                    name: name.clone(),
                    expected: asset.size,
                    actual: received,
                });
            }
            hasher.update(&chunk);
            file.write_all(&chunk)?;
            on_progress(received);
        }
        if received != asset.size {
            return Err(DownloadError::SizeMismatch {
                name: name.clone(),
                expected: asset.size,
                actual: received,
            });
        }
        if hex(&hasher.finalize()) != expected_hash {
            return Err(DownloadError::ChecksumMismatch { name: name.clone() });
        }
        file.flush()?;
        let path = dir.join(name);
        file.persist(&path).map_err(|e| e.error)?;
        Ok(path)
    }
}
