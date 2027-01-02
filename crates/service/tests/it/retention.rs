//! How long logs and captures are kept (OT plan 01a2bf4f, decision 16).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jsonrpsee::RpcModule;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository, SettingKey, SettingsScope};
use ot_api::{Base64Bytes, OtApiServer as _, RetentionPreview, StorageSummary, StorageUsage};
use ot_service::{Config, Service};
use serde_json::{Value, json};

use crate::chat_prompt_length::params;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1];

struct Fixture {
    dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    chat: Chat,
}

async fn fixture(log_files: Option<usize>) -> anyhow::Result<Fixture> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        log_dir: Some(dir.path().join("logs")),
        log_files,
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module = service.clone().into_rpc();
    let store = service.store();
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = module
        .call(
            "chat.create",
            params(json!({"targets": [checkout.id], "driver": "codex"}))?,
        )
        .await?;
    Ok(Fixture {
        dir,
        service,
        module,
        chat,
    })
}

impl Fixture {
    fn recordings(&self) -> PathBuf {
        self.dir
            .path()
            .join("chats")
            .join(self.chat.id.to_string())
            .join("recordings")
    }

    async fn keep(&self, key: SettingKey, days: Value) -> anyhow::Result<()> {
        self.service
            .settings_set(SettingsScope::Global, key, days)
            .await?;
        Ok(())
    }

    async fn removed(&self, chat: &Chat) -> anyhow::Result<Vec<String>> {
        Ok(self
            .module
            .call(
                "chat.removedCaptures",
                params(json!({ "chatId": chat.id }))?,
            )
            .await?)
    }

    async fn preview(&self, key: &str, value: Value) -> anyhow::Result<RetentionPreview> {
        Ok(self
            .module
            .call(
                "storage.retentionPreview",
                params(json!({ "key": key, "value": value }))?,
            )
            .await?)
    }
}

/// A file of 100 bytes last written `days` days ago.
fn aged(path: PathBuf, days: u32) -> anyhow::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, [0; 100])?;
    age(&path, days)?;
    Ok(path)
}

fn age(path: &Path, days: u32) -> anyhow::Result<()> {
    let file = std::fs::File::options().write(true).open(path)?;
    file.set_modified(SystemTime::now() - DAY * days)?;
    Ok(())
}

#[tokio::test]
async fn captures_past_their_days_go_and_the_thread_can_say_so() -> anyhow::Result<()> {
    let f = fixture(None).await?;
    let old = aged(f.recordings().join("recording-20261101-090000.gif"), 31)?;
    let crashed = aged(
        f.recordings().join(".tmp-recording-20261101-090500.gif"),
        31,
    )?;
    let recent = aged(f.recordings().join("recording-20261103-090000.gif"), 29)?;
    // What a sweep must never touch, however old: a sent attachment, a loop run's screenshot, a
    // file that is not a recording, and one a link leads out of the data folder to.
    let location = f.recordings().display().to_string();
    f.keep(SettingKey::AttachmentsLocation, json!(location))
        .await?;
    f.service
        .attachment_upload("recording-1.gif".to_owned(), Base64Bytes(PNG.to_vec()))
        .await?;
    let mut kept = Vec::new();
    for entry in std::fs::read_dir(f.recordings())? {
        let path = entry?.path();
        if ![&old, &crashed, &recent].contains(&&path) {
            age(&path, 400)?;
            kept.push(path);
        }
    }
    assert_eq!(kept.len(), 1, "the attachment's file: {kept:?}");
    kept.push(aged(f.dir.path().join("runs/r1/1-shot.png"), 400)?);
    kept.push(aged(f.recordings().join("notes.gif"), 400)?);
    let outside = tempfile::tempdir()?;
    kept.push(aged(
        outside.path().join("recording-20250101-000000.gif"),
        400,
    )?);
    let linked = ot_api::domain::ChatId::new_v7().to_string();
    let linked = f.dir.path().join("chats").join(linked);
    std::fs::create_dir_all(&linked)?;
    std::os::unix::fs::symlink(outside.path(), linked.join("recordings"))?;
    std::os::unix::fs::symlink(
        &kept[3],
        f.recordings().join("recording-20250101-000000.gif"),
    )?;

    // Forever by default.
    assert_eq!(f.service.sweep_captures().await?, 0);
    assert!(old.exists() && crashed.exists());
    assert!(f.removed(&f.chat).await?.is_empty());

    let usage: StorageUsage = f.module.call("storage.usage", params(json!({}))?).await?;
    assert_eq!(usage.capture_bytes, 300);
    assert_eq!(usage.retention.and_then(|kept| kept.capture_days), None);
    let preview = f.preview("captures.retentionDays", json!(30)).await?;
    assert_eq!((preview.files, preview.bytes), (2, 200));
    assert!(old.exists(), "a preview deletes nothing");
    assert!(f.preview("terminal.shell", json!(null)).await.is_err());

    // A thread whose message names it, as a fork's does, hears too; another does not.
    let gone = old.display().to_string();
    let other = || async {
        let target = f.chat.targets[0];
        let asked = params(json!({"targets": [target], "driver": "codex"}))?;
        anyhow::Ok(f.module.call::<_, Chat>("chat.create", asked).await?)
    };
    let (naming, silent) = (other().await?, other().await?);
    let _: Value = f
        .module
        .call(
            "chat.send",
            params(json!({"chatId": naming.id, "prompt": format!("see @{gone} again")}))?,
        )
        .await?;
    let mut list = f.service.store().subscribe_chat_list();

    // Saving it deletes at once.
    f.keep(SettingKey::CapturesRetentionDays, json!(30)).await?;
    assert!(!old.exists() && !crashed.exists());
    assert!(recent.exists());
    for path in &kept {
        assert!(path.exists(), "{}", path.display());
    }
    assert_eq!(f.removed(&f.chat).await?, std::slice::from_ref(&gone));

    assert_eq!(f.removed(&naming).await?, [gone]);
    assert!(f.removed(&silent).await?.is_empty());
    let mut told = std::collections::BTreeSet::new();
    while let Ok(item) = list.try_recv() {
        if let ot_store::ChatStreamItem::ListChanged(item) = item {
            told.insert(item.chat.id);
        }
    }
    assert!(told.contains(&f.chat.id) && told.contains(&naming.id));
    assert!(!told.contains(&silent.id));
    Ok(())
}

#[tokio::test]
async fn logs_past_their_days_go_but_never_todays_nor_a_file_of_another_name() -> anyhow::Result<()>
{
    let f = fixture(None).await?;
    let logs = f.dir.path().join("logs");
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .date();
    let name = |back: i64| -> anyhow::Result<PathBuf> {
        let day = today.checked_sub(jiff::Span::new().days(back))?;
        Ok(logs.join(format!("otd.{day}.log")))
    };
    for back in 0..10 {
        // Their age is the date in the name: a copied folder has new times.
        aged(name(back)?, 0)?;
    }
    let trace = |back: i64| -> anyhow::Result<PathBuf> {
        let day = today.checked_sub(jiff::Span::new().days(back))?;
        Ok(logs.join(format!("trace.{day}.jsonl")))
    };
    for back in [0, 8, 9] {
        aged(trace(back)?, 0)?;
    }
    let other = aged(logs.join("otd.2020-01-01.log.gz"), 900)?;
    let link = logs.join("otd.2020-01-01.log");
    std::os::unix::fs::symlink(&other, &link)?;

    // Three logs and two traces.
    assert_eq!(f.service.sweep_logs().await?, 5);
    assert!(name(6)?.exists() && !name(7)?.exists());
    assert!(trace(0)?.exists() && !trace(8)?.exists() && !trace(9)?.exists());
    aged(trace(3)?, 0)?;
    // Six logs and a trace.
    assert_eq!(f.preview("logs.retentionDays", json!(1)).await?.files, 7);
    f.keep(SettingKey::LogsRetentionDays, json!(1)).await?;
    assert!(name(0)?.exists() && !name(1)?.exists());
    assert!(trace(0)?.exists() && !trace(3)?.exists());
    assert!(other.exists() && link.symlink_metadata().is_ok());

    // `--log-files` wins: the appender alone deletes.
    let f = fixture(Some(3)).await?;
    let old = aged(f.dir.path().join("logs/otd.2020-01-01.log"), 900)?;
    assert_eq!(f.service.sweep_logs().await?, 0);
    f.keep(SettingKey::LogsRetentionDays, json!(1)).await?;
    assert!(old.exists());
    assert_eq!(f.preview("logs.retentionDays", json!(1)).await?.files, 0);
    // The appender knows nothing of trace files: they are kept to the same count here.
    let traces: Vec<PathBuf> = (1..=5)
        .map(|n| f.dir.path().join(format!("logs/trace.2020-01-0{n}.jsonl")))
        .collect();
    for path in &traces {
        aged(path.clone(), 0)?;
    }
    assert_eq!(f.service.sweep_logs().await?, 2);
    let kept: Vec<bool> = traces.iter().map(|path| path.exists()).collect();
    assert_eq!(kept, [false, false, true, true, true]);
    assert!(old.exists());
    Ok(())
}

#[tokio::test]
async fn the_folder_walks_stop_at_their_time_limit_and_say_so() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for cache in 0..20 {
        let tree = dir.path().join(format!("worktree-cache/{cache}/tree"));
        std::fs::create_dir_all(&tree)?;
        std::fs::write(tree.join("file"), [0; 100])?;
    }
    let call = async |limit| {
        let config = Config {
            model_dir: dir.path().join("no-model"),
            storage_walk_time: limit,
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.into_rpc();
        let summary: StorageSummary = module.call("storage.summary", params(json!({}))?).await?;
        assert!(summary.usage.database_bytes > 0);
        assert_eq!(
            summary.usage.worktree_cache_bytes, 0,
            "the summary walks nothing"
        );
        let usage: StorageUsage = module.call("storage.usage", params(json!({}))?).await?;
        assert_eq!(usage.database_bytes, summary.usage.database_bytes);
        anyhow::Ok((usage.worktree_cache_bytes, usage.worktree_cache_capped))
    };
    assert_eq!(call(Duration::from_secs(60)).await?, (2_000, false));
    assert_eq!(call(Duration::ZERO).await?, (0, true));
    // Well under the 60 s a client waits, and the 25 s `ot doctor` does.
    assert!(Config::default().storage_walk_time <= Duration::from_secs(15));
    Ok(())
}
