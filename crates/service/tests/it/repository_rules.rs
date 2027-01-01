//! "Always allow in this repository" over `chat.permission.*` and `repository.rules.*`, in process.

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::PushConfirmation;
use ot_api::domain::{
    ChatAccess, ChatId, ChatTurnId, CheckoutId, CheckoutKind, NewChat, NewChatTurn, NewCheckout,
    NewRepository, PermissionResolvedBy, RepositoryId, RepositoryRule,
};
use ot_api::{OtApiServer as _, RepositoryGrantOffer};
use ot_service::{Config, Service};
use serde_json::{Value, json};

struct Rig {
    _dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
}

fn object(value: Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let module = service.clone().into_rpc();
        Ok(Self {
            _dir: dir,
            service,
            module,
        })
    }

    async fn repository(&self, name: &str) -> anyhow::Result<RepositoryId> {
        Ok(self
            .service
            .store()
            .register_repository(NewRepository {
                name: name.to_owned(),
                remote_url: Some(format!("git@example.com:o/{name}.git")),
                default_branch: None,
                ..NewRepository::default()
            })
            .await?
            .id)
    }

    async fn checkout(
        &self,
        repository_id: RepositoryId,
        kind: CheckoutKind,
        path: &str,
    ) -> anyhow::Result<CheckoutId> {
        Ok(self
            .service
            .store()
            .register_checkout(NewCheckout {
                repository_id,
                kind,
                path: path.to_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id)
    }

    /// A new thread working in `targets`, its turn running.
    async fn thread(&self, targets: &[CheckoutId]) -> anyhow::Result<(ChatId, ChatTurnId)> {
        let store = self.service.store();
        let chat = store
            .create_chat(NewChat {
                id: None,
                title: "t".to_owned(),
                title_set_by_user: false,
                driver: "claude".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: targets.to_vec(),
            })
            .await?;
        let turn = store
            .append_turn(NewChatTurn {
                chat_id: chat.id,
                prompt: "go".to_owned(),
                model: None,
                effort: None,
                access: ChatAccess::Supervised,
                targets: targets.to_vec(),
                enqueue: false,
                subject: None,
                attachments: Vec::new(),
            })
            .await?;
        store.start_chat_turn(turn.id).await?;
        Ok((chat.id, turn.id))
    }

    /// Record a request, and say who answered it: none while it waits.
    async fn ask(
        &self,
        turn: ChatTurnId,
        id: &str,
        tool: &str,
        input: Value,
    ) -> anyhow::Result<Option<PermissionResolvedBy>> {
        Ok(self
            .service
            .store()
            .record_permission_request(turn, id, tool, &input, None, None)
            .await?
            .decided_by)
    }

    async fn offer(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        request: &str,
    ) -> anyhow::Result<Option<RepositoryGrantOffer>> {
        let params = object(json!({ "chatId": chat, "turnId": turn, "requestId": request }))?;
        Ok(self
            .module
            .call("chat.permission.repositoryOffer", params)
            .await?)
    }

    async fn allow_in_repository(
        &self,
        chat: ChatId,
        turn: ChatTurnId,
        request: &str,
    ) -> anyhow::Result<()> {
        let params = object(json!({
            "chatId": chat, "turnId": turn, "requestId": request,
            "decision": "alwaysAllowInRepository",
        }))?;
        Ok(self.module.call("chat.permission.respond", params).await?)
    }

    async fn rules(&self, repository: RepositoryId) -> anyhow::Result<Vec<RepositoryRule>> {
        let params = object(json!({ "repositoryId": repository }))?;
        Ok(self.module.call("repository.rules.list", params).await?)
    }
}

fn cargo_test() -> Value {
    json!({ "command": "cargo test" })
}

#[tokio::test]
async fn a_rule_covers_new_threads_and_worktrees_of_its_repository_only_until_revoked()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let apex = rig.repository("apex").await?;
    let web = rig.repository("web").await?;
    let primary = rig
        .checkout(apex, CheckoutKind::Primary, ot_platform::abs!("/w/apex"))
        .await?;
    let worktree = rig
        .checkout(apex, CheckoutKind::Worktree, ot_platform::abs!("/w/apex-2"))
        .await?;
    let other = rig
        .checkout(web, CheckoutKind::Primary, ot_platform::abs!("/w/web"))
        .await?;

    let (chat, turn) = rig.thread(&[primary]).await?;
    assert_eq!(rig.ask(turn, "r1", "Bash", cargo_test()).await?, None);
    let offer = rig.offer(chat, turn, "r1").await?.expect("an offer");
    assert_eq!(offer.repository_id, apex);
    assert_eq!(offer.repository_name, "apex");
    assert_eq!(
        offer.scopes[offer.default_scope as usize].subject(),
        "cargo test"
    );
    rig.allow_in_repository(chat, turn, "r1").await?;
    let edit = json!({ "file_path": ot_platform::abs!("/w/apex/src/a.rs") });
    assert_eq!(rig.ask(turn, "r2", "Edit", edit).await?, None);
    rig.allow_in_repository(chat, turn, "r2").await?;
    let rules: Vec<String> = rig
        .rules(apex)
        .await?
        .iter()
        .map(RepositoryRule::subject)
        .collect();
    assert_eq!(rules, ["cargo test", "Edit on src/a.rs"]);

    // A new thread in a new worktree.
    let (_, there) = rig.thread(&[worktree]).await?;
    let by = Some(PermissionResolvedBy::RepositoryRule);
    assert_eq!(rig.ask(there, "r3", "Bash", cargo_test()).await?, by);
    let same_file = json!({ "file_path": ot_platform::abs!("/w/apex-2/src/a.rs") });
    assert_eq!(rig.ask(there, "r4", "Edit", same_file).await?, by);

    // Another repository, and a thread of both where the command's cannot be told.
    let (_, elsewhere) = rig.thread(&[other]).await?;
    assert_eq!(rig.ask(elsewhere, "r5", "Bash", cargo_test()).await?, None);
    let their_file = json!({ "file_path": ot_platform::abs!("/w/web/src/a.rs") });
    assert_eq!(rig.ask(elsewhere, "r6", "Edit", their_file).await?, None);
    let (both_chat, both) = rig.thread(&[worktree, other]).await?;
    assert_eq!(rig.ask(both, "r7", "Bash", cargo_test()).await?, None);
    assert_eq!(rig.offer(both_chat, both, "r7").await?, None);
    let ours = json!({ "file_path": ot_platform::abs!("/w/apex-2/src/a.rs") });
    assert_eq!(rig.ask(both, "r8", "Edit", ours).await?, by);

    for rule in rig.rules(apex).await? {
        let params = object(json!({ "repositoryId": apex, "ruleId": rule.id }))?;
        let () = rig.module.call("repository.rules.revoke", params).await?;
    }
    assert_eq!(rig.ask(there, "r9", "Bash", cargo_test()).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_command_a_thread_rule_refuses_forms_no_repository_rule() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let apex = rig.repository("apex").await?;
    let primary = rig
        .checkout(apex, CheckoutKind::Primary, ot_platform::abs!("/w/apex"))
        .await?;
    let (chat, turn) = rig.thread(&[primary]).await?;
    rig.ask(turn, "r1", "Bash", json!({ "command": "rm -rf build" }))
        .await?;

    assert_eq!(rig.offer(chat, turn, "r1").await?, None);
    assert!(rig.allow_in_repository(chat, turn, "r1").await.is_err());
    assert!(rig.rules(apex).await?.is_empty());
    // The refusal answered nothing.
    assert!(
        rig.service
            .store()
            .pending_permission_request(turn)
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn a_push_request_names_the_hooks_and_a_rule_still_answers_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("apex");
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&path)
        .status()?;
    assert!(init.success());
    let hook = path.join(".git/hooks/pre-push");
    std::fs::create_dir_all(path.join(".git/hooks"))?;
    std::fs::write(&hook, "#!/bin/sh\n")?;
    ot_platform::files::set_mode(&hook, 0o755)?;

    let apex = rig.repository("apex").await?;
    let checkout = rig
        .checkout(apex, CheckoutKind::Primary, &path.to_string_lossy())
        .await?;
    let (chat, turn) = rig.thread(&[checkout]).await?;
    let hooks = async |request: &str| -> anyhow::Result<Vec<PushConfirmation>> {
        let params = object(json!({ "chatId": chat, "turnId": turn, "requestId": request }))?;
        Ok(rig.module.call("chat.permission.pushHooks", params).await?)
    };

    let push = json!({ "command": "git push origin main" });
    assert_eq!(rig.ask(turn, "r1", "Bash", push.clone()).await?, None);
    assert_eq!(
        hooks("r1").await?,
        [PushConfirmation {
            repository_name: "apex".to_owned(),
            hooks: vec!["pre-push".to_owned()],
        }]
    );
    let skipped = json!({ "command": "git push --no-verify" });
    rig.ask(turn, "r2", "Bash", skipped).await?;
    assert!(hooks("r2").await?.is_empty());
    rig.ask(turn, "r3", "Bash", cargo_test()).await?;
    assert!(hooks("r3").await?.is_empty());

    // P4: a rule the user made for the push keeps answering it.
    rig.allow_in_repository(chat, turn, "r1").await?;
    assert_eq!(
        rig.ask(turn, "r4", "Bash", push).await?,
        Some(PermissionResolvedBy::RepositoryRule)
    );
    Ok(())
}
