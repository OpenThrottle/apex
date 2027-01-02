//! otd deletes a thread's secret files by itself (plan 01a2c5bb), `chat.secrets.add`, `chat.startWithSecrets`
//! and `chat.secrets.remove`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(unix)]
use ot_agents::testing::FakeOp;
use ot_api::domain::{
    ChatSecretFile, CheckoutId, CheckoutKind, NewCheckout, NewRepository, UnixMillis,
    secret_file_reference,
};
use ot_api::{ChatSent, ChatSession, OtApiServer as _};
use ot_chat::secret_files::SecretFiles;
use ot_service::{Config, Service};
use ot_store::domain::{ChatAccess, ChatId, NewChat};
use serde_json::json;
use tokio::sync::watch;

use crate::chat_prompt_length::params;

const VALUE: &str = "hunter2-hunter2";

async fn open(dir: &Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

/// A file made as otd makes one.
async fn secret(service: &Service, dir: &Path) -> anyhow::Result<(ChatId, ChatSecretFile)> {
    let chat = service
        .store()
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: true,
            driver: "codex".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?;
    let files = SecretFiles::new(service.store().clone(), dir.join("thread-secrets"));
    let file = files
        .create(chat.id, "KEY", VALUE, UnixMillis::now())
        .await?;
    Ok((chat.id, file))
}

async fn gone(path: &str) -> anyhow::Result<()> {
    let (path, started) = (PathBuf::from(path), Instant::now());
    while path.exists() {
        anyhow::ensure!(started.elapsed() < Duration::from_secs(20), "still there");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_restarted_otd_knows_the_value_and_deletes_the_file_with_its_thread() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let (chat, file) = secret(&service, dir.path()).await?;
    drop(service);

    let service = open(dir.path()).await?;
    let (stop, shutdown) = watch::channel(false);
    let worker = service.spawn_worker(shutdown).await?;
    let scrubber = service.store().chat_scrubber(chat);
    let scrubber = scrubber.ok_or_else(|| anyhow::anyhow!("the value is not known"))?;
    assert_eq!(scrubber.text(VALUE), "[secret KEY]");
    assert!(Path::new(&file.path).exists());

    service.store().archive_chat(chat).await?;
    gone(&file.path).await?;
    let _ = stop.send(true);
    ot_service::stop_worker(worker).await?;
    Ok(())
}

#[tokio::test]
async fn remove_deletes_the_file_and_answers_without_the_value() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let (chat, file) = secret(&service, dir.path()).await?;
    let module = service.clone().into_rpc();
    let session = || async {
        let session = params(json!({ "chatId": chat }))?;
        anyhow::Ok(
            module
                .call::<_, ChatSession>("chat.session", session)
                .await?,
        )
    };
    assert_eq!(session().await?.secrets, std::slice::from_ref(&file));
    let removed: ChatSecretFile = module
        .call("chat.secrets.remove", params(json!({ "id": file.id }))?)
        .await?;
    assert!(removed.removed_at.is_some());
    assert_eq!(session().await?.secrets, []);
    assert!(!Path::new(&file.path).exists());
    assert!(!serde_json::to_string(&removed)?.contains(VALUE));
    let unknown = params(json!({ "id": ot_api::domain::ChatSecretId::new_v7() }))?;
    let missing = module
        .call::<_, ChatSecretFile>("chat.secrets.remove", unknown)
        .await;
    assert!(missing.is_err());
    Ok(())
}

/// A chat with no secret yet, and the checkout it works in.
async fn place(service: &Service, dir: &Path) -> anyhow::Result<CheckoutId> {
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(checkout.id)
}

/// Every byte otd wrote beside the files themselves.
fn database(dir: &Path) -> anyhow::Result<Vec<u8>> {
    let mut all = Vec::new();
    for name in ["otd.db", "otd.db-wal"] {
        let path = dir.join(name);
        if path.exists() {
            all.extend(std::fs::read(path)?);
        }
    }
    Ok(all)
}

fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

#[tokio::test]
async fn keys_given_to_a_thread_are_files_all_or_none() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let (chat, old) = secret(&service, dir.path()).await?;
    let module = service.clone().into_rpc();
    let add = |secrets: serde_json::Value| params(json!({ "chatId": chat, "secrets": secrets }));
    let refused = async |secrets: serde_json::Value| {
        let answer = module
            .call::<_, Vec<ChatSecretFile>>("chat.secrets.add", add(secrets)?)
            .await;
        let err = answer.err().map(|err| err.to_string()).unwrap_or_default();
        anyhow::ensure!(!err.contains("value-of"), "{err}");
        anyhow::Ok(err)
    };
    let fine = json!({ "name": "OTHER", "value": "value-of-other" });
    let taken = refused(json!([fine, { "name": "KEY", "value": "value-of-key" }])).await?;
    assert!(taken.contains("already has a secret called KEY"), "{taken}");
    assert!(
        refused(json!([fine, fine]))
            .await?
            .contains("two of the secrets")
    );
    let bad = refused(json!([fine, { "name": "../KEY", "value": "value-of-key" }])).await?;
    assert!(bad.contains("name is"), "{bad}");
    assert!(!refused(json!([])).await?.is_empty());
    assert_eq!(
        service.store().chat_secret_files(chat).await?,
        std::slice::from_ref(&old)
    );

    let made: Vec<ChatSecretFile> = module
        .call(
            "chat.secrets.add",
            add(json!([fine, { "name": "KEY", "value": "value-of-key", "replace": true }]))?,
        )
        .await?;
    let names: Vec<&str> = made.iter().map(|file| file.name.as_str()).collect();
    assert_eq!(names, ["OTHER", "KEY"]);
    assert_eq!(std::fs::read_to_string(&made[0].path)?, "value-of-other");
    assert_eq!(std::fs::read_to_string(&made[1].path)?, "value-of-key");
    assert_eq!(service.store().chat_secret_files(chat).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_new_threads_first_message_names_the_files_of_its_keys() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let checkout = place(&service, dir.path()).await?;
    let module = service.clone().into_rpc();
    let start = |secrets: serde_json::Value| {
        params(json!({
            "prompt": "Charge a card",
            "settings": { "targets": [checkout] },
            "secrets": secrets,
        }))
    };
    let secrets =
        json!([{ "name": "STRIPE", "value": VALUE }, { "name": "TWO", "value": "x y z" }]);
    let sent: ChatSent = module
        .call("chat.startWithSecrets", start(secrets)?)
        .await?;
    let files = service.store().chat_secret_files(sent.chat.id).await?;
    assert_eq!(files.len(), 2);
    assert_eq!(std::fs::read_to_string(&files[0].path)?, VALUE);
    assert_eq!(
        sent.turn.prompt,
        format!(
            "Charge a card\n\n{}\n{}",
            secret_file_reference("STRIPE", &files[0].path),
            secret_file_reference("TWO", &files[1].path),
        )
    );
    assert_eq!(sent.chat.title, "Charge a card");
    assert!(!holds(&database(dir.path())?, VALUE));
    Ok(())
}

#[tokio::test]
async fn nothing_is_sent_when_a_key_cannot_be_secured() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let checkout = place(&service, dir.path()).await?;
    let module = service.clone().into_rpc();
    let root = dir.path().join("thread-secrets");
    // Where the folder of the files goes.
    std::fs::write(&root, "in the way")?;
    let settings = json!({ "targets": [checkout] });
    for secrets in [
        json!([{ "name": "STRIPE", "value": VALUE }]),
        json!([{ "name": "a b", "value": VALUE }]),
        json!([]),
    ] {
        let start = json!({ "prompt": "go", "settings": settings, "secrets": secrets });
        let sent = module
            .call::<_, ChatSent>("chat.startWithSecrets", params(start)?)
            .await;
        assert!(sent.is_err());
    }
    for left in [
        "SELECT COUNT(*) FROM chats WHERE deleted_at IS NULL",
        "SELECT COUNT(*) FROM chat_turns",
    ] {
        let count: i64 = sqlx::query_scalar(left)
            .fetch_one(service.store().pool())
            .await?;
        assert_eq!(count, 0, "{left}");
    }
    assert!(!holds(&database(dir.path())?, VALUE));
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_reference_given_to_a_thread_is_resolved_by_otd() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let op = FakeOp::printing(VALUE)?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        op: op.cli(),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let checkout = place(&service, dir.path()).await?;
    let module = service.clone().into_rpc();
    let secret = |name: &str| json!([{ "name": name, "value": "op://Work/Stripe/key" }]);
    let start = json!({
        "prompt": "Charge a card",
        "settings": { "targets": [checkout] },
        "secrets": secret("FIRST"),
    });
    let sent: ChatSent = module.call("chat.startWithSecrets", params(start)?).await?;
    let add = json!({ "chatId": sent.chat.id, "secrets": secret("LATER") });
    let _: Vec<ChatSecretFile> = module.call("chat.secrets.add", params(add)?).await?;
    let files = service.store().chat_secret_files(sent.chat.id).await?;
    assert_eq!(files.len(), 2);
    for file in &files {
        assert_eq!(std::fs::read_to_string(&file.path)?, VALUE);
    }
    assert!(!holds(&database(dir.path())?, VALUE));
    Ok(())
}
