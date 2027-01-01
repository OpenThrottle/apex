//! `chat.addRepositories` and `chat.removePendingRepository` (OT plan a2a61f62, decision 11):
//! accepted at any time, with a repository the thread has, a queued one and a submodule of a
//! repository in the thread skipped rather than refused.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, ensure};
use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::OtApiServer as _;
use ot_api::domain::{
    Chat, ChatAccess, CheckoutId, CheckoutKind, NewChatTurn, NewCheckout, NewRepository,
    RepositoryId,
};
use ot_service::{Config, Service};
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

fn init(dir: &Path, name: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    git(dir, &["init", "-q", "-b", "main"])?;
    std::fs::write(dir.join("a.txt"), name)?;
    git(dir, &["add", "-A"])?;
    git(dir, &["commit", "-q", "-m", name])
}

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn register(
    service: &Service,
    name: &str,
    path: &Path,
) -> anyhow::Result<(RepositoryId, CheckoutId)> {
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: name.to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok((repository.id, checkout.id))
}

#[tokio::test]
async fn adding_repositories_queues_the_new_and_skips_the_rest() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = ot_platform::files::canonicalize(dir.path())?;
    let config = Config {
        model_dir: base.join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&base.join("otd.db"), config).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();

    let (apex_path, web_path, docs_path, shared_origin) = (
        base.join("apex"),
        base.join("web"),
        base.join("docs"),
        base.join("shared-origin"),
    );
    init(&apex_path, "apex")?;
    init(&web_path, "web")?;
    init(&docs_path, "docs")?;
    init(&shared_origin, "shared")?;
    git(
        &apex_path,
        &[
            "submodule",
            "add",
            "-q",
            shared_origin.to_str().context("path")?,
            "libs/shared",
        ],
    )?;
    git(&apex_path, &["commit", "-q", "-m", "submodule"])?;
    let (apex, apex_checkout) = register(&service, "apex", &apex_path).await?;
    let (web, _) = register(&service, "web", &web_path).await?;
    let (docs, _) = register(&service, "docs", &docs_path).await?;
    let (shared, _) = register(&service, "shared", &apex_path.join("libs/shared")).await?;

    let chat: Chat = module
        .call("chat.create", params(json!({"targets": [apex_checkout]}))?)
        .await?;
    let add = |ids: Vec<RepositoryId>| {
        let module = module.clone();
        async move {
            module
                .call::<_, Chat>(
                    "chat.addRepositories",
                    params(json!({"chatId": chat.id, "repositoryIds": ids}))?,
                )
                .await
                .map_err(anyhow::Error::from)
        }
    };

    // The repository the thread has, and a submodule of it, are no-ops.
    assert!(
        add(vec![apex, shared])
            .await?
            .pending_repository_ids
            .is_empty()
    );
    // A new one is queued; asking again changes nothing.
    assert_eq!(add(vec![web]).await?.pending_repository_ids, vec![web]);
    assert_eq!(add(vec![web]).await?.pending_repository_ids, vec![web]);

    // Accepted while a turn is running, too: the turn only reads the queue when it starts.
    let turn = service
        .store()
        .send_chat_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "work".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![apex_checkout],
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    service.store().start_chat_turn(turn.id).await?;
    assert!(service.store().chat_is_running(chat.id).await?);
    let queued = add(vec![docs]).await?;
    assert_eq!(queued.pending_repository_ids, vec![web, docs]);
    assert_eq!(queued.targets, vec![apex_checkout]);

    // Undo before it applies; a repository that is not queued is a no-op.
    for expected in [vec![docs], vec![docs]] {
        let after: Chat = module
            .call(
                "chat.removePendingRepository",
                params(json!({"chatId": chat.id, "repositoryId": web}))?,
            )
            .await?;
        assert_eq!(after.pending_repository_ids, expected);
    }

    // Refusals leave the queue alone.
    let none = module
        .call::<_, Chat>(
            "chat.addRepositories",
            params(json!({"chatId": chat.id, "repositoryIds": []}))?,
        )
        .await;
    assert!(none.is_err());
    let unknown = module
        .call::<_, Chat>(
            "chat.addRepositories",
            params(json!({"chatId": chat.id, "repositoryIds": [RepositoryId::new_v7()]}))?,
        )
        .await;
    assert!(unknown.is_err());
    let after = service.store().get_chat(chat.id).await?.context("chat")?;
    assert_eq!(after.pending_repository_ids, vec![docs]);
    Ok(())
}
