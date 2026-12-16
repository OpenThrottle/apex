//! Every family against small stores each test makes: no real user data.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use aes::cipher::{BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use base64::Engine as _;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection};
use tempfile::TempDir;

use super::*;

/// Fake secret stores: a fixed Safe Storage password, and DPAPI that returns what it is given.
#[derive(Debug, Default)]
struct FakeSecrets {
    password: Option<Vec<u8>>,
}

impl Secrets for FakeSecrets {
    fn safe_storage_password(&self, _: SourceBrowser) -> Result<Option<Vec<u8>>, String> {
        Ok(self.password.clone())
    }

    fn unprotect(&self, data: &[u8]) -> Result<Vec<u8>, String> {
        Ok(data.to_vec())
    }
}

struct Fixture {
    home: TempDir,
    scratch: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            home: TempDir::new().expect("home"),
            scratch: TempDir::new().expect("scratch"),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.home.path().join(rel)
    }

    fn env(&self, platform: Platform) -> Environment {
        Environment {
            platform,
            home: Some(self.home.path().to_path_buf()),
            app_data: Some(self.path("AppData/Roaming")),
            local_app_data: Some(self.path("AppData/Local")),
        }
    }

    fn importer(&self, platform: Platform, password: Option<&[u8]>) -> Importer {
        Importer::new(self.env(platform), Vec::new())
            .with_scratch(self.scratch.path().to_path_buf())
            .with_secrets(Arc::new(FakeSecrets {
                password: password.map(<[u8]>::to_vec),
            }))
    }

    /// The temporary copies left behind: there must be none.
    fn leftovers(&self) -> usize {
        std::fs::read_dir(self.scratch.path())
            .expect("scratch")
            .count()
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, bytes).expect("write");
}

async fn create_db(path: &Path, schema: &'static str) -> SqliteConnection {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let mut conn = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .connect()
        .await
        .expect("create db");
    sqlx::raw_sql(schema)
        .execute(&mut conn)
        .await
        .expect("schema");
    conn
}

// Chromium ----------------------------------------------------------------------------------------

const CHROMIUM_SCHEMA: &str = "
    CREATE TABLE meta (key LONGVARCHAR NOT NULL UNIQUE PRIMARY KEY, value LONGVARCHAR);
    CREATE TABLE cookies (host_key TEXT NOT NULL, name TEXT NOT NULL, value TEXT NOT NULL,
        encrypted_value BLOB NOT NULL, path TEXT NOT NULL, expires_utc INTEGER NOT NULL,
        is_secure INTEGER NOT NULL, is_httponly INTEGER NOT NULL, samesite INTEGER NOT NULL);";

struct Row {
    host: &'static str,
    name: &'static str,
    value: &'static str,
    encrypted: Vec<u8>,
    expires_utc: i64,
    same_site: i64,
}

fn plain(host: &'static str, name: &'static str, value: &'static str) -> Row {
    Row {
        host,
        name,
        value,
        encrypted: Vec::new(),
        expires_utc: 0,
        same_site: -1,
    }
}

fn sealed(host: &'static str, name: &'static str, encrypted: Vec<u8>) -> Row {
    Row {
        host,
        name,
        value: "",
        encrypted,
        // 2030-01-01 in Chromium time.
        expires_utc: (1_893_456_000 + 11_644_473_600) * 1_000_000,
        same_site: 1,
    }
}

async fn chromium_store(path: &Path, version: i64, rows: Vec<Row>) {
    let mut conn = create_db(path, CHROMIUM_SCHEMA).await;
    sqlx::query("INSERT INTO meta (key, value) VALUES ('version', ?)")
        .bind(version.to_string())
        .execute(&mut conn)
        .await
        .expect("meta");
    for row in rows {
        sqlx::query("INSERT INTO cookies VALUES (?, ?, ?, ?, '/', ?, 1, 1, ?)")
            .bind(row.host)
            .bind(row.name)
            .bind(row.value)
            .bind(row.encrypted)
            .bind(row.expires_utc)
            .bind(row.same_site)
            .execute(&mut conn)
            .await
            .expect("cookie");
    }
    conn.close().await.expect("close");
}

/// What a store at `version` encrypts for `host`: from 24, the host's SHA-256 first.
fn plaintext(host: &str, value: &str, version: i64) -> Vec<u8> {
    let mut out = Vec::new();
    if version >= 24 {
        out.extend_from_slice(
            ring::digest::digest(&ring::digest::SHA256, host.as_bytes()).as_ref(),
        );
    }
    out.extend_from_slice(value.as_bytes());
    out
}

fn cbc_seal(prefix: &[u8], password: &[u8], iterations: u32, plain: &[u8]) -> Vec<u8> {
    let key = chromium::derive(password, iterations);
    let mut out = prefix.to_vec();
    out.extend(
        cbc::Encryptor::<aes::Aes128>::new(&key.into(), &[b' '; 16].into())
            .encrypt_padded_vec_mut::<Pkcs7>(plain),
    );
    out
}

fn gcm_seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let nonce = [7u8; 12];
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("key"));
    let mut buf = plain.to_vec();
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf)
        .expect("seal");
    let mut out = b"v10".to_vec();
    out.extend_from_slice(&nonce);
    out.extend(buf);
    out
}

fn values(cookies: &Cookies) -> Vec<(String, String, String)> {
    let mut out: Vec<_> = cookies
        .cookies
        .iter()
        .map(|c| (c.domain.clone(), c.name.clone(), c.value.clone()))
        .collect();
    out.sort();
    out
}

fn triple(domain: &str, name: &str, value: &str) -> (String, String, String) {
    (domain.to_owned(), name.to_owned(), value.to_owned())
}

#[tokio::test]
async fn chromium_macos_lists_hosts_and_decrypts_only_the_ticked_ones() {
    let fx = Fixture::new();
    let root = fx.path("Library/Application Support/Google/Chrome");
    write(
        &root.join("Local State"),
        br#"{"profile":{"info_cache":{"Default":{"name":"Personal"}}}}"#,
    );
    let password = b"keychain-secret";
    chromium_store(
        &root.join("Default/Network/Cookies"),
        24,
        vec![
            sealed(
                ".example.com",
                "sid",
                cbc_seal(
                    b"v10",
                    password,
                    1003,
                    &plaintext(".example.com", "s3cret", 24),
                ),
            ),
            sealed(
                "app.example.com",
                "token",
                cbc_seal(
                    b"v10",
                    password,
                    1003,
                    &plaintext("app.example.com", "t0k", 24),
                ),
            ),
            plain("example.com", "lang", "en"),
            plain("notexample.com", "x", "1"),
            plain(".other.org", "y", "2"),
        ],
    )
    .await;

    let importer = fx.importer(Platform::MacOs, Some(password));
    let sources = importer.sources();
    let chrome = sources
        .iter()
        .find(|p| p.browser == SourceBrowser::Chrome)
        .expect("chrome listed");
    assert_eq!(
        (chrome.id.as_str(), chrome.name.as_str()),
        ("Default", "Personal")
    );

    let hosts = importer.hosts(chrome).await.expect("hosts");
    assert_eq!(
        hosts,
        vec![
            HostCount {
                host: "app.example.com".into(),
                cookies: 1
            },
            HostCount {
                host: "example.com".into(),
                cookies: 2
            },
            HostCount {
                host: "notexample.com".into(),
                cookies: 1
            },
            HostCount {
                host: "other.org".into(),
                cookies: 1
            },
        ]
    );
    assert_eq!(fx.leftovers(), 0, "the copy is removed after listing");

    let cookies = importer
        .cookies(chrome, &["Example.com".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(cookies.skipped, 0);
    assert_eq!(
        values(&cookies),
        vec![
            triple(".example.com", "sid", "s3cret"),
            triple("app.example.com", "token", "t0k"),
            triple("example.com", "lang", "en"),
        ]
    );
    let sid = cookies
        .cookies
        .iter()
        .find(|c| c.name == "sid")
        .expect("sid");
    assert_eq!(sid.expires, Some(1_893_456_000.0));
    assert_eq!(sid.same_site, Some(SameSite::Lax));
    assert!(sid.secure && sid.http_only);
    let lang = cookies
        .cookies
        .iter()
        .find(|c| c.name == "lang")
        .expect("lang");
    assert_eq!(lang.expires, None, "0 is a session cookie");
    assert!(
        !format!("{sid:?}").contains("s3cret"),
        "Debug never prints a value"
    );
    assert_eq!(fx.leftovers(), 0, "the copy is removed after reading");
}

#[tokio::test]
async fn chromium_linux_reads_v10_and_v11_and_skips_v11_without_a_key() {
    let fx = Fixture::new();
    let store = fx.path(".config/chromium/Default/Cookies");
    chromium_store(
        &store,
        23,
        vec![
            sealed("a.test", "old", cbc_seal(b"v10", b"peanuts", 1, b"one")),
            sealed("a.test", "new", cbc_seal(b"v11", b"libsecret", 1, b"two")),
        ],
    )
    .await;

    let with_key = fx.importer(Platform::Linux, Some(b"libsecret"));
    let profile = with_key
        .sources()
        .into_iter()
        .next()
        .expect("chromium listed");
    assert_eq!(profile.browser, SourceBrowser::Chromium);
    assert_eq!(
        profile.name, "Default",
        "no Local State: named by its folder"
    );
    let cookies = with_key
        .cookies(&profile, &["a.test".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(
        values(&cookies),
        vec![
            triple("a.test", "new", "two"),
            triple("a.test", "old", "one")
        ]
    );

    let without = fx.importer(Platform::Linux, None);
    let cookies = without
        .cookies(&profile, &["a.test".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(values(&cookies), vec![triple("a.test", "old", "one")]);
    assert_eq!(cookies.skipped, 1);
    assert_eq!(fx.leftovers(), 0);
}

#[tokio::test]
async fn chromium_windows_reads_gcm_with_the_local_state_key_and_skips_app_bound() {
    let fx = Fixture::new();
    let root = fx.path("AppData/Local/Microsoft/Edge/User Data");
    let key = [9u8; 32];
    let mut protected = b"DPAPI".to_vec();
    protected.extend_from_slice(&key);
    write(
        &root.join("Local State"),
        format!(
            r#"{{"os_crypt":{{"encrypted_key":"{}"}},"profile":{{"info_cache":{{"Profile 1":{{"name":"Work"}}}}}}}}"#,
            base64::engine::general_purpose::STANDARD.encode(&protected)
        )
        .as_bytes(),
    );
    chromium_store(
        &root.join("Profile 1/Network/Cookies"),
        24,
        vec![
            sealed(
                "w.test",
                "gcm",
                gcm_seal(&key, &plaintext("w.test", "ok", 24)),
            ),
            sealed("w.test", "bound", b"v20whatever-app-bound".to_vec()),
        ],
    )
    .await;

    let importer = fx.importer(Platform::Windows, None);
    let profile = importer.sources().into_iter().next().expect("edge listed");
    assert_eq!(
        (profile.browser, profile.name.as_str()),
        (SourceBrowser::Edge, "Work")
    );
    let cookies = importer
        .cookies(&profile, &["w.test".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(values(&cookies), vec![triple("w.test", "gcm", "ok")]);
    assert_eq!(cookies.skipped, 1);
}

#[tokio::test]
async fn the_copy_is_removed_when_reading_fails() {
    let fx = Fixture::new();
    let root = fx.path("Library/Application Support/BraveSoftware/Brave-Browser");
    write(
        &root.join("Default/Network/Cookies"),
        b"this is not a SQLite file at all",
    );
    let helium = fx.path("Library/Application Support/net.imput.helium");
    chromium_store(
        &helium.join("Default/Network/Cookies"),
        24,
        vec![sealed("h.test", "s", cbc_seal(b"v10", b"pw", 1003, b"x"))],
    )
    .await;

    let importer = fx.importer(Platform::MacOs, None);
    let sources = importer.sources();
    let brave = sources
        .iter()
        .find(|p| p.browser == SourceBrowser::Brave)
        .expect("brave");
    assert!(matches!(importer.hosts(brave).await, Err(Error::Sqlite(_))));
    assert_eq!(fx.leftovers(), 0, "removed after a failed read");

    // No Keychain item: the read fails after the copy was made, and the copy still goes.
    let helium = sources
        .iter()
        .find(|p| p.browser == SourceBrowser::Helium)
        .expect("helium");
    let err = importer.cookies(helium, &["h.test".to_owned()]).await;
    assert!(matches!(err, Err(Error::Key { .. })), "{err:?}");
    assert_eq!(fx.leftovers(), 0, "removed after a missing key");

    // A store that vanished between listing and reading.
    std::fs::remove_file(helium.store()).expect("remove");
    assert!(matches!(
        importer.hosts(helium).await,
        Err(Error::NotFound { .. })
    ));
    assert_eq!(fx.leftovers(), 0);
}

#[tokio::test]
async fn never_reads_openthrottle_profiles() {
    let fx = Fixture::new();
    // OT's dedicated profile, with a cookie store like any Chrome profile.
    let dedicated = fx.path(".openthrottle/browser");
    chromium_store(
        &dedicated.join("Default/Network/Cookies"),
        24,
        vec![plain("ot.test", "a", "b")],
    )
    .await;
    // Chrome's folder is a link to it: still never listed.
    let support = fx.path("Library/Application Support/Google");
    std::fs::create_dir_all(&support).expect("mkdir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dedicated, support.join("Chrome")).expect("symlink");
    // A profile folder overridden to somewhere else, passed in as excluded.
    let elsewhere = fx.path("Profiles/work");
    let arc = fx.path("Library/Application Support/Arc/User Data");
    chromium_store(
        &elsewhere.join("Default/Network/Cookies"),
        24,
        vec![plain("ot.test", "a", "b")],
    )
    .await;
    std::fs::create_dir_all(arc.parent().expect("parent")).expect("mkdir");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, &arc).expect("symlink");

    let importer = Importer::new(fx.env(Platform::MacOs), vec![elsewhere.clone()])
        .with_scratch(fx.scratch.path().to_path_buf());
    let listed: Vec<SourceBrowser> = importer.sources().iter().map(|p| p.browser).collect();
    assert_eq!(
        listed,
        vec![SourceBrowser::Safari],
        "only Safari, which is never OT's"
    );

    let forged = SourceProfile {
        browser: SourceBrowser::Chrome,
        id: "Default".into(),
        name: "Default".into(),
        store: dedicated.join("Default/Network/Cookies"),
        user_data: dedicated.clone(),
    };
    assert!(matches!(
        importer.hosts(&forged).await,
        Err(Error::Excluded { .. })
    ));
    assert!(matches!(
        importer.cookies(&forged, &["ot.test".to_owned()]).await,
        Err(Error::Excluded { .. })
    ));
    assert_eq!(fx.leftovers(), 0, "nothing was even copied");
}

// Firefox -----------------------------------------------------------------------------------------

#[tokio::test]
async fn firefox_and_zen_profiles_are_read_from_profiles_ini() {
    let fx = Fixture::new();
    let root = fx.path("Library/Application Support/Firefox");
    write(
        &root.join("profiles.ini"),
        b"[Install4F96D1932A9F858E]\nDefault=Profiles/abc.default-release\n\n\
          [Profile1]\nName=default\nIsRelative=1\nPath=Profiles/xyz.default\n\n\
          [Profile0]\nName=default-release\nIsRelative=1\nPath=Profiles/abc.default-release\n",
    );
    let mut conn = create_db(
        &root.join("Profiles/abc.default-release/cookies.sqlite"),
        "CREATE TABLE moz_cookies (id INTEGER PRIMARY KEY, originAttributes TEXT NOT NULL DEFAULT '',
            name TEXT, value TEXT, host TEXT, path TEXT, expiry INTEGER, lastAccessed INTEGER,
            creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER, inBrowserElement INTEGER DEFAULT 0,
            sameSite INTEGER DEFAULT 0, rawSameSite INTEGER DEFAULT 0, schemeMap INTEGER DEFAULT 0);
         INSERT INTO moz_cookies (name, value, host, path, expiry, isSecure, isHttpOnly, sameSite) VALUES
            ('sid', 'abc', '.site.test', '/', 1893456000, 1, 1, 2),
            ('ms', 'def', 'www.site.test', '/app', 1893456000000, 0, 0, 1),
            ('no', 'ghi', 'else.test', '/', 1893456000, 0, 0, 0);",
    )
    .await;
    // Firefox keeps its store in WAL mode; the copy opens the same.
    sqlx::raw_sql("PRAGMA journal_mode = WAL")
        .execute(&mut conn)
        .await
        .expect("wal");
    conn.close().await.expect("close");
    let zen = fx.path("Library/Application Support/zen");
    write(
        &zen.join("profiles.ini"),
        b"[Profile0]\nName=Default (release)\nIsRelative=1\nPath=Profiles/z.zen\n",
    );
    create_db(
        &zen.join("Profiles/z.zen/cookies.sqlite"),
        "CREATE TABLE moz_cookies (id INTEGER)",
    )
    .await;

    let importer = fx.importer(Platform::MacOs, None);
    let sources = importer.sources();
    let listed: Vec<(SourceBrowser, &str, &str)> = sources
        .iter()
        .map(|p| (p.browser, p.id.as_str(), p.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        vec![
            (
                SourceBrowser::Firefox,
                "abc.default-release",
                "default-release"
            ),
            (SourceBrowser::Zen, "z.zen", "Default (release)"),
            (SourceBrowser::Safari, "Safari", "Safari"),
        ],
        "a profile with no cookies.sqlite is left out"
    );

    let firefox = &sources[0];
    assert_eq!(
        importer.hosts(firefox).await.expect("hosts"),
        vec![
            HostCount {
                host: "else.test".into(),
                cookies: 1
            },
            HostCount {
                host: "site.test".into(),
                cookies: 1
            },
            HostCount {
                host: "www.site.test".into(),
                cookies: 1
            },
        ]
    );
    let cookies = importer
        .cookies(firefox, &["site.test".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(
        values(&cookies),
        vec![
            triple(".site.test", "sid", "abc"),
            triple("www.site.test", "ms", "def")
        ]
    );
    for cookie in &cookies.cookies {
        assert_eq!(
            cookie.expires,
            Some(1_893_456_000.0),
            "seconds and milliseconds alike"
        );
    }
    let sid = &cookies
        .cookies
        .iter()
        .find(|c| c.name == "sid")
        .expect("sid");
    assert_eq!(sid.same_site, Some(SameSite::Strict));
    assert!(sid.secure && sid.http_only);
    assert_eq!(fx.leftovers(), 0);
}

// Safari ------------------------------------------------------------------------------------------

/// Domain, name, path, value, flags and expiry (seconds since 2001).
type SafariCookie<'a> = (&'a str, &'a str, &'a str, &'a str, u32, f64);

/// A `Cookies.binarycookies` file in Safari's layout.
fn binarycookies(pages: &[&[SafariCookie<'_>]]) -> Vec<u8> {
    let pages: Vec<Vec<u8>> = pages
        .iter()
        .map(|cookies| {
            let records: Vec<Vec<u8>> = cookies
                .iter()
                .map(|(domain, name, path, value, flags, expiry)| {
                    let mut strings = Vec::new();
                    let mut offsets = Vec::new();
                    for s in [domain, name, path, value] {
                        offsets.push(56 + strings.len() as u32);
                        strings.extend_from_slice(s.as_bytes());
                        strings.push(0);
                    }
                    let mut r = Vec::new();
                    r.extend(((56 + strings.len()) as u32).to_le_bytes());
                    r.extend(1u32.to_le_bytes());
                    r.extend(flags.to_le_bytes());
                    r.extend(0u32.to_le_bytes());
                    for offset in offsets {
                        r.extend(offset.to_le_bytes());
                    }
                    r.extend(0u32.to_le_bytes()); // comment
                    r.extend(0u32.to_le_bytes()); // comment URL
                    r.extend(expiry.to_le_bytes());
                    r.extend(0f64.to_le_bytes());
                    r.extend(strings);
                    r
                })
                .collect();
            let mut page = vec![0, 0, 1, 0];
            page.extend((records.len() as u32).to_le_bytes());
            let mut at = 8 + 4 * records.len() + 4;
            for r in &records {
                page.extend((at as u32).to_le_bytes());
                at += r.len();
            }
            page.extend([0, 0, 0, 0]);
            for r in records {
                page.extend(r);
            }
            page
        })
        .collect();
    let mut out = b"cook".to_vec();
    out.extend((pages.len() as u32).to_be_bytes());
    for page in &pages {
        out.extend((page.len() as u32).to_be_bytes());
    }
    for page in pages {
        out.extend(page);
    }
    out.extend([0x07, 0x17, 0x20, 0x05, 0, 0, 0, 0]); // checksum and footer, unread
    out
}

#[tokio::test]
async fn safari_binarycookies_are_parsed() {
    let fx = Fixture::new();
    let store =
        fx.path("Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies");
    // 2030-01-01 as seconds since 2001.
    let expiry = 1_893_456_000.0 - 978_307_200.0;
    write(
        &store,
        &binarycookies(&[
            &[
                (".apple.test", "sid", "/", "v1", 5, expiry),
                ("www.apple.test", "pref", "/a", "v2", 0, expiry),
            ],
            &[("pear.test", "k", "/", "v3", 1, expiry)],
        ]),
    );

    let importer = fx.importer(Platform::MacOs, None);
    let safari = importer
        .sources()
        .into_iter()
        .next()
        .expect("safari listed");
    assert_eq!(safari.browser, SourceBrowser::Safari);
    assert_eq!(
        importer.hosts(&safari).await.expect("hosts"),
        vec![
            HostCount {
                host: "apple.test".into(),
                cookies: 1
            },
            HostCount {
                host: "pear.test".into(),
                cookies: 1
            },
            HostCount {
                host: "www.apple.test".into(),
                cookies: 1
            },
        ]
    );
    let cookies = importer
        .cookies(&safari, &["apple.test".to_owned()])
        .await
        .expect("cookies");
    assert_eq!(
        values(&cookies),
        vec![
            triple(".apple.test", "sid", "v1"),
            triple("www.apple.test", "pref", "v2")
        ]
    );
    let sid = cookies
        .cookies
        .iter()
        .find(|c| c.name == "sid")
        .expect("sid");
    assert!(sid.secure && sid.http_only);
    assert_eq!(sid.expires, Some(1_893_456_000.0));
    assert_eq!(
        fx.leftovers(),
        0,
        "Safari's file is read into memory, never copied"
    );

    assert!(safari::parse(b"nope").is_err());
    let mut truncated = binarycookies(&[&[("a.test", "n", "/", "v", 0, expiry)]]);
    truncated.truncate(40);
    assert!(safari::parse(&truncated).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn safari_without_full_disk_access_says_so() {
    use std::os::unix::fs::PermissionsExt as _;
    let fx = Fixture::new();
    let store =
        fx.path("Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies");
    write(&store, &binarycookies(&[]));
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    if std::fs::read(&store).is_ok() {
        return; // root reads anything: nothing to check
    }
    let importer = fx.importer(Platform::MacOs, None);
    let safari = importer
        .sources()
        .into_iter()
        .next()
        .expect("safari listed");
    let err = importer.hosts(&safari).await.expect_err("denied");
    assert!(matches!(err, Error::FullDiskAccess { .. }), "{err:?}");
    assert!(err.to_string().contains("Full Disk Access"));
}

#[test]
fn safari_is_listed_on_macos_only() {
    let fx = Fixture::new();
    for platform in [Platform::Linux, Platform::Windows] {
        assert!(fx.importer(platform, None).sources().is_empty());
    }
}

#[test]
fn ticked_hosts_take_their_subdomains_only() {
    let hosts = vec!["example.com".to_owned()];
    for domain in [
        ".example.com",
        "example.com",
        "a.example.com",
        ".b.a.EXAMPLE.com",
    ] {
        assert!(matches_any(domain, &hosts), "{domain}");
    }
    for domain in ["notexample.com", "example.com.evil", "com", ""] {
        assert!(!matches_any(domain, &hosts), "{domain}");
    }
    assert!(!matches_any("example.com", &[String::new()]));
}

#[test]
fn chromium_profiles_sort_default_first_then_by_number() {
    let fx = Fixture::new();
    let root = fx.path("Library/Application Support/Chromium");
    for dir in ["Profile 10", "Profile 2", "Default", "System Profile"] {
        write(&root.join(dir).join("Cookies"), b"");
    }
    let ids: Vec<String> = fx
        .importer(Platform::MacOs, None)
        .sources()
        .into_iter()
        .filter(|p| p.browser == SourceBrowser::Chromium)
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, ["Default", "Profile 2", "Profile 10"]);
}
