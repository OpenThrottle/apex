//! `model.status`, `model.fetch` and `model.subscribeFetch` against a local HTTP fixture (no
//! network): a good download, a bad checksum, an interrupted download that resumes with a Range
//! request, a second call that joins the first, and a cancel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use ot_api::OtApiServer as _;
use ot_api::{ModelFetchEvent, ModelFetchOutcome, ModelFetchStart, ModelFetchState, ModelStatus};
use ot_service::{Config, ModelFileSpec, ModelSource, Service};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};

const ONNX: &str = "onnx/model_quantized.onnx";
const TOKENIZER: &str = "tokenizer.json";

fn bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).unwrap_or(0).wrapping_add(seed))
        .collect()
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// How the fixture answers a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Normal,
    /// The first request gets half the body and a dropped connection.
    TruncateOnce,
    /// The first request gets the right size with a flipped byte.
    CorruptOnce,
    /// Every request does.
    CorruptAlways,
    /// Half the body, then nothing until the gate opens.
    Hold,
}

struct Fixture {
    files: HashMap<String, Vec<u8>>,
    modes: Mutex<HashMap<String, Mode>>,
    served: Mutex<HashMap<String, usize>>,
    /// Each request as (path, Range header).
    requests: Mutex<Vec<(String, Option<String>)>>,
    gate: Semaphore,
}

impl Fixture {
    fn set(&self, path: &str, mode: Mode) {
        self.modes
            .lock()
            .expect("modes")
            .insert(path.to_owned(), mode);
    }

    fn requests_for(&self, path: &str) -> Vec<Option<String>> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, range)| range.clone())
            .collect()
    }

    fn open_gate(&self) {
        self.gate.add_permits(1_000);
    }
}

async fn serve(fixture: Arc<Fixture>, mut stream: TcpStream) -> anyhow::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0_u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let read = stream.read(&mut buf).await?;
        if read == 0 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..read]);
    }
    let text = String::from_utf8_lossy(&head).into_owned();
    let path = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .trim_start_matches('/')
        .to_owned();
    let range = text.lines().find_map(|line| {
        line.to_ascii_lowercase()
            .starts_with("range:")
            .then(|| line.split_once(':').map(|(_, v)| v.trim().to_owned()))
            .flatten()
    });
    fixture
        .requests
        .lock()
        .expect("requests")
        .push((path.clone(), range.clone()));
    let Some(full) = fixture.files.get(&path) else {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await?;
        return Ok(());
    };
    let nth = {
        let mut served = fixture.served.lock().expect("served");
        let count = served.entry(path.clone()).or_default();
        *count += 1;
        *count
    };
    let mode = fixture
        .modes
        .lock()
        .expect("modes")
        .get(&path)
        .copied()
        .unwrap_or(Mode::Normal);
    let mut body = full.clone();
    if mode == Mode::CorruptAlways || (mode == Mode::CorruptOnce && nth == 1) {
        body[0] = body[0].wrapping_add(1);
    }
    let start = range
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|r| r.parse::<usize>().ok())
        .unwrap_or(0);
    let status = if start > 0 {
        format!(
            "HTTP/1.1 206 Partial Content\r\ncontent-range: bytes {start}-{}/{}\r\n",
            body.len() - 1,
            body.len()
        )
    } else {
        "HTTP/1.1 200 OK\r\n".to_owned()
    };
    let body = &body[start..];
    stream
        .write_all(
            format!(
                "{status}content-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await?;
    let half = body.len() / 2;
    match mode {
        Mode::TruncateOnce if nth == 1 => {
            stream.write_all(&body[..half]).await?;
            stream.flush().await?;
            // Dropped with the rest unsent.
        }
        Mode::Hold => {
            stream.write_all(&body[..half]).await?;
            stream.flush().await?;
            let _permit = fixture.gate.acquire().await?;
            stream.write_all(&body[half..]).await?;
        }
        _ => stream.write_all(body).await?,
    }
    stream.flush().await?;
    Ok(())
}

struct Rig {
    _dir: tempfile::TempDir,
    root: PathBuf,
    fixture: Arc<Fixture>,
    module: RpcModule<Service>,
    onnx: Vec<u8>,
    tokenizer: Vec<u8>,
    _shutdown: watch::Sender<bool>,
}

impl Rig {
    async fn start() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("models");
        let (onnx, tokenizer) = (bytes(1, 6_000), bytes(7, 900));
        let fixture = Arc::new(Fixture {
            files: HashMap::from([
                (ONNX.to_owned(), onnx.clone()),
                (TOKENIZER.to_owned(), tokenizer.clone()),
            ]),
            modes: Mutex::new(HashMap::new()),
            served: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
            gate: Semaphore::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let accept = Arc::clone(&fixture);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let fixture = Arc::clone(&accept);
                tokio::spawn(async move {
                    let _ = serve(fixture, stream).await;
                });
            }
        });
        let config = Config {
            model_dir: root.join("nomic"),
            model_source: ModelSource {
                base_url,
                revision: "test-revision".to_owned(),
                files: vec![
                    ModelFileSpec {
                        path: ONNX.to_owned(),
                        size: onnx.len() as u64,
                        sha256: sha(&onnx),
                    },
                    ModelFileSpec {
                        path: TOKENIZER.to_owned(),
                        size: tokenizer.len() as u64,
                        sha256: sha(&tokenizer),
                    },
                ],
            },
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let (shutdown, rx) = watch::channel(false);
        service.spawn_worker(rx).await?;
        Ok(Self {
            _dir: dir,
            root,
            fixture,
            module: service.into_rpc(),
            onnx,
            tokenizer,
            _shutdown: shutdown,
        })
    }

    fn model_dir(&self) -> PathBuf {
        self.root.join("nomic")
    }

    fn staging(&self) -> PathBuf {
        self.root.join("nomic.fetching")
    }

    async fn status(&self) -> anyhow::Result<ModelStatus> {
        Ok(self
            .module
            .call("model.status", ObjectParams::new())
            .await?)
    }

    async fn fetch(&self) -> anyhow::Result<ModelFetchStart> {
        Ok(self.module.call("model.fetch", ObjectParams::new()).await?)
    }

    /// Wait until the fetch has settled and answer how.
    async fn settled(&self) -> anyhow::Result<ModelStatus> {
        for _ in 0..200 {
            let status = self.status().await?;
            if !status.fetching && status.state != ModelFetchState::Queued {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::bail!("the fetch did not settle")
    }

    async fn wait_for(&self, state: ModelFetchState) -> anyhow::Result<ModelStatus> {
        for _ in 0..200 {
            let status = self.status().await?;
            if status.state == state {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        anyhow::bail!("the fetch never reached {state:?}")
    }
}

fn nothing_in_target(rig: &Rig) {
    for file in [ONNX, TOKENIZER] {
        assert!(
            !rig.model_dir().join(file).exists(),
            "{file} must not be in the target"
        );
    }
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("read")
}

#[tokio::test]
async fn nothing_is_downloaded_until_asked_and_status_says_so() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let status = rig.status().await?;
    assert!(!status.present && !status.fetching);
    assert_eq!(status.state, ModelFetchState::Idle);
    assert_eq!(status.revision, "test-revision");
    assert!(status.source.starts_with("http://127.0.0.1:"));
    assert!(
        rig.fixture.requests.lock().expect("requests").is_empty(),
        "no request without a fetch"
    );
    Ok(())
}

#[tokio::test]
async fn a_good_download_is_verified_and_moved_into_place() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    let started = rig.fetch().await?;
    assert_eq!(started.outcome, ModelFetchOutcome::Started);

    let status = rig.wait_for(ModelFetchState::Completed).await?;
    assert!(status.present && !status.fetching);
    assert_eq!(
        status.size_bytes,
        (rig.onnx.len() + rig.tokenizer.len()) as u64
    );
    let progress = status.progress.expect("progress");
    assert_eq!(progress.percent(), 100);
    assert_eq!(read(&rig.model_dir().join(ONNX)), rig.onnx);
    assert_eq!(read(&rig.model_dir().join(TOKENIZER)), rig.tokenizer);
    assert!(!rig.staging().exists(), "the staging folder is gone");
    assert_eq!(rig.fixture.requests_for(ONNX), [None]);

    // On disk already: nothing to fetch, and nothing asked of the server.
    let again = rig.fetch().await?;
    assert_eq!(again.outcome, ModelFetchOutcome::AlreadyPresent);
    assert_eq!(rig.fixture.requests_for(ONNX).len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_bad_checksum_is_downloaded_once_more_then_fails_leaving_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    rig.fixture.set(ONNX, Mode::CorruptAlways);
    rig.fetch().await?;
    let status = rig.settled().await?;
    assert_eq!(status.state, ModelFetchState::Failed);
    assert!(status.error.is_some_and(|e| e.contains("checksum")));
    assert!(!status.present);
    assert_eq!(rig.fixture.requests_for(ONNX).len(), 2, "restarted once");
    nothing_in_target(&rig);
    let parts: Vec<_> = walk(&rig.staging());
    assert!(
        parts
            .iter()
            .all(|p| !p.ends_with("model_quantized.onnx.part")),
        "the bad part is deleted: {parts:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_checksum_mismatch_that_clears_on_the_second_download_succeeds() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    rig.fixture.set(ONNX, Mode::CorruptOnce);
    rig.fetch().await?;
    let status = rig.wait_for(ModelFetchState::Completed).await?;
    assert!(status.present);
    assert_eq!(read(&rig.model_dir().join(ONNX)), rig.onnx);
    assert_eq!(rig.fixture.requests_for(ONNX).len(), 2);
    Ok(())
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[tokio::test]
async fn an_interrupted_download_resumes_with_a_range_request() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    rig.fixture.set(ONNX, Mode::TruncateOnce);
    rig.fetch().await?;
    let status = rig.settled().await?;
    assert_eq!(status.state, ModelFetchState::Failed, "{status:?}");
    nothing_in_target(&rig);
    let part = rig.staging().join(format!("{ONNX}.part"));
    let have = std::fs::metadata(&part)?.len();
    assert!(have > 0 && have < rig.onnx.len() as u64, "kept {have}");

    let started = rig.fetch().await?;
    assert_eq!(started.outcome, ModelFetchOutcome::Started);
    rig.wait_for(ModelFetchState::Completed).await?;
    assert_eq!(
        rig.fixture.requests_for(ONNX),
        [None, Some(format!("bytes={have}-"))]
    );
    assert_eq!(read(&rig.model_dir().join(ONNX)), rig.onnx);
    assert_eq!(read(&rig.model_dir().join(TOKENIZER)), rig.tokenizer);
    assert!(!rig.staging().exists());
    Ok(())
}

async fn next_event(sub: &mut Subscription) -> anyhow::Result<ModelFetchEvent> {
    let item = tokio::time::timeout(Duration::from_secs(10), sub.next::<ModelFetchEvent>())
        .await?
        .ok_or_else(|| anyhow::anyhow!("subscription ended"))??;
    Ok(item.0)
}

#[tokio::test]
async fn a_second_fetch_joins_the_running_one_and_the_stream_reports_it() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    rig.fixture.set(ONNX, Mode::Hold);
    let first = rig.fetch().await?;
    assert_eq!(first.outcome, ModelFetchOutcome::Started);
    rig.wait_for(ModelFetchState::Running).await?;

    let second = rig.fetch().await?;
    assert_eq!(second.outcome, ModelFetchOutcome::Joined);
    assert!(second.status.fetching);

    let mut sub = rig
        .module
        .subscribe_unbounded("model.subscribeFetch", ObjectParams::new())
        .await?;
    let ModelFetchEvent::Snapshot { status } = next_event(&mut sub).await? else {
        anyhow::bail!("the snapshot comes first");
    };
    assert!(status.fetching);

    rig.fixture.open_gate();
    let last = loop {
        let event = next_event(&mut sub).await?;
        if !matches!(event, ModelFetchEvent::Progress { .. }) {
            break event;
        }
    };
    assert_eq!(last, ModelFetchEvent::Finished);
    assert_eq!(rig.fixture.requests_for(ONNX).len(), 1, "one download");
    assert_eq!(rig.fixture.requests_for(TOKENIZER).len(), 1);
    assert!(rig.status().await?.present);

    // A finished fetch's stream is its snapshot alone.
    let mut late = rig
        .module
        .subscribe_unbounded("model.subscribeFetch", ObjectParams::new())
        .await?;
    let ModelFetchEvent::Snapshot { status } = next_event(&mut late).await? else {
        anyhow::bail!("the snapshot comes first");
    };
    assert_eq!(status.state, ModelFetchState::Completed);
    Ok(())
}

#[tokio::test]
async fn cancelling_stops_the_download_and_installs_nothing() -> anyhow::Result<()> {
    let rig = Rig::start().await?;
    rig.fixture.set(ONNX, Mode::Hold);
    rig.fetch().await?;
    rig.wait_for(ModelFetchState::Running).await?;
    let status: ModelStatus = rig
        .module
        .call("model.fetchCancel", ObjectParams::new())
        .await?;
    assert!(status.fetching || status.state == ModelFetchState::Cancelled);
    let status = rig.wait_for(ModelFetchState::Cancelled).await?;
    assert!(!status.present && !status.fetching);
    nothing_in_target(&rig);
    Ok(())
}
