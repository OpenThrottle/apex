//! How long `otd` keeps its own log files and the captures it saves by itself
//! (`logs.retentionDays`, `captures.retentionDays`, OT plan 01a2bf4f, decision 16).
//!
//! **Logs** are the daily `otd.<date>.log` files in the log folder, aged by the UTC date in their
//! name, as the appender names them. Seven days keeps seven files, today's among them, and today's is
//! never deleted. `otd --log-files` wins: the appender then keeps that many files and nothing here
//! deletes one.
//!
//! **Traces** are the daily `trace.<date>.jsonl` files beside them (`ot-trace`), kept as long as the
//! logs. With `--log-files` they are deleted here, keeping that many.
//!
//! **Captures** are the only files the browser and devices features leave on disk without being
//! asked to attach them: the Browser pane's recordings,
//! `<data dir>/chats/<chat id>/recordings/recording-*.gif`, and the `.tmp-` ones a crash left. They
//! are aged by modification time. Page captures, picked elements and device screenshots are answered
//! to the caller and stored, if at all, as attachments, which this never touches; nor does it look
//! anywhere else in the data folder (`runs/` holds the loops' screenshots).
//!
//! Only regular files with those names count, and no folder on the way is followed when it is a
//! symbolic link.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use jsonrpsee::core::RpcResult;
use ot_api::domain::{ChatId, DEFAULT_LOG_RETENTION_DAYS, SettingKey, SettingsScope};
use ot_api::{ApiError, RetentionPreview, StorageRetention};
use tokio::sync::watch;

use crate::Service;
use crate::browser_record::{CHATS_FOLDER, RECORDINGS_FOLDER};
use crate::rpc::store_error;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// One of `otd`'s daily log or trace files.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LogFile {
    path: PathBuf,
    bytes: u64,
    /// The UTC day it holds.
    day: jiff::civil::Date,
}

/// A recording, or what a crash left of one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Capture {
    path: PathBuf,
    bytes: u64,
    modified: SystemTime,
    chat_id: ChatId,
    /// A `.tmp-` file: no transcript ever named it.
    unfinished: bool,
}

/// The entries of `dir`, or none when it is missing, unreadable or a symbolic link.
fn entries(dir: &Path) -> Vec<std::fs::DirEntry> {
    let real = std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir());
    if !real {
        return Vec::new();
    }
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default()
}

/// The day an `otd.<date>.log` file holds; `None` for any other name.
fn log_day(name: &str) -> Option<jiff::civil::Date> {
    let text = name.strip_prefix("otd.")?.strip_suffix(".log")?;
    let day: jiff::civil::Date = text.parse().ok()?;
    // The parser takes other spellings; the appender writes only this one.
    (day.to_string() == text).then_some(day)
}

fn log_files(dir: &Path) -> Vec<LogFile> {
    dated_files(dir, log_day)
}

fn trace_files(dir: &Path) -> Vec<LogFile> {
    dated_files(dir, ot_trace::file_day)
}

/// The files of `dir` that `day_of` reads a day from the name of.
fn dated_files(dir: &Path, day_of: fn(&str) -> Option<jiff::civil::Date>) -> Vec<LogFile> {
    entries(dir)
        .into_iter()
        .filter_map(|entry| {
            let day = day_of(entry.file_name().to_str()?)?;
            // A directory entry's own metadata: a link is not followed.
            let meta = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some(LogFile {
                path: entry.path(),
                bytes: meta.len(),
                day,
            })
        })
        .collect()
}

/// The files of `logs` older than the newest `days` days, `today` being the first of them.
fn expired_logs(logs: Vec<LogFile>, days: u32, today: jiff::civil::Date) -> Vec<LogFile> {
    let back = jiff::Span::new().days(i64::from(days.max(1)) - 1);
    let Ok(oldest_kept) = today.checked_sub(back) else {
        return Vec::new();
    };
    logs.into_iter()
        .filter(|log| log.day < oldest_kept)
        .collect()
}

/// The log and trace files of `dir` past `days` days.
fn expired(dir: &Path, days: u32, today: jiff::civil::Date) -> Vec<LogFile> {
    let mut old = expired_logs(log_files(dir), days, today);
    old.extend(expired_logs(trace_files(dir), days, today));
    old
}

/// All but the newest `keep` of `files`, as the log appender counts them.
fn beyond(mut files: Vec<LogFile>, keep: usize) -> Vec<LogFile> {
    files.sort_unstable_by_key(|file| std::cmp::Reverse(file.day));
    files.split_off(files.len().min(keep.max(1)))
}

fn today() -> jiff::civil::Date {
    jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date()
}

fn captures(chats: &Path) -> Vec<Capture> {
    captures_until(chats, None).0
}

/// [`captures`], and whether it stopped at `until` with threads left to look at.
fn captures_until(chats: &Path, until: Option<Instant>) -> (Vec<Capture>, bool) {
    let mut found = Vec::new();
    for chat in entries(chats) {
        if until.is_some_and(|until| Instant::now() >= until) {
            return (found, true);
        }
        let Some(chat_id) = chat
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<ChatId>().ok())
        else {
            continue;
        };
        // `entries` refuses a link, so the thread's folder and its recordings are both checked.
        if !chat.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        for file in entries(&chat.path().join(RECORDINGS_FOLDER)) {
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            let finished = name.strip_prefix(".tmp-");
            let recording = finished.unwrap_or(name);
            if !(recording.starts_with("recording-") && recording.ends_with(".gif")) {
                continue;
            }
            let Some(meta) = file.metadata().ok().filter(std::fs::Metadata::is_file) else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            found.push(Capture {
                path: file.path(),
                bytes: meta.len(),
                modified,
                chat_id,
                unfinished: finished.is_some(),
            });
        }
    }
    (found, false)
}

/// The files of `captures` last written more than `days` days before `now`; none for `None`.
fn expired_captures(captures: Vec<Capture>, days: Option<u32>, now: SystemTime) -> Vec<Capture> {
    let Some(before) = days.and_then(|days| now.checked_sub(DAY * days.max(1))) else {
        return Vec::new();
    };
    captures
        .into_iter()
        .filter(|capture| capture.modified < before)
        .collect()
}

/// Delete `path`: whether this call did.
fn delete(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%err, path = %path.display(), "could not delete a file past its keeping");
            }
            false
        }
    }
}

fn days_of(value: &serde_json::Value) -> Option<u32> {
    value.as_u64().and_then(|days| u32::try_from(days).ok())
}

pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> RpcResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| ApiError::Internal(err.to_string()).into())
}

impl Service {
    fn chats_folder(&self) -> PathBuf {
        self.db_path.with_file_name(CHATS_FOLDER)
    }

    /// How long each is kept now.
    pub(crate) async fn storage_retention(&self) -> RpcResult<StorageRetention> {
        let read = async |key| {
            self.store
                .resolve_setting(key, None)
                .await
                .map_err(store_error)
        };
        Ok(StorageRetention {
            log_days: days_of(&read(SettingKey::LogsRetentionDays).await?.value)
                .unwrap_or(DEFAULT_LOG_RETENTION_DAYS),
            log_files: self
                .config
                .log_files
                .map(|files| u32::try_from(files).unwrap_or(u32::MAX)),
            capture_days: days_of(&read(SettingKey::CapturesRetentionDays).await?.value),
        })
    }

    /// The bytes `otd`'s log and trace files take, then its captures' and whether `until` cut those
    /// short.
    pub(crate) async fn retained_bytes(&self, until: Instant) -> RpcResult<(u64, (u64, bool))> {
        let (logs, chats) = (self.config.log_dir.clone(), self.chats_folder());
        blocking(move || {
            let logs = logs.map_or(0, |dir| {
                let files = log_files(&dir).into_iter().chain(trace_files(&dir));
                files.map(|f| f.bytes).sum()
            });
            let (captures, cut) = captures_until(&chats, Some(until));
            (logs, (captures.iter().map(|f| f.bytes).sum(), cut))
        })
        .await
    }

    /// What setting `key` to `value` would delete now.
    pub(crate) async fn storage_retention_preview(
        &self,
        key: SettingKey,
        value: &serde_json::Value,
    ) -> RpcResult<RetentionPreview> {
        let value = key
            .validate_for(value, SettingsScope::Global)
            .map_err(|err| ApiError::Invalid(err.to_string()))?;
        let sizes: Vec<u64> = match key {
            SettingKey::LogsRetentionDays => {
                let days = days_of(&value).unwrap_or(DEFAULT_LOG_RETENTION_DAYS);
                match self.aged_log_dir() {
                    Some(dir) => {
                        blocking(move || {
                            let old = expired(&dir, days, today());
                            old.iter().map(|f| f.bytes).collect()
                        })
                        .await?
                    }
                    None => Vec::new(),
                }
            }
            SettingKey::CapturesRetentionDays => {
                let (days, chats) = (days_of(&value), self.chats_folder());
                blocking(move || {
                    let old = expired_captures(captures(&chats), days, SystemTime::now());
                    old.iter().map(|f| f.bytes).collect()
                })
                .await?
            }
            _ => {
                return Err(ApiError::Invalid(format!(
                    "{} does not say how long something is kept",
                    key.as_str()
                ))
                .into());
            }
        };
        Ok(RetentionPreview {
            files: sizes.len() as u64,
            bytes: sizes.iter().sum(),
        })
    }

    /// The log folder, when age decides what is kept in it.
    fn aged_log_dir(&self) -> Option<PathBuf> {
        self.config
            .log_dir
            .clone()
            .filter(|_| self.config.log_files.is_none())
    }

    /// Delete the log and trace files older than `logs.retentionDays`, or with `--log-files` the
    /// trace files past that many. Returns how many it deleted.
    pub async fn sweep_logs(&self) -> RpcResult<usize> {
        let Some(dir) = self.config.log_dir.clone() else {
            return Ok(0);
        };
        let keep = self.config.log_files;
        let days = self.storage_retention().await?.log_days;
        let deleted = blocking(move || {
            let old = match keep {
                // The appender deletes the logs itself.
                Some(keep) => beyond(trace_files(&dir), keep),
                None => expired(&dir, days, today()),
            };
            old.iter().filter(|file| delete(&file.path)).count()
        })
        .await?;
        if deleted > 0 {
            tracing::info!(deleted, days, "deleted old log and trace files");
        }
        Ok(deleted)
    }

    /// Delete the captures older than `captures.retentionDays`, and remember each finished one, so
    /// the threads that link to it say it was removed. Returns how many files it deleted.
    pub async fn sweep_captures(&self) -> RpcResult<usize> {
        let Some(days) = self.storage_retention().await?.capture_days else {
            return Ok(0);
        };
        let chats = self.chats_folder();
        let expired =
            blocking(move || expired_captures(captures(&chats), Some(days), SystemTime::now()))
                .await?;
        // Remembered first: a crash in between leaves a file the next pass deletes, not a link
        // nothing explains.
        let mut by_chat: BTreeMap<ChatId, Vec<String>> = BTreeMap::new();
        for capture in expired.iter().filter(|capture| !capture.unfinished) {
            by_chat
                .entry(capture.chat_id)
                .or_default()
                .push(capture.path.to_string_lossy().into_owned());
        }
        for (chat_id, paths) in by_chat {
            self.store
                .record_removed_captures(chat_id, &paths)
                .await
                .map_err(store_error)?;
        }
        let deleted = blocking(move || {
            expired
                .iter()
                .filter(|capture| delete(&capture.path))
                .count()
        })
        .await?;
        if deleted > 0 {
            tracing::info!(deleted, days, "deleted old captures");
        }
        Ok(deleted)
    }

    /// Delete what is past its keeping, now and then as often as unsent attachments are.
    pub(crate) async fn retention_loop(&self, mut shutdown: watch::Receiver<bool>) {
        let every = self
            .config
            .attachment_sweep_every
            .max(Duration::from_millis(1));
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !*shutdown.borrow() {
            tokio::select! {
                _ = tick.tick() => {
                    self.apply_retention(SettingKey::LogsRetentionDays).await;
                    self.apply_retention(SettingKey::CapturesRetentionDays).await;
                    if let Err(err) = self.sweep_triages(SystemTime::now()).await {
                        tracing::warn!(%err, "could not delete old triages");
                    }
                }
                _ = shutdown.changed() => {}
            }
        }
    }

    /// Delete what `key` no longer keeps; a failure is logged and tried again at the next pass.
    pub(crate) async fn apply_retention(&self, key: SettingKey) {
        let swept = match key {
            SettingKey::LogsRetentionDays => self.sweep_logs().await,
            SettingKey::CapturesRetentionDays => self.sweep_captures().await,
            _ => return,
        };
        if let Err(err) = swept {
            tracing::warn!(%err, setting = key.as_str(), "could not delete what is past its keeping");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> jiff::civil::Date {
        text.parse().expect("a date")
    }

    #[test]
    fn only_the_appenders_own_names_are_logs() {
        assert_eq!(log_day("otd.2026-12-29.log"), Some(day("2026-12-29")));
        for other in [
            "otd.log",
            "otd.2026-13-01.log",
            "otd.20261229.log",
            "otd.2026-12-29.log.gz",
            "otd.2026-12-29-copy.log",
            "ot.2026-12-29.log",
            "notes.log",
        ] {
            assert_eq!(log_day(other), None, "{other}");
        }
    }

    #[test]
    fn seven_days_of_logs_keep_seven_files_and_never_todays() {
        let logs: Vec<LogFile> = (20..=29)
            .map(|n| LogFile {
                path: PathBuf::from(format!("otd.2026-12-{n}.log")),
                bytes: 1,
                day: day(&format!("2026-12-{n}")),
            })
            .collect();
        let today = day("2026-12-29");
        let gone = |days| -> Vec<String> {
            expired_logs(logs.clone(), days, today)
                .iter()
                .map(|log| log.day.to_string())
                .collect()
        };
        assert_eq!(gone(7), ["2026-12-20", "2026-12-21", "2026-12-22"]);
        assert_eq!(gone(1).len(), 9);
        assert!(!gone(1).contains(&"2026-12-29".to_owned()));
        assert!(gone(365).is_empty());
        // A clock that went back deletes nothing dated ahead of it.
        let kept = expired_logs(logs.clone(), 1, day("2026-12-20"));
        assert!(kept.is_empty());
    }
}
