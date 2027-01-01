//! otd's webhook relay client against a local relay (plan 01a2a1b8, W4 to W6): the real mailbox
//! logic of `ot-webhook-wire` behind a loopback HTTP server, one mailbox per account as the
//! Worker's Durable Objects are, on the same manual clock as otd.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http_body_util::{BodyExt as _, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use ot_agents::secrets::SecretValue;
use ot_api::OtApiServer as _;
use ot_api::domain::{
    Automation, AutomationAction, AutomationDraft, AutomationRun, AutomationRunStatus,
    AutomationRunTrigger, AutomationSpec, ChatAccess, CheckoutKind, DeliveryOutcome, Destination,
    NewAutomation, NewCheckout, NewRepository, Overlap, TurnStatus, UnixMillis, WebhookConfig,
    WebhookPreset, Workspace,
};
use ot_api::{WebhookRelayStatus, WebhookRelayUpdate};
use ot_relay_wire::{account_id, from_hex};
use ot_service::{Clock as _, Config, ManualClock, MemorySecretStore, SecretStore, Service};
use ot_store::NewWebhookEndpoint;
use ot_webhook_wire::{MemoryStore, Relay, Request, Response, Store as _, token_account};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

const PATIENCE: Duration = Duration::from_secs(30);
const HOUR_MS: i64 = 60 * 60 * 1000;

/// The relay, one mailbox per account.
#[derive(Clone)]
struct TestRelay {
    addr: SocketAddr,
    accounts: Arc<Mutex<HashMap<String, Relay<MemoryStore>>>>,
    clock: Arc<ManualClock>,
    /// How many acknowledgements to lose: the relay does not act on them and answers 500.
    drop_acks: Arc<AtomicUsize>,
    /// Requests served over HTTP, so all of them otd's.
    served: Arc<AtomicUsize>,
}

impl TestRelay {
    async fn start(clock: Arc<ManualClock>) -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let relay = Self {
            addr: listener.local_addr()?,
            accounts: Arc::default(),
            clock,
            drop_acks: Arc::default(),
            served: Arc::default(),
        };
        let serving = relay.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let relay = serving.clone();
                tokio::spawn(async move {
                    let service = service_fn(move |request| {
                        let relay = relay.clone();
                        async move { relay.serve(request).await }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(relay)
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.clock.now().0).unwrap_or(0)
    }

    /// The mailbox a request is for: a hook's token names it, a signed request's key does.
    fn account_of(request: &Request) -> Option<String> {
        if let Some(token) = request.target.strip_prefix("/h/") {
            return token_account(token.split('?').next()?).map(str::to_owned);
        }
        let key = request
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-ot-key"))?;
        Some(account_id(&from_hex(&key.1)?))
    }

    fn handle(&self, request: &Request) -> Response {
        let mut accounts = self.accounts.lock().expect("relay lock");
        let Some(account) = Self::account_of(request) else {
            return Relay::new(MemoryStore::new()).handle(self.now(), [0; 32], request);
        };
        if request.target.starts_with("/h/") && !accounts.contains_key(&account) {
            return Relay::new(MemoryStore::new()).handle(self.now(), [0; 32], request);
        }
        let mut entropy = [0u8; 32];
        getrandom::fill(&mut entropy).expect("randomness");
        accounts
            .entry(account)
            .or_insert_with(|| Relay::new(MemoryStore::new()))
            .handle(self.now(), entropy, request)
    }

    async fn serve(
        &self,
        request: hyper::Request<Incoming>,
    ) -> Result<hyper::Response<Full<Bytes>>, Infallible> {
        self.served.fetch_add(1, Ordering::SeqCst);
        let (parts, body) = request.into_parts();
        let body = body
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        let request = Request {
            method: parts.method.to_string(),
            target: parts
                .uri
                .path_and_query()
                .map(ToString::to_string)
                .unwrap_or_default(),
            headers: parts
                .headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
                .collect(),
            body: body.to_vec(),
            body_len: 0,
        };
        let lose = request.method == "DELETE"
            && request.target.starts_with("/v1/deliveries/")
            && self
                .drop_acks
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok();
        let response = if lose {
            Response {
                status: 500,
                body: Vec::new(),
                retry_for_ms: None,
            }
        } else {
            // A long poll that found nothing: look again a few times, briefly, then answer.
            let mut response = self.handle(&request);
            for _ in 0..3 {
                if response.retry_for_ms.is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                response = self.handle(&request);
            }
            response
        };
        Ok(hyper::Response::builder()
            .status(response.status)
            .body(Full::new(Bytes::from(response.body)))
            .unwrap_or_default())
    }

    /// A sender's `POST /h/<token>`.
    fn post(&self, token: &str, body: &[u8]) -> u16 {
        self.handle(&Request {
            method: "POST".into(),
            target: format!("/h/{token}"),
            headers: vec![("x-event".into(), "push".into())],
            body: body.to_vec(),
            body_len: 0,
        })
        .status
    }

    /// A sender's `POST /h/<token>` with these headers.
    fn post_with(&self, token: &str, headers: Vec<(String, String)>, body: &[u8]) -> u16 {
        self.handle(&Request {
            method: "POST".into(),
            target: format!("/h/{token}"),
            headers,
            body: body.to_vec(),
            body_len: 0,
        })
        .status
    }

    fn requests(&self) -> usize {
        self.served.load(Ordering::SeqCst)
    }

    /// Deliveries a mailbox still holds.
    fn pending(&self, account: &str) -> usize {
        self.accounts
            .lock()
            .expect("relay lock")
            .get(account)
            .map_or(0, |relay| relay.store().pending_count())
    }
}

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    secrets: Arc<MemorySecretStore>,
    clock: Arc<ManualClock>,
    relay: TestRelay,
}

struct Client {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl Client {
    async fn stop(self) -> anyhow::Result<()> {
        let _ = self.stop.send(true);
        Ok(self.task.await?)
    }
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = ot_platform::files::canonicalize(dir.path())?;
        let clock = Arc::new(ManualClock::new(UnixMillis(UnixMillis::now().0)));
        let secrets = Arc::new(MemorySecretStore::new());
        let config = Config {
            model_dir: base.join("no-model"),
            worktrees_root: base.join("worktrees"),
            clock: Arc::clone(&clock) as _,
            secrets: Some(Arc::clone(&secrets) as Arc<dyn SecretStore>),
            default_data_dir: Some(base.clone()),
            run_scheduler: false,
            ..Config::default()
        };
        let service = Service::open(&base.join("otd.db"), config).await?;
        let relay = TestRelay::start(Arc::clone(&clock)).await?;
        service
            .webhook_relay_set(WebhookRelayUpdate {
                url: Some(relay.url()),
            })
            .await?;
        Ok(Self {
            dir,
            service,
            secrets,
            clock,
            relay,
        })
    }

    fn client(&self) -> Client {
        let (stop, shutdown) = watch::channel(false);
        Client {
            stop,
            task: self.service.spawn_webhook_relay(shutdown),
        }
    }

    async fn automation(&self, name: &str) -> anyhow::Result<Automation> {
        let store = self.service.store();
        let now = self.clock.now().0;
        let repository = store
            .register_repository(NewRepository {
                id: None,
                name: format!("repo-{name}"),
                remote_url: None,
                default_branch: Some("main".to_owned()),
            })
            .await?;
        let checkout = store
            .register_checkout(NewCheckout {
                repository_id: repository.id,
                kind: CheckoutKind::Primary,
                path: format!("{}/{name}", ot_platform::abs!("/work")),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let draft = AutomationDraft {
            name: name.to_owned(),
            prompt: "A push: {{payload.ref}}".to_owned(),
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            when_busy: Default::default(),
            compact_between_runs: true,
            workspace: Workspace::Checkout {
                repository_id: repository.id,
                checkout_id: checkout.id,
            },
            spec: AutomationSpec::Webhook,
            timezone: "UTC".to_owned(),
            misfire: Default::default(),
            action: Default::default(),
            overlap: Default::default(),
            if_interrupted: Default::default(),
            agent_access: Default::default(),
            timeout_minutes: 15,
            notify_on_success: false,
            allowed_commands: Vec::new(),
            keep_worktrees: 5,
            keep_days: None,
            tags: Vec::new(),
        };
        let new = NewAutomation {
            id: None,
            draft,
            enabled: true,
            imported_cron: None,
            idempotency_key: None,
        };
        Ok(store.create_automation(new, UnixMillis(now)).await?)
    }

    /// A webhook automation that runs `line` in a folder of its own, which comes back with it.
    async fn command(&self, line: &str) -> anyhow::Result<(Automation, PathBuf)> {
        let mut automation = self.automation("command").await?;
        let store = self.service.store();
        let folder = ot_platform::files::canonicalize(self.dir.path())?.join("work");
        std::fs::create_dir_all(&folder)?;
        let Workspace::Checkout {
            repository_id,
            checkout_id,
        } = &mut automation.draft.workspace
        else {
            anyhow::bail!("not a checkout");
        };
        *checkout_id = store
            .register_checkout(NewCheckout {
                repository_id: *repository_id,
                kind: CheckoutKind::Worktree,
                path: folder.display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?
            .id;
        automation.draft.action = AutomationAction::Command {
            command: line.to_owned(),
        };
        let automation = store
            .update_automation(automation.id, automation.draft, self.clock.now())
            .await?;
        Ok((automation, folder))
    }

    /// The automation's only run, once it has completed.
    async fn completed(&self, automation: &Automation) -> anyhow::Result<AutomationRun> {
        let page = async || {
            let store = self.service.store();
            store.page_automation_runs(automation.id, None, 10).await
        };
        let run = until("the command ended", || async {
            let runs = page().await?.items;
            anyhow::ensure!(runs.len() <= 1, "{runs:?}");
            Ok(runs.into_iter().find(|run| !run.status.is_open()))
        })
        .await?;
        assert_eq!(run.status, AutomationRunStatus::Completed, "{run:?}");
        Ok(run)
    }

    async fn status(&self) -> anyhow::Result<WebhookRelayStatus> {
        Ok(self.service.webhook_relay_get().await?)
    }

    /// The URL's token of an automation, from the secret store.
    fn token(&self, automation: &Automation) -> anyhow::Result<String> {
        Ok(self
            .secrets
            .get(&format!("webhook/{}/token", automation.id))?
            .ok_or_else(|| anyhow::anyhow!("no token was issued"))?
            .expose()
            .to_owned())
    }

    /// Wait until the client has an account and a token for every automation given.
    async fn registered(&self, automations: &[&Automation]) -> anyhow::Result<String> {
        until("registered", || async {
            let status = self.status().await?;
            let mut ready = status.account.is_some() && status.connected;
            for automation in automations {
                ready &= self
                    .service
                    .store()
                    .get_automation_webhook(automation.id)
                    .await?
                    .is_some();
            }
            Ok(status.account.filter(|_| ready))
        })
        .await
    }

    /// A `generic` delivery signed with the automation's secret at the clock's time.
    fn post_signed(&self, automation: &Automation, body: &str) -> anyhow::Result<u16> {
        let secret = self.secret(automation)?;
        let at = self.clock.now().0 / 1000;
        let headers = vec![
            ("x-ot-timestamp".to_owned(), at.to_string()),
            (
                "x-ot-signature".to_owned(),
                ot_webhook::sign_generic(secret.as_bytes(), at, body.as_bytes()),
            ),
        ];
        Ok(self
            .relay
            .post_with(&self.token(automation)?, headers, body.as_bytes()))
    }

    fn secret(&self, automation: &Automation) -> anyhow::Result<String> {
        Ok(self
            .secrets
            .get(&format!("webhook/{}/secret", automation.id))?
            .ok_or_else(|| anyhow::anyhow!("no secret was issued"))?
            .expose()
            .to_owned())
    }

    /// Change an automation's webhook settings, keeping its token and secret.
    async fn configure(
        &self,
        automation: &Automation,
        change: impl FnOnce(&mut WebhookConfig),
    ) -> anyhow::Result<()> {
        let store = self.service.store();
        let endpoint = store
            .get_automation_webhook(automation.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no endpoint"))?;
        let mut config = endpoint.config;
        change(&mut config);
        store
            .set_automation_webhook(
                automation.id,
                NewWebhookEndpoint {
                    relay_endpoint_id: endpoint.relay_endpoint_id,
                    token_hash: endpoint.token_hash,
                    secret_ref: endpoint.secret_ref,
                    config,
                },
                self.clock.now(),
            )
            .await?;
        Ok(())
    }

    /// Wait until the automation has `count` recorded deliveries; they come back newest first.
    async fn deliveries(
        &self,
        automation: &Automation,
        count: usize,
    ) -> anyhow::Result<Vec<ot_api::domain::WebhookDelivery>> {
        until("deliveries decided", || async {
            let all = self
                .service
                .store()
                .list_webhook_deliveries(automation.id, self.clock.now())
                .await?;
            Ok((all.len() >= count).then_some(all))
        })
        .await
    }

    async fn runs(&self, automation: &Automation) -> anyhow::Result<usize> {
        Ok(self
            .service
            .store()
            .page_automation_runs(automation.id, None, 50)
            .await?
            .items
            .len())
    }

    /// Finish the automation's open run, so the next delivery does not overlap it.
    async fn settle(&self, automation: &Automation) -> anyhow::Result<()> {
        let store = self.service.store();
        if let Some(run) = store.open_automation_run(automation.id).await? {
            let turn = run.turn_id.ok_or_else(|| anyhow::anyhow!("no turn"))?;
            store
                .finish_chat_turn(turn, TurnStatus::Completed, None, None)
                .await?;
        }
        until("the run settled", || async {
            Ok(store
                .open_automation_run(automation.id)
                .await?
                .is_none()
                .then_some(()))
        })
        .await
    }

    async fn inbox(&self) -> anyhow::Result<usize> {
        Ok(self.service.store().webhook_inbox_all().await?.len())
    }
}

async fn until<T, F, Fut>(what: &str, mut check: F) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Option<T>>>,
{
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        if let Some(found) = check().await? {
            return Ok(found);
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn deliveries_sent_while_otd_is_stopped_arrive_when_it_starts() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let first = rig.client();
    let account = rig.registered(&[&automation]).await?;
    first.stop().await?;

    let token = rig.token(&automation)?;
    assert_eq!(rig.relay.post(&token, br#"{"ref":"a"}"#), 202);
    assert_eq!(rig.relay.post(&token, br#"{"ref":"b"}"#), 202);
    assert_eq!(rig.inbox().await?, 0, "nothing arrives while otd is off");
    assert_eq!(rig.relay.pending(&account), 2);

    let second = rig.client();
    until("both deliveries in the inbox", || async {
        Ok((rig.inbox().await? == 2).then_some(()))
    })
    .await?;
    until("the relay's copies dropped", || async {
        Ok((rig.relay.pending(&account) == 0).then_some(()))
    })
    .await?;
    let inbox = rig.service.store().webhook_inbox_all().await?;
    assert!(inbox.iter().all(|d| d.status == "accepted"));
    let body: serde_json::Value = serde_json::from_slice(&inbox[0].request)?;
    assert_eq!(body["method"], "POST");
    // The intake marks a delivery handled after the relay's copy is dropped. Both are unsigned,
    // so it refuses them: neither may be left waiting.
    let status = until("both deliveries decided", || async {
        let status = rig.status().await?;
        Ok((status.inbox_pending == 0).then_some(status))
    })
    .await?;
    assert!(status.connected);
    assert!(status.last_pull_at.is_some());
    second.stop().await
}

#[tokio::test]
async fn a_webhook_made_before_the_first_registration_keeps_its_url_and_secret()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let draft = rig.automation("template").await?.draft;
    let created = rig
        .service
        .automation_create_webhook(
            NewAutomation {
                id: None,
                draft,
                enabled: true,
                imported_cron: None,
                idempotency_key: None,
            },
            WebhookConfig::default(),
        )
        .await?;
    let automation = created.item.automation;

    let client = rig.client();
    rig.registered(&[&automation]).await?;

    assert!(created.url.ends_with(&rig.token(&automation)?));
    assert_eq!(created.secret, rig.secret(&automation)?);
    assert_eq!(rig.relay.post(&rig.token(&automation)?, b"{}"), 202);
    assert!(rig.status().await?.sender_updates.is_empty());
    client.stop().await
}

#[tokio::test]
async fn an_acknowledgement_lost_in_flight_does_not_deliver_twice() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    let account = rig.registered(&[&automation]).await?;

    rig.relay.drop_acks.store(1, Ordering::SeqCst);
    assert_eq!(rig.relay.post(&rig.token(&automation)?, b"{}"), 202);
    until("the delivery in the inbox", || async {
        Ok((rig.inbox().await? == 1).then_some(()))
    })
    .await?;
    // The first acknowledgement was lost, so the relay returns it again; the second one lands.
    until("the relay's copy dropped", || async {
        Ok((rig.relay.pending(&account) == 0).then_some(()))
    })
    .await?;
    assert_eq!(
        rig.relay.drop_acks.load(Ordering::SeqCst),
        0,
        "one ack was lost"
    );
    assert_eq!(rig.inbox().await?, 1, "the repeat inserted nothing");
    client.stop().await
}

#[tokio::test]
async fn a_delivery_that_expires_unseen_shows_as_a_gap_until_dismissed() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let first = rig.client();
    rig.registered(&[&automation]).await?;
    first.stop().await?;

    assert_eq!(rig.relay.post(&rig.token(&automation)?, b"{}"), 202);
    rig.clock
        .advance(Duration::from_millis(u64::try_from(25 * HOUR_MS)?));

    let second = rig.client();
    let status = until("the gap", || async {
        let status = rig.status().await?;
        Ok(status.gap.is_some().then_some(status))
    })
    .await?;
    assert_eq!(status.gap.as_ref().map(|g| g.expired), Some(1));
    assert_eq!(
        rig.inbox().await?,
        0,
        "an expired delivery is never delivered"
    );

    let after = rig.service.webhook_relay_dismiss(None).await?;
    assert_eq!(after.gap, None);
    second.stop().await
}

#[tokio::test]
async fn losing_the_keys_makes_a_new_account_and_flags_every_webhook_automation()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let one = rig.automation("one").await?;
    let two = rig.automation("two").await?;
    let first = rig.client();
    let old_account = rig.registered(&[&one, &two]).await?;
    first.stop().await?;
    let store = rig.service.store();
    let old_hash = store
        .get_automation_webhook(one.id)
        .await?
        .expect("endpoint")
        .token_hash;
    let old_token = rig.token(&one)?;
    assert!(
        rig.status().await?.sender_updates.is_empty(),
        "a first registration flags nothing"
    );

    // The Keychain items are gone: a new Mac, or a wiped login keychain.
    rig.secrets.delete("webhook-relay/sign-seed")?;
    rig.secrets.delete("webhook-relay/seal-secret")?;
    let second = rig.client();
    let status = until("a new account", || async {
        let status = rig.status().await?;
        Ok((status.account.is_some()
            && status.account.as_deref() != Some(old_account.as_str())
            && status.sender_updates.len() == 2)
            .then_some(status))
    })
    .await?;
    for update in &status.sender_updates {
        let url = update.url.as_deref().unwrap_or_default();
        assert!(url.starts_with(&format!("{}/h/", rig.relay.url())), "{url}");
        assert_eq!(update.secret.as_deref().map(str::len), Some(64));
    }
    let new = store
        .get_automation_webhook(one.id)
        .await?
        .expect("endpoint");
    assert_ne!(new.token_hash, old_hash);
    assert_ne!(rig.token(&one)?, old_token);
    // The old account is not reachable without its key, so the old URL lives on in a mailbox
    // nobody pulls (it expires after 30 days); what matters is that nothing there reaches otd.
    let account = status.account.clone().unwrap_or_default();
    rig.relay.post(&old_token, b"{}");
    assert_eq!(rig.relay.pending(&account), 0);
    assert_eq!(rig.relay.post(&rig.token(&one)?, b"{}"), 202);

    // Dismissing one clears only that automation.
    let after = rig.service.webhook_relay_dismiss(Some(one.id)).await?;
    assert_eq!(after.sender_updates.len(), 1);
    assert_eq!(after.sender_updates[0].automation_id, two.id);
    second.stop().await
}

/// Two otds on one Keychain, the second on a copy of the first's data folder: the worst case, as
/// the automation ids are the same too.
#[tokio::test]
async fn a_second_data_folder_on_the_same_keychain_is_another_account() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    // The names an install from before folders had their own: they stay the default folder's.
    let seed = "11".repeat(32);
    let old_keys = [
        ("webhook-relay/sign-seed", seed.clone()),
        ("webhook-relay/seal-secret", "22".repeat(32)),
    ];
    for (name, value) in &old_keys {
        rig.secrets.put(name, &SecretValue::new(value.as_str()))?;
    }
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    let account = rig.registered(&[&automation]).await?;
    let key: [u8; 32] = from_hex(&seed)
        .and_then(|bytes| bytes.try_into().ok())
        .expect("a seed");
    assert_eq!(
        account,
        account_id(&ot_webhook_wire::sign::public_key(&key))
    );
    let (token, secret) = (rig.token(&automation)?, rig.secret(&automation)?);
    client.stop().await?;

    let copy = tempfile::tempdir()?;
    let db = copy.path().join("otd.db");
    sqlx::query("VACUUM INTO ?")
        .bind(db.display().to_string())
        .execute(rig.service.store().pool())
        .await?;
    let config = Config {
        model_dir: copy.path().join("no-model"),
        clock: Arc::clone(&rig.clock) as _,
        secrets: Some(Arc::clone(&rig.secrets) as Arc<dyn SecretStore>),
        default_data_dir: Some(rig.dir.path().to_owned()),
        run_scheduler: false,
        ..Config::default()
    };
    let second = Service::open(&db, config).await?;
    second
        .webhook_relay_set(WebhookRelayUpdate {
            url: Some(rig.relay.url()),
        })
        .await?;
    let (stop, shutdown) = watch::channel(false);
    let second_client = Client {
        stop,
        task: second.spawn_webhook_relay(shutdown),
    };
    let status = until("the second otd's own account", || async {
        let status = second.webhook_relay_get().await?;
        let own = status.account.as_ref().is_some_and(|own| *own != account);
        Ok((own && status.connected).then_some(status))
    })
    .await?;
    assert_eq!(
        status.sender_updates.len(),
        1,
        "the copy has a URL of its own"
    );
    let copied_url = status.sender_updates[0].url.clone().unwrap_or_default();
    assert!(!copied_url.is_empty() && !copied_url.ends_with(&token));

    // The first otd's delivery waits for it while only the second one runs.
    assert_eq!(rig.token(&automation)?, token);
    assert_eq!(rig.secret(&automation)?, secret);
    for (name, value) in &old_keys {
        let kept = rig.secrets.get(name)?.expect("the key");
        assert_eq!(kept.expose(), value);
    }
    assert_eq!(rig.post_signed(&automation, r#"{"ref":"a"}"#)?, 202);
    let polled = rig.relay.requests();
    until("the second otd polls again", || async {
        Ok((rig.relay.requests() >= polled + 2).then_some(()))
    })
    .await?;
    assert_eq!(rig.relay.pending(&account), 1);
    assert_eq!(second.store().webhook_inbox_all().await?.len(), 0);

    let client = rig.client();
    let deliveries = rig.deliveries(&automation, 1).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::Accepted);
    assert_eq!(rig.registered(&[&automation]).await?, account);
    assert!(rig.status().await?.sender_updates.is_empty());
    client.stop().await?;
    second_client.stop().await
}

#[tokio::test]
async fn an_empty_address_is_the_hosted_relay_and_a_bad_one_is_refused() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    // No client runs here, so nothing is dialed.
    let status = rig
        .service
        .webhook_relay_set(WebhookRelayUpdate {
            url: Some(String::new()),
        })
        .await?;
    assert!(status.default_url);
    assert_eq!(status.url, ot_service::DEFAULT_WEBHOOK_RELAY_URL);
    assert!(status.url.starts_with("https://"));
    // An address that is not https, or not a URL, is refused.
    let refused = rig
        .service
        .webhook_relay_set(WebhookRelayUpdate {
            url: Some("http://example.com".to_owned()),
        })
        .await;
    assert!(refused.is_err());
    Ok(())
}

#[tokio::test]
async fn otd_contacts_the_relay_only_while_a_webhook_automation_needs_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let client = rig.client();
    // Long enough for a client that dials at once to have registered.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.relay.requests(), 0);
    let status = rig.status().await?;
    assert!(status.idle && status.account.is_none() && status.error.is_none());

    // A webhook made while otd runs wakes the client.
    let draft = rig.automation("template").await?;
    let created = rig
        .service
        .automation_create_webhook(
            NewAutomation {
                id: None,
                draft: draft.draft.clone(),
                enabled: true,
                imported_cron: None,
                idempotency_key: None,
            },
            WebhookConfig::default(),
        )
        .await?;
    let automation = created.item.automation;
    rig.registered(&[&automation]).await?;
    assert!(!rig.status().await?.idle);
    let token = rig.token(&automation)?;

    // The last one deleted: its URL is revoked at the relay, then the polling stops.
    let store = rig.service.store();
    store.delete_automation(draft.id, rig.clock.now()).await?;
    store
        .delete_automation(automation.id, rig.clock.now())
        .await?;
    until("the relay left alone", || async {
        let status = rig.status().await?;
        Ok((status.idle && !status.connected).then_some(()))
    })
    .await?;
    assert_eq!(rig.relay.post(&token, b"{}"), 404);
    let before = rig.relay.requests();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(rig.relay.requests(), before);
    client.stop().await
}

fn outcomes(deliveries: &[ot_api::domain::WebhookDelivery]) -> Vec<DeliveryOutcome> {
    // Oldest first, so a test reads in the order the deliveries were sent.
    deliveries.iter().rev().map(|d| d.outcome).collect()
}

#[tokio::test]
async fn a_signed_delivery_starts_a_run_with_the_wrapped_prompt() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    assert_eq!(
        rig.post_signed(&automation, r#"{"ref":"refs/heads/main"}"#)?,
        202
    );
    let deliveries = rig.deliveries(&automation, 1).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::Accepted);
    let prompt = deliveries[0].rendered_prompt.clone().unwrap_or_default();
    assert!(prompt.contains("<webhook-data-"), "{prompt}");
    assert!(prompt.contains("refs/heads/main"));
    let runs = rig
        .service
        .store()
        .page_automation_runs(automation.id, None, 10)
        .await?;
    assert_eq!(runs.items.len(), 1);
    assert_eq!(runs.items[0].trigger, AutomationRunTrigger::Webhook);
    assert_eq!(deliveries[0].run_id, Some(runs.items[0].id));
    client.stop().await
}

#[tokio::test]
async fn an_unsigned_delivery_is_refused_with_its_reason_and_writes_no_run() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    assert_eq!(rig.relay.post(&rig.token(&automation)?, b"{}"), 202);
    let deliveries = rig.deliveries(&automation, 1).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::BadSignature);
    assert!(
        deliveries[0]
            .reason
            .as_deref()
            .is_some_and(|r| !r.is_empty())
    );
    assert_eq!(rig.runs(&automation).await?, 0);
    client.stop().await
}

#[tokio::test]
async fn a_github_redelivery_is_a_duplicate() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;
    rig.configure(&automation, |config| config.preset = WebhookPreset::Github)
        .await?;

    let body = r#"{"ref":"refs/heads/main"}"#;
    let secret = rig.secret(&automation)?;
    let signature = format!(
        "sha256={}",
        ot_webhook::hmac_sha256(secret.as_bytes(), body.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    let headers = vec![
        ("x-hub-signature-256".to_owned(), signature),
        ("x-github-delivery".to_owned(), "guid-1".to_owned()),
    ];
    let token = rig.token(&automation)?;
    assert_eq!(
        rig.relay
            .post_with(&token, headers.clone(), body.as_bytes()),
        202
    );
    rig.deliveries(&automation, 1).await?;
    rig.settle(&automation).await?;
    // GitHub sends the same delivery again, with the same GUID.
    assert_eq!(rig.relay.post_with(&token, headers, body.as_bytes()), 202);
    let deliveries = rig.deliveries(&automation, 2).await?;
    assert_eq!(
        outcomes(&deliveries),
        [DeliveryOutcome::Accepted, DeliveryOutcome::Duplicate]
    );
    assert_eq!(rig.runs(&automation).await?, 1);
    client.stop().await
}

#[tokio::test]
async fn a_burst_inside_a_coalescing_window_fires_once() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;
    rig.configure(&automation, |config| config.coalesce_window_secs = 60)
        .await?;

    for n in 0..4 {
        assert_eq!(
            rig.post_signed(&automation, &format!(r#"{{"n":{n}}}"#))?,
            202
        );
    }
    let deliveries = rig.deliveries(&automation, 4).await?;
    assert_eq!(
        outcomes(&deliveries),
        [
            DeliveryOutcome::Accepted,
            DeliveryOutcome::Coalesced,
            DeliveryOutcome::Coalesced,
            DeliveryOutcome::Coalesced,
        ]
    );
    assert_eq!(rig.runs(&automation).await?, 1);
    client.stop().await
}

#[tokio::test]
async fn the_rate_cap_resets_after_its_window() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;
    rig.configure(&automation, |config| config.rate_per_minute = 2)
        .await?;

    for n in 0..3 {
        assert_eq!(
            rig.post_signed(&automation, &format!(r#"{{"n":{n}}}"#))?,
            202
        );
        rig.deliveries(&automation, n + 1).await?;
        rig.settle(&automation).await?;
    }
    let deliveries = rig.deliveries(&automation, 3).await?;
    assert_eq!(
        outcomes(&deliveries),
        [
            DeliveryOutcome::Accepted,
            DeliveryOutcome::Accepted,
            DeliveryOutcome::RateLimited,
        ]
    );
    assert_eq!(rig.runs(&automation).await?, 2);

    rig.clock.advance(Duration::from_secs(61));
    assert_eq!(rig.post_signed(&automation, r#"{"n":3}"#)?, 202);
    let deliveries = rig.deliveries(&automation, 4).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::Accepted);
    assert_eq!(rig.runs(&automation).await?, 3);
    client.stop().await
}

#[tokio::test]
async fn a_delivery_while_the_previous_run_is_open_is_overlapping() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    assert_eq!(rig.post_signed(&automation, r#"{"n":1}"#)?, 202);
    rig.deliveries(&automation, 1).await?;
    assert_eq!(rig.post_signed(&automation, r#"{"n":2}"#)?, 202);
    let deliveries = rig.deliveries(&automation, 2).await?;
    assert_eq!(
        outcomes(&deliveries),
        [DeliveryOutcome::Accepted, DeliveryOutcome::Overlapping]
    );
    assert_eq!(rig.runs(&automation).await?, 1);
    client.stop().await
}

#[tokio::test]
async fn deliveries_to_a_queueing_automation_are_all_accepted_and_send_their_own_prompts()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let mut automation = rig.automation("on push").await?;
    automation.draft.overlap = Overlap::Queue;
    let store = rig.service.store();
    let automation = store
        .update_automation(automation.id, automation.draft, rig.clock.now())
        .await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    for n in 1..=5 {
        assert_eq!(
            rig.post_signed(&automation, &format!(r#"{{"ref":"r{n}"}}"#))?,
            202
        );
        rig.deliveries(&automation, n).await?;
    }
    let deliveries = rig.deliveries(&automation, 5).await?;
    assert!(
        deliveries
            .iter()
            .all(|delivery| delivery.outcome == DeliveryOutcome::Accepted)
    );
    for n in 1..=5 {
        let run = deliveries
            .iter()
            .find(|delivery| {
                let prompt = delivery.rendered_prompt.as_deref();
                prompt.is_some_and(|prompt| prompt.contains(&format!("r{n}")))
            })
            .and_then(|delivery| delivery.run_id)
            .ok_or_else(|| anyhow::anyhow!("no run"))?;
        let run = store
            .get_automation_run(run)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no run"))?;
        let turn = run
            .turn_id
            .ok_or_else(|| anyhow::anyhow!("delivery {n} has not started: {run:?}"))?;
        let turn = store
            .get_chat_turn(turn)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no turn"))?;
        assert!(turn.prompt.contains(&format!("r{n}")), "{}", turn.prompt);
        assert_eq!(store.waiting_automation_runs().await?.len(), 5 - n);
        store
            .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
            .await?;
        let report = rig.service.scheduler_tick(rig.clock.now()).await?;
        assert_eq!(report.fired.len(), usize::from(n < 5));
    }
    client.stop().await
}

#[tokio::test]
async fn a_body_over_the_relay_cap_is_recorded_as_metadata_only() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let automation = rig.automation("on push").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    let big = vec![b'a'; 1024 * 1024 + 1];
    assert_eq!(rig.relay.post(&rig.token(&automation)?, &big), 413);
    let deliveries = rig.deliveries(&automation, 1).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::TooLarge);
    assert_eq!(deliveries[0].body, None);
    assert_eq!(rig.runs(&automation).await?, 0);
    client.stop().await
}

/// What a shell would run, were it ever read by one.
const HOSTILE: &str = "$(touch pwned) `touch pwned2`; touch pwned3 \"'\n<b>@x";

/// Copies the event file and the environment next to it.
const COPY_EVENT: &str = "cat \"$OT_EVENT_FILE\" > event.json; env > env.txt";

fn event_in(folder: &std::path::Path) -> anyhow::Result<serde_json::Value> {
    let text = std::fs::read_to_string(folder.join("event.json"))?;
    let mut names: Vec<_> = std::fs::read_dir(folder)?
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<_>>()?;
    names.sort();
    assert_eq!(names, ["env.txt", "event.json"], "nothing in it was run");
    let env = std::fs::read_to_string(folder.join("env.txt"))?;
    assert!(
        env.contains("OT_EVENT_FILE=") && !env.contains("pwned"),
        "{env}"
    );
    Ok(serde_json::from_str(&text)?)
}

#[tokio::test]
async fn a_signed_delivery_reaches_a_command_whole_and_none_of_it_is_run() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (automation, folder) = rig.command(COPY_EVENT).await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    let long = "0123456789".repeat(ot_webhook::MAX_TOTAL_CHARS);
    let sent = serde_json::json!({"title": HOSTILE, "long": long});
    // As a sender may write it: the spaces are the sender's own.
    let body = format!(" {}\n", serde_json::to_string_pretty(&sent)?);
    let (secret, token) = (rig.secret(&automation)?, rig.token(&automation)?);
    let at = rig.clock.now().0 / 1000;
    let signature = ot_webhook::sign_generic(secret.as_bytes(), at, body.as_bytes());
    let headers = vec![
        ("X-OT-Timestamp".to_owned(), at.to_string()),
        ("X-OT-Signature".to_owned(), signature.clone()),
        ("X-Event".to_owned(), HOSTILE.replace('\n', " ")),
        ("X-Echo".to_owned(), format!("key {secret}")),
        ("X-Url".to_owned(), format!("/h/{token}")),
    ];
    assert_eq!(rig.relay.post_with(&token, headers, body.as_bytes()), 202);
    let run = rig.completed(&automation).await?;
    assert_eq!(run.trigger, AutomationRunTrigger::Webhook);
    assert_eq!((run.chat_id, run.turn_id), (None, None));

    let event = event_in(&folder)?;
    assert_eq!(event["trigger"], "webhook");
    assert_eq!(event["runId"], run.id.to_string());
    assert_eq!(event["automationId"], automation.id.to_string());
    assert_eq!(event["automationName"], "command");
    assert_eq!(event["method"], "POST");
    assert_eq!(event["body"], body);
    assert_eq!(event["payload"], sent);
    assert_eq!(event["headers"]["x-event"], HOSTILE.replace('\n', " "));
    assert_eq!(event["headers"]["x-ot-timestamp"], at.to_string());
    let text = event.to_string();
    for hidden in [&secret, &token, &signature] {
        assert!(!text.contains(hidden.as_str()), "{hidden} is in the file");
    }

    let deliveries = rig.deliveries(&automation, 1).await?;
    assert_eq!(deliveries[0].outcome, DeliveryOutcome::Accepted);
    assert_eq!(deliveries[0].run_id, Some(run.id));
    assert_eq!(deliveries[0].rendered_prompt, None);
    assert!(deliveries[0].runs_command);
    client.stop().await
}

#[tokio::test]
async fn a_command_starts_only_from_a_delivery_that_passes_every_check() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (automation, folder) = rig.command("echo ran >> ran.txt").await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;
    rig.configure(&automation, |config| config.rate_per_minute = 1)
        .await?;

    let forged = vec![
        (
            "x-ot-timestamp".to_owned(),
            (rig.clock.now().0 / 1000).to_string(),
        ),
        (
            "x-ot-signature".to_owned(),
            format!("sha256={}", "0".repeat(64)),
        ),
    ];
    assert_eq!(
        rig.relay.post_with(&rig.token(&automation)?, forged, b"{}"),
        202
    );
    let refused = rig.deliveries(&automation, 1).await?;
    assert_eq!(refused[0].outcome, DeliveryOutcome::BadSignature);
    assert!(!refused[0].runs_command);
    assert_eq!(rig.runs(&automation).await?, 0);
    assert!(!folder.join("ran.txt").exists());
    let events = rig.dir.path().join("command-events");
    assert!(!events.exists(), "nor is an event file written");

    assert_eq!(rig.post_signed(&automation, "{}")?, 202);
    rig.deliveries(&automation, 2).await?;
    rig.completed(&automation).await?;
    assert_eq!(rig.post_signed(&automation, r#"{"n":2}"#)?, 202);
    let deliveries = rig.deliveries(&automation, 3).await?;
    assert_eq!(
        outcomes(&deliveries),
        [
            DeliveryOutcome::BadSignature,
            DeliveryOutcome::Accepted,
            DeliveryOutcome::RateLimited,
        ]
    );
    assert_eq!(rig.runs(&automation).await?, 1);
    assert_eq!(std::fs::read_dir(events)?.count(), 1);
    client.stop().await
}

#[tokio::test]
async fn firing_a_command_by_hand_gives_it_the_payload_and_a_sample_says_it_has_no_prompt()
-> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let (automation, folder) = rig.command(COPY_EVENT).await?;
    let client = rig.client();
    rig.registered(&[&automation]).await?;

    let sent = serde_json::json!({"title": HOSTILE});
    let sample = rig
        .service
        .automation_test_delivery(automation.id, Vec::new(), sent.to_string())
        .await?;
    assert_eq!(sample.outcome, DeliveryOutcome::Accepted);
    assert_eq!((sample.prompt, sample.runs_command), (None, true));
    assert_eq!(rig.runs(&automation).await?, 0);

    let started = rig
        .service
        .automation_fire_webhook(automation.id, Some(sent.to_string()))
        .await?;
    assert!(started.chat.is_none() && started.turn.is_none() && !started.queued);
    let run = rig.completed(&automation).await?;
    assert_eq!(
        (run.id, run.trigger),
        (started.run.id, AutomationRunTrigger::Webhook)
    );
    let event = event_in(&folder)?;
    assert_eq!(event["payload"], sent);
    assert_eq!(event["body"], sent.to_string());
    assert_eq!(event["method"], serde_json::Value::Null);
    client.stop().await
}
