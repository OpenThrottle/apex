use std::path::Path;
use std::time::Duration;

use super::*;
use crate::controls::Change;
use crate::device::{DeviceId, DeviceState, HostDevice};
use crate::host::Error;
use crate::input::{Button, Input, Key, Modifiers, Rotation};
use crate::machines::DeviceHosts;
use crate::remote::Reached;
use crate::screen::FrameSize;

const POOL: &str = "pool.example.com";
const IPHONE: &str = "pool:pool.example.com/ios/26.4/iPhone+17+Pro";
const PIXEL: &str = "pool:pool.example.com/android/36/Pixel+9";

fn id(text: &str) -> DeviceId {
    text.parse().expect("an id")
}

fn token(text: &str) -> PoolToken {
    PoolToken::parse(text).expect("a token")
}

fn address(name: &str) -> PoolAddress {
    PoolAddress::parse(&format!("https://{name}")).expect("an address")
}

/// Made-up devices with a pool, and the log of what was done.
fn with_pool() -> (DeviceHosts, tempfile::TempDir) {
    let folder = tempfile::tempdir().expect("a folder");
    let hosts = DeviceHosts::fake(Some(folder.path().join("log")));
    let added = hosts.add_pool(&address(POOL), &token("slk_agent"));
    added.expect("added");
    (hosts, folder)
}

fn log(folder: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(folder.join("log")).unwrap_or_default();
    text.lines()
        .filter_map(|line| line.strip_prefix("pool.example.com/"))
        .map(str::to_owned)
        .collect()
}

async fn logged(folder: &Path, what: &str) {
    for _ in 0..2000 {
        if log(folder).iter().any(|line| line == what) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{what:?} is not in {:#?}", log(folder));
}

async fn listed(hosts: &DeviceHosts) -> Vec<HostDevice> {
    let all = hosts.list().await.devices.into_iter();
    all.filter(|device| device.id.to_string().starts_with("pool:"))
        .collect()
}

#[test]
fn a_gateway_is_only_spoken_to_over_https() {
    for (text, name) in [
        ("https://pool.example.com", "pool.example.com"),
        (" https://Pool.example.com:8443/ ", "pool.example.com:8443"),
        ("https://pool.example.com:443", "pool.example.com"),
        ("https://[::1]:4700", "[::1]:4700"),
    ] {
        let address = PoolAddress::parse(text).expect("an address");
        assert_eq!(address.name(), name);
        assert!(address.url().starts_with("https://"));
    }
    for text in [
        "http://pool.example.com",
        "http://127.0.0.1:4700",
        "HTTP://pool.example.com",
        "ws://pool.example.com",
        "pool.example.com",
    ] {
        let err = PoolAddress::parse(text).expect_err("not over HTTPS");
        assert!(err.contains("never sent over plain HTTP"), "{text}: {err}");
    }
    for text in [
        "",
        "https://",
        "https://me:secret@pool.example.com",
        "https://pool.example.com/v1",
        "https://pool.example.com?token=slk_x",
    ] {
        assert!(PoolAddress::parse(text).is_err(), "{text}");
    }
}

#[test]
fn a_token_is_never_shown() {
    let shown = format!("{:?}", token("slk_secret"));
    assert_eq!(shown, "PoolToken(..)");
    for text in ["", "  ", "slk one", "slk\nx", "slk_é"] {
        assert!(PoolToken::parse(text).is_err(), "{text:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pool_lists_what_it_can_make_beside_the_devices_here() {
    let (hosts, _folder) = with_pool();
    let all = hosts.list().await.devices;
    assert!(all.iter().any(|device| device.name == "iPhone 17"));
    let pool = listed(&hosts).await;
    let shown: Vec<(&str, &str, DeviceState)> = pool
        .iter()
        .map(|one| {
            (
                &*one.name,
                one.os_version.as_deref().unwrap_or(""),
                one.state,
            )
        })
        .collect();
    let off = DeviceState::Shutdown;
    assert_eq!(
        shown,
        [
            ("iPhone 17 Pro", "26.4", off),
            ("iPhone Air", "26.4", off),
            ("Pixel 9", "36", off),
        ]
    );
    let status = hosts.pools();
    assert_eq!(
        (&*status[0].name, &status[0].reached),
        (POOL, &Reached::Yes)
    );
    assert_eq!((&status[0].note, status[0].leased.len()), (&None, 0));

    hosts.remove_pool(POOL);
    assert!(listed(&hosts).await.is_empty());
    let err = hosts.boot(&id(IPHONE)).await.expect_err("no such pool");
    assert_eq!(err, Error::NoPool(POOL.to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_leased_device_shows_its_screen_takes_input_and_goes_back() {
    let (hosts, folder) = with_pool();
    let iphone = id(IPHONE);
    let err = hosts.screenshot(&iphone).await.expect_err("not leased");
    assert!(matches!(err, Error::NotLeased(_)), "{err}");

    let asked = hosts.boot(&iphone).await.expect("is asked for");
    assert_eq!(asked.state, DeviceState::Booting);
    let device = hosts.attach(&iphone).await.expect("is given");
    assert_eq!(
        (device.state, device.full_id()),
        (DeviceState::Booted, iphone.clone())
    );
    assert_eq!(hosts.pools()[0].leased, ["iPhone 17 Pro"]);

    let screen = hosts.open(&iphone).await.expect("opens");
    let size = FrameSize {
        width: 195,
        height: 900,
    };
    let mut viewer = screen.watch(size).expect("shows");
    let frame = viewer.frame().await.expect("a frame");
    assert_eq!((frame.width, frame.height), (195, 422));

    for input in [
        Input::Tap { x: 0.25, y: 0.5 },
        Input::Scroll {
            x: 0.5,
            y: 0.5,
            dx: 0.0,
            dy: -0.25,
        },
        Input::Button(Button::Home),
        Input::Text("A".to_owned()),
        Input::Rotate(Rotation::Left),
        Input::Text("é".to_owned()),
    ] {
        screen.send(&input).await.expect("is taken");
    }
    let err = screen.send(&Input::Button(Button::VolumeUp)).await;
    assert!(
        err.expect_err("no such button")
            .to_string()
            .contains("volume")
    );
    logged(
        folder.path(),
        "FAKE-IPHONE-17-PRO input 06 {\"type\":\"up\",\"usage\":227}",
    )
    .await;
    let inputs: Vec<String> = log(folder.path())
        .into_iter()
        .filter_map(|line| Some(line.split_once(" input ")?.1.to_owned()))
        .collect();
    let key = |way: &str, usage: u32| format!("06 {{\"type\":\"{way}\",\"usage\":{usage}}}");
    assert_eq!(
        inputs,
        [
            "03 {\"type\":\"begin\",\"x\":0.25,\"y\":0.5}".to_owned(),
            "03 {\"type\":\"end\",\"x\":0.25,\"y\":0.5}".to_owned(),
            "0b {\"dx\":0.0,\"dy\":-0.25,\"x\":0.5,\"y\":0.5}".to_owned(),
            "04 {\"button\":\"home\"}".to_owned(),
            key("down", 225),
            key("down", 4),
            key("up", 4),
            key("up", 225),
            "07 {\"orientation\":\"landscape_left\"}".to_owned(),
            // Through the clipboard.
            key("down", 227),
            key("down", 25),
            key("up", 25),
            key("up", 227),
        ]
    );

    drop(viewer);
    logged(folder.path(), "FAKE-IPHONE-17-PRO stream closed").await;
    drop(screen);
    assert_eq!(hosts.pools()[0].leased.len(), 1, "it is still leased");

    hosts.shutdown(&iphone).await.expect("goes back");
    logged(folder.path(), "FAKE-IPHONE-17-PRO return").await;
    assert!(hosts.pools()[0].leased.is_empty());
    let err = hosts.running(&iphone).await.expect_err("returned");
    assert!(matches!(err, Error::NotLeased(_)), "{err}");
    let listed = listed(&hosts).await;
    assert!(
        listed
            .iter()
            .all(|device| device.state == DeviceState::Shutdown)
    );
}

/// What agents do and the pane does not: the tools run on the pool's machine.
#[tokio::test(flavor = "multi_thread")]
async fn a_leased_device_can_be_inspected_changed_and_photographed() {
    let (hosts, folder) = with_pool();
    for (device, named) in [(IPHONE, "FAKE-IPHONE-17-PRO"), (PIXEL, "emulator-5554")] {
        let device = id(device);
        hosts.boot(&device).await.expect("is asked for");
        hosts.attach(&device).await.expect("is given");
        let png = hosts.screenshot(&device).await.expect("a screenshot");
        assert!(png.starts_with(b"\x89PNG"));
        let controls = hosts.controls(&device).await.expect("reads");
        assert!(!controls.controls.is_empty());
        let place = Change::Location {
            latitude: 51.5,
            longitude: -0.12,
        };
        hosts.change(&device, &place).await.expect("changes");
        hosts
            .launch(&device, "com.example.app")
            .await
            .expect("opens");
        logged(folder.path(), &format!("{named} launch com.example.app")).await;

        let app = folder.path().join(if device.to_string() == PIXEL {
            "my app.apk"
        } else {
            "My.app"
        });
        if device.to_string() == PIXEL {
            std::fs::write(&app, "PK").expect("an apk");
        } else {
            std::fs::create_dir(&app).expect("a bundle");
        }
        hosts.install(&device, &app).await.expect("installs");
        let inspected = hosts.inspect(&device).await;
        if device.to_string() == PIXEL {
            assert!(inspected.is_ok(), "{inspected:?}");
        } else {
            assert!(matches!(inspected, Err(Error::Inspect(..))));
        }
        hosts.shutdown(&device).await.expect("goes back");
    }
    let log = log(folder.path());
    let has = |start: &str| log.iter().any(|line| line.starts_with(start));
    assert!(
        log.iter().any(|line| line.ends_with("My.app as a folder")),
        "{log:#?}"
    );
    assert!(
        log.iter().any(|line| line.ends_with("my_app.apk")),
        "{log:#?}"
    );
    assert!(has("FAKE-IPHONE-17-PRO install ot"));
    assert!(has("emulator-5554 install ot"));
}

#[tokio::test(flavor = "multi_thread")]
async fn android_keys_are_said_in_simlocks_words_or_through_adb() {
    let (hosts, folder) = with_pool();
    let pixel = id(PIXEL);
    hosts.boot(&pixel).await.expect("is asked for");
    let screen = hosts.open(&pixel).await.expect("opens");
    let control_c = Input::Key {
        key: Key::Char('c'),
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
    };
    for input in [
        Input::Button(Button::Back),
        control_c,
        Input::Button(Button::VolumeUp),
        Input::Rotate(Rotation::Right),
    ] {
        screen.send(&input).await.expect("is taken");
    }
    let err = screen.send(&Input::Text("日".to_owned())).await;
    assert!(err.expect_err("no key").to_string().contains("US keyboard"));
    logged(
        folder.path(),
        "emulator-5554 input 04 {\"button\":\"back\"}",
    )
    .await;
    for (way, usage) in [("down", 224), ("down", 6), ("up", 6), ("up", 224)] {
        let key = format!("emulator-5554 input 06 {{\"type\":\"{way}\",\"usage\":{usage}}}");
        logged(folder.path(), &key).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_has_one_device_at_a_time_and_the_reason_says_which() {
    let (hosts, _folder) = with_pool();
    hosts.boot(&id(IPHONE)).await.expect("is asked for");
    hosts.attach(&id(IPHONE)).await.expect("is given");
    let err = hosts.boot(&id(PIXEL)).await.expect_err("has one already");
    assert!(
        err.to_string()
            .contains("it has iPhone 17 Pro: return that first"),
        "{err}"
    );
    let pixel = listed(&hosts).await.pop().expect("a Pixel");
    assert_eq!(pixel.state, DeviceState::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lease_from_before_a_restart_is_held_again() {
    let (hosts, _folder) = with_pool();
    hosts.boot(&id(IPHONE)).await.expect("is asked for");
    hosts.attach(&id(IPHONE)).await.expect("is given");
    // As when otd starts again.
    hosts.remove_pool(POOL);
    let added = hosts.add_pool(&address(POOL), &token("slk_agent"));
    added.expect("added");
    assert_eq!(listed(&hosts).await[0].state, DeviceState::Booted);
    hosts.open(&id(IPHONE)).await.expect("opens");
    hosts.return_pool(POOL).await.expect("goes back");
    assert_eq!(listed(&hosts).await[0].state, DeviceState::Shutdown);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_refuses_or_does_not_answer_says_so() {
    let (hosts, _folder) = with_pool();
    let checked = hosts.check_pool(&address(POOL), &token("slk_agent")).await;
    assert_eq!(checked, Ok(()));
    let checked = hosts.check_pool(&address(POOL), &token("slk_wrong")).await;
    assert_eq!(checked, Err("Unknown token".to_owned()));

    let nowhere = address("nowhere.example.com");
    hosts
        .add_pool(&nowhere, &token("slk_agent"))
        .expect("added");
    hosts.refresh().await;
    let status = hosts.pools().pop().expect("a pool");
    assert_eq!(status.reached, Reached::No("connection refused".to_owned()));
}

/// The real way to a gateway, against a server that speaks TLS on this machine.
mod https {
    use std::sync::{Arc, Mutex};

    use futures_util::{SinkExt as _, StreamExt as _};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, Role};

    use super::super::gateway::{Body, Call, Stream};
    use super::super::http::Https;
    use super::*;

    type Seen = Arc<Mutex<Vec<String>>>;

    /// Every request's head is kept. `/stream` answers in two parts, `/input` is a WebSocket that says
    /// things back, `/away` sends its caller elsewhere.
    async fn server() -> (Https, Seen) {
        let made = rcgen::generate_simple_self_signed(["localhost".to_owned()]);
        let made = made.expect("a certificate");
        let key = rustls::pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der());
        let provider = || Arc::new(rustls::crypto::ring::default_provider());
        let tls = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key.expect("a key"))
            .expect("a server");
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(made.cert.der().clone()).expect("a root");
        let client = rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_root_certificates(roots)
            .with_no_client_auth();

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let seen = Seen::default();
        tokio::spawn({
            let seen = Arc::clone(&seen);
            async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    let (acceptor, seen) = (acceptor.clone(), Arc::clone(&seen));
                    tokio::spawn(
                        async move { answer(acceptor.accept(tcp).await.ok()?, &seen).await },
                    );
                }
            }
        });
        let address = address(&format!("localhost:{port}"));
        let https = Https::new(&address, &token("slk_agent"), client);
        (https.expect("a client"), seen)
    }

    async fn answer(
        mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
        seen: &Seen,
    ) -> Option<()> {
        // One byte at a time, so that nothing after the head is taken from the socket.
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(tls.read_u8().await.ok()?);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        seen.lock().expect("a lock").push(head.clone());
        let close = "content-length: 2\r\nconnection: close\r\n\r\n{}";
        if head.contains("/stream ") {
            let start = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\none";
            tls.write_all(start).await.ok()?;
            tls.flush().await.ok()?;
            tokio::time::sleep(Duration::from_millis(50)).await;
            tls.write_all(b"two").await.ok()?;
        } else if head.contains("/input ") {
            let key = value(&head, "sec-websocket-key")?;
            let accept = derive_accept_key(key.as_bytes());
            let upgrade = format!(
                "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\n\
                 connection: Upgrade\r\nsec-websocket-accept: {accept}\r\n\r\n"
            );
            tls.write_all(upgrade.as_bytes()).await.ok()?;
            let mut socket = WebSocketStream::from_raw_socket(tls, Role::Server, None).await;
            let heard = socket.next().await?.ok()?;
            socket.send(heard).await.ok()?;
            let close = CloseFrame {
                code: 4001.into(),
                reason: "lease ended".into(),
            };
            return socket.close(Some(close)).await.ok();
        } else if head.contains("/away ") {
            let away = format!("HTTP/1.1 302 Found\r\nlocation: /elsewhere\r\n{close}");
            tls.write_all(away.as_bytes()).await.ok()?;
        } else {
            tls.write_all(format!("HTTP/1.1 200 OK\r\n{close}").as_bytes())
                .await
                .ok()?;
        }
        tls.shutdown().await.ok()
    }

    fn value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(": ")?;
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    fn get(path: &str) -> Call {
        Call {
            method: "GET",
            path: path.to_owned(),
            body: Body::None,
            limit: Duration::from_secs(10),
        }
    }

    #[tokio::test]
    async fn calls_streams_and_sockets_carry_the_token() {
        let (https, seen) = server().await;
        let reply = https.call(get("/v1/status")).await.expect("answers");
        assert_eq!((reply.status, reply.body), (200, b"{}".to_vec()));

        let Ok(Stream::Open(mut incoming)) = https.stream("/v1/leases/a/stream").await else {
            panic!("a stream");
        };
        let mut all = Vec::new();
        while let Some(chunk) = incoming.recv().await {
            all.extend(chunk.expect("a chunk"));
        }
        assert_eq!(all, b"onetwo");

        let socket = https.socket("/v1/leases/a/input").await;
        let mut socket = socket.expect("a socket");
        socket.send.send(vec![4, 2]).await.expect("is sent");
        assert_eq!(socket.receive.recv().await, Some(Ok(vec![4, 2])));
        let end = socket.receive.recv().await;
        assert_eq!(end, Some(Err("lease ended".to_owned())));

        let seen = seen.lock().expect("a lock");
        assert_eq!(seen.len(), 3);
        for head in seen.iter() {
            assert_eq!(value(head, "authorization"), Some("Bearer slk_agent"));
        }
    }

    #[tokio::test]
    async fn the_token_does_not_follow_a_redirect() {
        let (https, seen) = server().await;
        let reply = https.call(get("/away")).await.expect("answers");
        assert_eq!(reply.status, 302);
        assert_eq!(seen.lock().expect("a lock").len(), 1);
    }

    /// A gateway without TLS hears the start of a handshake, and nothing of the request.
    #[tokio::test]
    async fn a_server_without_tls_never_gets_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let heard = tokio::spawn(async move {
            let mut heard = Vec::new();
            for _ in 0..2 {
                let (mut tcp, _) = listener.accept().await.expect("a caller");
                let mut bytes = [0; 4096];
                let read = tcp.read(&mut bytes).await.expect("reads");
                heard.extend_from_slice(&bytes[..read]);
            }
            heard
        });
        let address = address(&format!("127.0.0.1:{port}"));
        let https = super::super::connect(&address, &token("slk_agent")).expect("a client");
        assert!(https.call(get("/v1/status")).await.is_err());
        assert!(https.socket("/v1/leases/a/input").await.is_err());
        let heard = heard.await.expect("a listener");
        let has = |text: &[u8]| heard.windows(text.len()).any(|part| part == text);
        assert!(heard.starts_with(&[0x16]), "a TLS handshake");
        assert!(!has(b"slk_agent") && !has(b"Bearer") && !has(b"/v1/"));
    }
}
