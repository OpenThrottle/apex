//! `triage.prepare` (plan 01a2c5bb): a thread ready to send, in a folder of its own, that works with
//! no network, runs nothing and adds no repository.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::Context as _;
use jsonrpsee::RpcModule;
use ot_api::domain::{Chat, ChatAccess, Repository};
use ot_api::{ChatSent, ComposerDraft, ComposerDraftTarget, OtApiServer as _, TriagePrepared};
use ot_service::{Config, Service};
use serde_json::json;

use crate::chat_prompt_length::params;

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
}

impl Rig {
    /// `source` is what the source is fetched from.
    async fn new(source: impl FnOnce(&Path) -> PathBuf) -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let logs = dir.path().join("logs");
        std::fs::create_dir(&logs)?;
        let home = ot_platform::home_dir().context("no home")?;
        let home = home.display();
        std::fs::write(
            logs.join("otd.log"),
            format!("ERROR {home}/x ghp_a1B2c3D4e5F6g7H8i9J0k1 went wrong\n"),
        )?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            log_dir: Some(logs),
            triage_source: file_url(&source(dir.path())),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        Ok(Self {
            dir,
            service,
            module,
        })
    }

    async fn prepare(&self, title: &str, body: &str) -> anyhow::Result<TriagePrepared> {
        let given = params(json!({ "title": title, "body": body, "driver": "codex" }))?;
        Ok(self.module.call("triage.prepare", given).await?)
    }

    async fn send(&self, chat: &Chat, driver: &str) -> anyhow::Result<ChatSent> {
        let given = params(json!({ "chatId": chat.id, "prompt": "go", "driver": driver }))?;
        Ok(self.module.call("chat.send", given).await?)
    }
}

/// `path` as git takes it in a URL, a drive included.
fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    format!("file:///{}", path.trim_start_matches('/'))
}

/// A repository with one commit on `main`.
fn origin(dir: &Path) -> PathBuf {
    let at = dir.join("origin");
    std::fs::create_dir(&at).expect("origin");
    std::fs::write(at.join("README.md"), "apex").expect("readme");
    for args in [
        &["init", "--quiet", "-b", "main"][..],
        &["add", "."],
        &["commit", "--quiet", "--no-verify", "-m", "one"],
    ] {
        let done = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-C"])
            .arg(&at)
            .args(args)
            .status()
            .expect("git");
        assert!(done.success(), "{args:?}");
    }
    at
}

#[tokio::test]
async fn a_triage_is_a_thread_that_waits_for_the_user() -> anyhow::Result<()> {
    let rig = Rig::new(origin).await?;
    let ready = rig.prepare("It hangs", "On resize.").await?;
    let folder = PathBuf::from(&ready.folder);
    assert!(folder.starts_with(rig.dir.path().join("triage")));

    // A test is a development build, so it gets `main` and the report says so.
    assert!(ready.has_source && ready.source.contains("development build"));
    assert!(folder.join("source/README.md").is_file());
    let report = std::fs::read_to_string(folder.join("report.md"))?;
    assert!(report.contains(&ready.source), "{report}");
    assert!(report.contains("It hangs") && report.contains("went wrong"));
    let home = ot_platform::home_dir().context("no home")?;
    assert!(!report.contains(&*home.to_string_lossy()), "{report}");
    assert!(!report.contains("ghp_a1B2"), "{report}");

    let chat = &ready.chat;
    assert_eq!(chat.title, "Triage: It hangs");
    assert_eq!(
        (chat.driver.as_str(), chat.access),
        ("codex", ChatAccess::Supervised)
    );
    assert_eq!(chat.own_folder(), Some(ready.folder.as_str()));
    let store = rig.service.store();
    assert!(
        store.list_chat_turns(chat.id).await?.is_empty(),
        "nothing ran"
    );

    let target = ComposerDraftTarget::Chat { chat_id: chat.id };
    let draft: Option<ComposerDraft> = rig
        .module
        .call("composer.draft.get", params(json!({ "target": target }))?)
        .await?;
    let draft = draft.expect("a draft");
    assert!(
        draft.text.ends_with("It hangs\n\nOn resize."),
        "{}",
        draft.text
    );
    let files: Vec<_> = draft
        .items
        .iter()
        .filter_map(|item| Some(item.attachment.as_ref()?.file_name.as_str()))
        .collect();
    assert_eq!(files, ["report.md", "playbook.md"]);

    let repositories: Vec<Repository> = rig
        .module
        .call("repository.list", jsonrpsee::core::EmptyServerParams::new())
        .await?;
    assert!(repositories.is_empty(), "{repositories:?}");
    Ok(())
}

#[tokio::test]
async fn it_works_without_a_network() -> anyhow::Result<()> {
    let rig = Rig::new(|dir| dir.join("nowhere")).await?;
    let ready = rig.prepare("", "").await?;
    assert!(!ready.has_source);
    let folder = PathBuf::from(&ready.folder);
    let report = std::fs::read_to_string(folder.join("report.md"))?;
    assert!(
        report.contains("Missing: OpenThrottle's source"),
        "{report}"
    );
    assert!(!folder.join("source").exists());
    assert!(folder.join("playbook.md").is_file());
    assert_eq!(ready.chat.title, "Triage an issue");
    Ok(())
}

#[tokio::test]
async fn it_sends_on_any_agent_without_a_repository() -> anyhow::Result<()> {
    let rig = Rig::new(|dir| dir.join("nowhere")).await?;
    let chat = rig.prepare("", "").await?.chat;
    // Claude Code needs a folder to work in, and has one. Switching to it before anything was said
    // ends no session.
    let sent = rig.send(&chat, "claude").await?;
    assert_eq!(sent.chat.driver, "claude");
    assert!(sent.turn.targets.is_empty());
    assert_eq!(sent.chat.own_folder(), chat.own_folder());
    let sessions = rig.service.store().agent_sessions(chat.id).await?;
    assert!(sessions.len() <= 1, "{sessions:?}");

    // It takes no repository, and says when its folder is gone.
    let more = params(json!({ "chatId": chat.id, "repositoryIds": [uuid()] }))?;
    let refused = rig
        .module
        .call::<_, Chat>("chat.addRepositories", more)
        .await;
    assert!(refused.is_err_and(|err| err.to_string().contains("its own folder")));
    std::fs::remove_dir_all(chat.own_folder().expect("a folder"))?;
    let refused = rig.send(&chat, "claude").await;
    assert!(refused.is_err_and(|err| err.to_string().contains("was deleted")));
    Ok(())
}

fn uuid() -> String {
    ot_api::domain::RepositoryId::new_v7().to_string()
}

#[tokio::test]
async fn old_triages_go_except_one_a_thread_uses() -> anyhow::Result<()> {
    let rig = Rig::new(origin).await?;
    let (used, deleted) = (rig.prepare("a", "").await?, rig.prepare("b", "").await?);
    let (store, root) = (rig.service.store(), rig.dir.path().join("triage"));
    store.delete_chat(deleted.chat.id).await?;
    // What `ot triage` leaves: a folder of no thread.
    let orphan = root.join("1000");
    std::fs::create_dir(&orphan)?;

    let now = SystemTime::now();
    assert_eq!(rig.service.sweep_triages(now).await?, 1);
    assert!(!orphan.exists() && Path::new(&deleted.folder).is_dir());

    let later = now + Duration::from_secs(8 * 24 * 60 * 60);
    assert_eq!(rig.service.sweep_triages(later).await?, 1);
    assert!(!Path::new(&deleted.folder).exists());
    assert!(Path::new(&used.folder).join("source/README.md").is_file());
    assert!(root.join("source.git").is_dir(), "still used");

    // With the last one the clone goes too.
    store.delete_chat(used.chat.id).await?;
    assert_eq!(rig.service.sweep_triages(later).await?, 1);
    assert!(!root.join("source.git").exists());
    Ok(())
}
