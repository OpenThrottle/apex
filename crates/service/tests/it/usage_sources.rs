//! `usage.sources.*` and the accounts it adds to `usage.limits.*`, against local HTTP servers.

use std::sync::{Arc, Mutex, PoisonError};

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_agents::Drivers;
use ot_api::domain::{AccountLimits, LimitsGap, UsageSource};
use ot_api::{OtApiServer as _, UsageLimits, UsageSourceTest};
use ot_service::{Config, MemorySecretStore, Service};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const EXAMPLE: &str = include_str!("../../../../fixtures/limits/http-source.json");
const TOKEN: &str = "quota-token-0123456789";

/// An HTTP server whose answer can be changed, and what it was asked.
#[derive(Clone)]
struct Server {
    url: String,
    answer: Arc<Mutex<(u16, String)>>,
    asked: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    async fn start(body: &str) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let server = Self {
            url: format!("http://127.0.0.1:{}/limits", listener.local_addr()?.port()),
            answer: Arc::new(Mutex::new((200, body.to_owned()))),
            asked: Arc::default(),
        };
        let here = server.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                lock(&here.asked).push(String::from_utf8_lossy(&request).into_owned());
                let (status, body) = lock(&here.answer).clone();
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            }
        });
        Ok(server)
    }

    fn answers(&self, status: u16, body: &str) {
        *lock(&self.answer) = (status, body.to_owned());
    }

    fn asked(&self) -> Vec<String> {
        lock(&self.asked).clone()
    }
}

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    module: RpcModule<Service>,
    secrets: Arc<MemorySecretStore>,
}

impl Rig {
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let secrets = Arc::new(MemorySecretStore::new());
        let config = Config {
            model_dir: dir.path().join("no-model"),
            secrets: Some(Arc::clone(&secrets) as _),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config)
            .await?
            .with_drivers(Drivers::standard());
        let module = service.clone().into_rpc();
        Ok(Self {
            dir,
            service,
            module,
            secrets,
        })
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> anyhow::Result<T> {
        let mut object = ObjectParams::new();
        if let Value::Object(map) = params {
            for (name, value) in map {
                object.insert(&name, value)?;
            }
        }
        let reply: Value = self.module.call(method, object).await?;
        Ok(serde_json::from_value(reply)?)
    }

    async fn set(
        &self,
        id: Option<&UsageSource>,
        label: &str,
        url: &str,
        token: Value,
    ) -> anyhow::Result<Vec<UsageSource>> {
        let draft = json!({"label": label, "url": url, "token": token});
        let id = id.map(|source| source.id);
        self.call("usage.sources.set", json!({"id": id, "draft": draft}))
            .await
    }

    /// The accounts that come from sources.
    async fn accounts(&self, method: &str) -> anyhow::Result<Vec<AccountLimits>> {
        let limits: UsageLimits = self.call(method, json!({})).await?;
        let of_sources = limits.accounts.into_iter().filter(|a| a.source.is_some());
        Ok(of_sources.collect())
    }

    /// Make every stored answer six minutes older.
    async fn age(&self) -> anyhow::Result<()> {
        sqlx::query("UPDATE usage_sources SET asked_at = asked_at - 360000")
            .execute(self.service.store().pool())
            .await?;
        Ok(())
    }

    fn database_holds(&self, text: &str) -> anyhow::Result<bool> {
        for entry in std::fs::read_dir(self.dir.path())? {
            let path = entry?.path();
            if path.is_file() {
                let bytes = std::fs::read(path)?;
                if bytes
                    .windows(text.len())
                    .any(|part| part == text.as_bytes())
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

#[tokio::test]
async fn a_source_is_read_beside_the_agents_and_at_most_every_five_minutes() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let known = EXAMPLE.replace("work-codex", "codex");
    let (plan, work) = (Server::start(EXAMPLE).await?, Server::start(&known).await?);
    let sources = rig.set(None, " My plans ", &plan.url, Value::Null).await?;
    assert_eq!(sources[0].label, "My plans");
    rig.set(None, "Work", &work.url, Value::Null).await?;

    // Nothing is asked by saving or by looking at what is stored.
    let before = rig.accounts("usage.limits.get").await?;
    assert_eq!(before.len(), 2);
    assert!(
        before
            .iter()
            .all(|a| a.account.is_none() && a.read_at.is_none() && a.gap.is_none())
    );
    assert!(plan.asked().is_empty());

    let read = rig.accounts("usage.limits.refresh").await?;
    let [mine, work_codex] = read.as_slice() else {
        anyhow::bail!("{read:?}");
    };
    // An agent apex does not know: listed under the source's label.
    assert_eq!(mine.provider, None);
    assert_eq!(
        mine.source.as_ref().map(|s| s.label.as_str()),
        Some("My plans")
    );
    assert_eq!(mine.account.as_deref(), Some("primary"));
    assert_eq!(mine.label.as_deref(), Some("My coding plan"));
    assert!((mine.windows[0].used_percent - 35.0).abs() < f64::EPSILON);
    assert!(mine.read_at.is_some() && mine.gap.is_none());
    assert_eq!(work_codex.provider.as_deref(), Some("codex"));

    assert_eq!(rig.accounts("usage.limits.refresh").await?, read);
    assert_eq!(rig.accounts("usage.limits.get").await?, read);
    assert_eq!(plan.asked().len(), 1);
    // Refreshing one agent asks no source.
    rig.age().await?;
    let _: Value = rig
        .call("usage.limits.refresh", json!({"agent": "claude"}))
        .await?;
    assert_eq!(plan.asked().len(), 1);
    rig.accounts("usage.limits.refresh").await?;
    assert_eq!(plan.asked().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_failure_or_a_skipped_account_keeps_the_last_good_windows() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let server = Server::start(EXAMPLE).await?;
    rig.set(None, "Mine", &server.url, Value::Null).await?;
    let good = rig.accounts("usage.limits.refresh").await?;

    rig.age().await?;
    server.answers(500, "");
    let failed = rig.accounts("usage.limits.refresh").await?;
    assert_eq!(
        (&failed[0].windows, failed[0].read_at),
        (&good[0].windows, good[0].read_at)
    );
    let Some(LimitsGap::Failed { message, .. }) = &failed[0].gap else {
        anyhow::bail!("{failed:?}");
    };
    assert_eq!(message, "The source answered with status 500.");
    // A failure is not tried again at once either.
    rig.accounts("usage.limits.refresh").await?;
    assert_eq!(server.asked().len(), 2);

    rig.age().await?;
    server.answers(
        200,
        r#"{"version":1,"accounts":[{"id":"primary","label":"My coding plan","windows":7},
            {"id":"second","label":"Second","windows":[]}]}"#,
    );
    let skipped = rig.accounts("usage.limits.refresh").await?;
    assert_eq!(
        (&skipped[0].windows, skipped[0].read_at),
        (&good[0].windows, good[0].read_at)
    );
    assert!(
        matches!(&skipped[0].gap, Some(LimitsGap::Failed { message, .. })
        if message == "Skipped: it has no list of windows.")
    );
    assert_eq!(skipped[1].account.as_deref(), Some("second"));
    assert_eq!(skipped[1].gap, None);
    Ok(())
}

#[tokio::test]
async fn a_token_is_in_the_secret_store_only_and_goes_with_its_source() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let server = Server::start(EXAMPLE).await?;
    let token = json!({"token": TOKEN});
    let source = rig.set(None, "Mine", &server.url, token).await?.remove(0);
    assert_eq!(source.token_hint.as_deref(), Some("quot…6789"));
    let refs = rig.secrets.refs();
    assert_eq!(refs.len(), 1);
    assert!(refs[0].starts_with("usage-source/"));
    server.answers(401, TOKEN);
    let refused = rig.accounts("usage.limits.refresh").await?;
    let sent = server.asked().remove(0);
    assert!(
        sent.contains(&format!("authorization: Bearer {TOKEN}")),
        "{sent}"
    );
    assert!(!serde_json::to_string(&refused)?.contains(TOKEN));
    let listed: Value = rig.call("usage.sources.list", json!({})).await?;
    assert!(!listed.to_string().contains(TOKEN));
    assert!(!rig.database_holds(TOKEN)?);
    assert!(
        rig.database_holds("quot…6789")?,
        "the row is in these files"
    );

    // A new token replaces the old one, and a new name keeps it.
    let new = json!({"token": "another-token"});
    rig.set(Some(&source), "Mine", &server.url, new).await?;
    assert_eq!(rig.secrets.refs().len(), 1);
    assert_ne!(rig.secrets.refs(), refs);
    let renamed = rig
        .set(Some(&source), "Yours", &server.url, Value::Null)
        .await?;
    assert_eq!(renamed[0].label, "Yours");
    assert!(renamed[0].token_hint.is_some());

    let id = json!({"id": source.id});
    let left: Vec<UsageSource> = rig.call("usage.sources.remove", id.clone()).await?;
    assert!(left.is_empty() && rig.secrets.refs().is_empty());
    assert!(rig.accounts("usage.limits.get").await?.is_empty());
    assert!(rig.call::<Value>("usage.sources.remove", id).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_saved_token_is_never_sent_to_another_host() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let (mine, other) = (Server::start(EXAMPLE).await?, Server::start(EXAMPLE).await?);
    let token = json!({"token": TOKEN});
    let source = rig.set(None, "Mine", &mine.url, token).await?.remove(0);
    let moved = rig
        .set(Some(&source), "Mine", &other.url, Value::Null)
        .await;
    assert!(moved.is_err_and(|err| err.to_string().contains("another host")));
    let draft = json!({"label": "Mine", "url": other.url});
    let tried = json!({"id": source.id, "draft": draft});
    assert!(
        rig.call::<Value>("usage.sources.test", tried)
            .await
            .is_err()
    );
    assert!(other.asked().is_empty());

    // On its own host it is used for another path, and without it the source can move.
    let path = format!("{}/v2", mine.url);
    let draft = json!({"label": "Mine", "url": path});
    let tried = json!({"id": source.id, "draft": draft});
    let test: UsageSourceTest = rig.call("usage.sources.test", tried).await?;
    assert_eq!((test.accounts.len(), test.error), (1, None));
    assert!(mine.asked()[0].contains(TOKEN));
    rig.set(Some(&source), "Mine", &other.url, json!({}))
        .await?;
    rig.accounts("usage.limits.refresh").await?;
    assert!(!other.asked()[0].contains("authorization"));
    assert!(rig.secrets.refs().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_test_says_what_is_wrong_and_keeps_nothing() -> anyhow::Result<()> {
    let rig = Rig::new().await?;
    let server = Server::start(r#"{"version":2,"accounts":[]}"#).await?;
    let draft = json!({"label": "Mine", "url": server.url, "token": {"token": TOKEN}});
    let test: UsageSourceTest = rig
        .call("usage.sources.test", json!({"draft": draft}))
        .await?;
    let error = test.error.unwrap_or_default();
    assert!(error.contains("version 2"), "{error}");
    let sources: Vec<UsageSource> = rig.call("usage.sources.list", json!({})).await?;
    assert!(sources.is_empty() && rig.secrets.refs().is_empty());
    for url in [
        "http://8.8.8.8/",
        "https://me:hunter2@example.com/",
        "file:///etc/passwd",
        "",
    ] {
        let Err(refused) = rig.set(None, "Mine", url, Value::Null).await else {
            anyhow::bail!("{url} was taken");
        };
        assert!(!refused.to_string().contains("hunter2"), "{refused}");
    }
    assert!(rig.set(None, " ", &server.url, Value::Null).await.is_err());
    let spaced = json!({"token": "two words"});
    assert!(rig.set(None, "Mine", &server.url, spaced).await.is_err());
    Ok(())
}
