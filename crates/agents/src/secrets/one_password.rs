//! A [`SecretStore`] over another that understands 1Password references (plan 01a2c5bb).
//!
//! A saved value that is an `op://` reference is kept in a small JSON file, on every OS, since it
//! says where a secret is and is not one. Everything else goes to the inner store. Reading a
//! reference runs `op`; the value is then reused from memory for [`TTL`] and never written down.
//!
//! A login saved as a JSON object of `username` and `token` (a forge's or an issue tracker's) counts
//! as a reference when its token is one: the username is kept beside it, and reading the login
//! gives the same object with the token resolved.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use ot_api::domain::UnixMillis;
use ot_api::domain::secret_reference::BadReference;
use ot_api::{OnePasswordConfig, OnePasswordFailure, OnePasswordMode, OnePasswordStatus};
use serde::{Deserialize, Serialize};

use super::connection::{Environment, check_config, check_token, token_ref};
use super::op::OpCli;
use super::reference::{Reference, is_reference};
use super::{SecretError, SecretStatus, SecretStore, SecretValue};

/// The references' file, in otd's data folder.
pub const REFERENCES_FILE: &str = "secret-references.json";

/// How long a resolved value is reused.
const TTL: Duration = Duration::from_secs(5 * 60);

/// A login of a forge or an issue tracker, as their credentials are saved.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Login {
    #[serde(default)]
    username: String,
    token: String,
}

/// A saved text that reads from 1Password.
enum Saved {
    Value(Reference),
    Login { username: String, token: Reference },
}

impl Saved {
    /// `text` as one; `None` when it is a secret itself.
    fn parse(text: &str) -> Result<Option<Self>, SecretError> {
        if is_reference(text) {
            return Reference::parse(text).map(|reference| Some(Self::Value(reference)));
        }
        match serde_json::from_str::<Login>(text) {
            Ok(login) if is_reference(&login.token) => Ok(Some(Self::Login {
                token: Reference::parse(&login.token)?,
                username: login.username,
            })),
            _ => Ok(None),
        }
    }

    const fn reference(&self) -> &Reference {
        match self {
            Self::Value(reference)
            | Self::Login {
                token: reference, ..
            } => reference,
        }
    }
}

/// The references by secret ref, read from disk each time: the file is small and rarely asked.
#[derive(Debug)]
struct ReferenceFile {
    path: PathBuf,
    /// Held over every read and change.
    lock: Mutex<()>,
}

impl ReferenceFile {
    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn failed(&self, what: &str, err: impl std::fmt::Display) -> SecretError {
        SecretError::Store(format!("{what} {}: {err}", self.path.display()))
    }

    fn load(&self) -> Result<BTreeMap<String, String>, SecretError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|err| self.failed("could not read", err))
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(err) => Err(self.failed("could not read", err)),
        }
    }

    fn save(&self, references: &BTreeMap<String, String>) -> Result<(), SecretError> {
        let written = || -> std::io::Result<()> {
            use std::io::Write as _;
            let dir = match self.path.parent() {
                Some(dir) if !dir.as_os_str().is_empty() => dir,
                _ => Path::new("."),
            };
            // Readable by the owner only, which `tempfile` sees to, and the rename keeps.
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer_pretty(&mut file, references)?;
            file.write_all(b"\n")?;
            file.as_file().sync_all()?;
            file.persist(&self.path)?;
            Ok(())
        };
        written().map_err(|err| self.failed("could not save", err))
    }

    fn all(&self) -> Result<BTreeMap<String, String>, SecretError> {
        let _held = self.lock();
        self.load()
    }

    fn get(&self, secret_ref: &str) -> Result<Option<String>, SecretError> {
        let _held = self.lock();
        Ok(self.load()?.remove(secret_ref))
    }

    /// Keep `text` under `secret_ref`, or nothing. Returns what was there.
    fn set(&self, secret_ref: &str, text: Option<&str>) -> Result<Option<String>, SecretError> {
        let _held = self.lock();
        let mut references = self.load()?;
        let old = match text {
            Some(text) => references.insert(secret_ref.to_owned(), text.to_owned()),
            None => references.remove(secret_ref),
        };
        if old.as_deref() != text {
            self.save(&references)?;
        }
        Ok(old)
    }
}

/// One `op read`, shared by everyone who asks for the same reference meanwhile.
type Reading = Arc<OnceLock<(Instant, Result<SecretValue, SecretError>)>>;

/// How `op` signs in, and how that went.
#[derive(Default)]
struct Connected {
    config: OnePasswordConfig,
    /// Counts the changes, so a read begun before one says nothing of the settings after it.
    changes: u64,
    last_failure: Option<OnePasswordFailure>,
}

/// See the module's documentation.
pub struct OnePasswordStore {
    inner: Arc<dyn SecretStore>,
    references: ReferenceFile,
    op: OpCli,
    connected: Mutex<Connected>,
    ttl: Duration,
    resolved: Mutex<HashMap<Reference, Reading>>,
}

impl std::fmt::Debug for OnePasswordStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OnePasswordStore")
            .field("inner", &self.inner)
            .field("references", &self.references.path)
            .finish_non_exhaustive()
    }
}

impl OnePasswordStore {
    /// `inner`, with references kept in the file `references` and resolved by `op`.
    #[must_use]
    pub fn new(inner: Arc<dyn SecretStore>, references: PathBuf, op: OpCli) -> Self {
        Self {
            inner,
            references: ReferenceFile {
                path: references,
                lock: Mutex::new(()),
            },
            op,
            connected: Mutex::default(),
            ttl: TTL,
            resolved: Mutex::default(),
        }
    }

    /// Forget every resolved value: the next read of each asks 1Password again.
    pub fn forget_resolved(&self) {
        self.resolved().clear();
    }

    fn connected(&self) -> MutexGuard<'_, Connected> {
        self.connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Something about how `op` signs in changed: what was read before counts no more.
    fn changed(&self, config: Option<OnePasswordConfig>) {
        {
            let mut connected = self.connected();
            if let Some(config) = config {
                connected.config = config;
            }
            connected.changes += 1;
            connected.last_failure = None;
        }
        // After the change, so a read that starts now and is kept used the new settings.
        self.forget_resolved();
    }

    /// How `op` signs in, as it was set.
    #[must_use]
    pub fn config(&self) -> OnePasswordConfig {
        self.connected().config.clone()
    }

    /// `config` tidied, as [`Self::set_config`] takes it.
    ///
    /// # Errors
    /// [`SecretError::OpUnusable`], saying what is wrong with it.
    pub fn check_config(config: OnePasswordConfig) -> Result<OnePasswordConfig, SecretError> {
        check_config(config)
    }

    /// Sign in as `config` says from now on, and forget every resolved value.
    pub fn set_config(&self, config: OnePasswordConfig) {
        self.changed(Some(config));
    }

    /// Whether [`Self::set_token`] would take `token` for `mode`.
    ///
    /// # Errors
    /// [`SecretError::OpUnusable`], saying why not.
    pub fn check_token(mode: OnePasswordMode, token: Option<&str>) -> Result<(), SecretError> {
        if token_ref(mode).is_none() {
            return Err(SecretError::OpUnusable {
                why: "the desktop app takes no token".to_owned(),
            });
        }
        check_token(token).map(|_| ())
    }

    /// Save `mode`'s token in the platform's store, or delete it when there is none, and forget
    /// every resolved value.
    ///
    /// # Errors
    /// As [`Self::check_token`], or the store's own failure.
    pub fn set_token(&self, mode: OnePasswordMode, token: Option<&str>) -> Result<(), SecretError> {
        Self::check_token(mode, token)?;
        let secret_ref = token_ref(mode).unwrap_or_default();
        // The inner store: a token must never need `op` to be read.
        let result = match check_token(token)? {
            Some(token) => self.inner.put(secret_ref, &SecretValue::new(token)),
            None => self.inner.delete(secret_ref),
        };
        self.changed(None);
        result
    }

    /// The setting and whether it can work. Asks `op` its version and reads no reference.
    #[must_use]
    pub fn connection_status(&self) -> OnePasswordStatus {
        let (config, last_failure) = {
            let connected = self.connected();
            (connected.config.clone(), connected.last_failure.clone())
        };
        let environment = Environment::read(&self.op.host_env());
        let chosen = environment.choose(&config).ok();
        let saved = |mode| {
            token_ref(mode)
                .and_then(|secret_ref| self.inner.status(secret_ref).ok())
                .is_some_and(|status| status.is_saved())
        };
        let service_account_token_saved = saved(OnePasswordMode::ServiceAccount);
        let connect_token_saved = saved(OnePasswordMode::Connect);
        let references = self.references.all().map(|all| all.len());
        let set_up = environment.is_set()
            || config != OnePasswordConfig::default()
            || !matches!(references, Ok(0));
        let op = self.op.find();
        let problem = environment
            .problem(&config, self.inner.as_ref())
            .and(references.as_ref().map(|_| ()).map_err(Clone::clone))
            .and(op.as_ref().map(|_| ()).map_err(Clone::clone))
            .err()
            .filter(|_| set_up)
            .map(|err| err.to_string());
        let token_source = chosen.as_ref().and_then(|chosen| {
            let has_one = match (chosen.source, chosen.mode) {
                (_, OnePasswordMode::DesktopApp) => false,
                (ot_api::OnePasswordTokenSource::Environment, _) => true,
                (_, OnePasswordMode::ServiceAccount) => service_account_token_saved,
                (_, OnePasswordMode::Connect) => connect_token_saved,
            };
            has_one.then_some(chosen.source)
        });
        OnePasswordStatus {
            config,
            mode: chosen.map(|chosen| chosen.mode),
            from_environment: environment.is_set(),
            token_source,
            service_account_token_saved,
            connect_token_saved,
            op_installed: op.is_ok(),
            op_version: op.ok().and_then(|program| self.op.version(&program)),
            references: references.unwrap_or_default(),
            uses: Vec::new(),
            set_up,
            problem,
            last_failure,
        }
    }

    /// Every credential saved as a reference: its secret ref, and the reference alone (without a
    /// login's username). Never runs `op`.
    ///
    /// # Errors
    /// When the references' file cannot be read.
    pub fn references(&self) -> Result<Vec<(String, String)>, SecretError> {
        Ok(self
            .references
            .all()?
            .into_iter()
            .filter_map(|(secret_ref, text)| {
                let saved = Saved::parse(&text).ok()??;
                Some((secret_ref, saved.reference().as_str().to_owned()))
            })
            .collect())
    }

    /// Read `reference` now, and say only whether that worked.
    ///
    /// # Errors
    /// Why it could not be read. What was given is not repeated unless it is a reference.
    pub fn check(&self, reference: &str) -> Result<(), SecretError> {
        if !is_reference(reference) {
            return Err(SecretError::BadReference(BadReference {
                reference: "what you entered".to_owned(),
                why: "it does not start with op://".to_owned(),
            }));
        }
        let reference = Reference::parse(reference)?;
        // Asked anew: a value from before would say nothing of now.
        self.resolved().remove(&reference);
        self.read(&reference).map(|_| ())
    }

    /// The value a well-formed `reference` names.
    ///
    /// # Errors
    /// Why it could not be read.
    pub fn read_reference(&self, reference: &str) -> Result<SecretValue, SecretError> {
        self.read(&Reference::parse(reference)?)
    }

    /// Ask `op` for `reference`, and note how it went.
    fn ask(&self, reference: &Reference) -> Result<SecretValue, SecretError> {
        let (config, changes) = {
            let connected = self.connected();
            (connected.config.clone(), connected.changes)
        };
        let result = Environment::read(&self.op.host_env())
            .connection(&config, self.inner.as_ref())
            .and_then(|connection| self.op.read(reference, &connection));
        let mut connected = self.connected();
        if connected.changes == changes {
            connected.last_failure = result.as_ref().err().map(|err| OnePasswordFailure {
                at: UnixMillis::now(),
                message: err.to_string(),
            });
        }
        drop(connected);
        result
    }

    fn resolved(&self) -> MutexGuard<'_, HashMap<Reference, Reading>> {
        self.resolved.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget the value of what was saved as `text`.
    fn forget(&self, text: Option<String>) {
        if let Some(Ok(Some(saved))) = text.as_deref().map(Saved::parse) {
            self.resolved().remove(saved.reference());
        }
    }

    fn read(&self, reference: &Reference) -> Result<SecretValue, SecretError> {
        let reading = {
            let mut resolved = self.resolved();
            // One still being read has no answer yet, and is joined.
            resolved.retain(|_, reading| {
                reading
                    .get()
                    .is_none_or(|(at, result)| result.is_ok() && at.elapsed() < self.ttl)
            });
            Arc::clone(resolved.entry(reference.clone()).or_default())
        };
        let (_, result) = reading.get_or_init(|| {
            let result = self.ask(reference);
            (Instant::now(), result)
        });
        // A failure is asked again next time, and a one-time code is soon another.
        if result.is_err() || reference.is_one_time_code() {
            let mut resolved = self.resolved();
            if resolved
                .get(reference)
                .is_some_and(|kept| Arc::ptr_eq(kept, &reading))
            {
                resolved.remove(reference);
            }
        }
        result.clone()
    }

    fn resolve(&self, text: &str) -> Result<SecretValue, SecretError> {
        match Saved::parse(text)? {
            Some(Saved::Value(reference)) => self.read(&reference),
            Some(Saved::Login { username, token }) => {
                let token = self.read(&token)?.expose().to_owned();
                serde_json::to_string(&Login { username, token })
                    .map(SecretValue::new)
                    .map_err(|_| SecretError::Store("a login could not be put together".to_owned()))
            }
            None => Err(SecretError::Store(format!(
                "{REFERENCES_FILE} holds something that is not a 1Password reference"
            ))),
        }
    }
}

impl SecretStore for OnePasswordStore {
    fn put(&self, secret_ref: &str, value: &SecretValue) -> Result<(), SecretError> {
        let text = value.expose();
        if Saved::parse(text)?.is_some() {
            let old = self.references.set(secret_ref, Some(text.trim()))?;
            self.forget(old);
            // Saved again is a wish to read it again.
            self.forget(Some(text.to_owned()));
            self.inner.delete(secret_ref)
        } else {
            self.inner.put(secret_ref, value)?;
            let old = self.references.set(secret_ref, None)?;
            self.forget(old);
            Ok(())
        }
    }

    fn get(&self, secret_ref: &str) -> Result<Option<SecretValue>, SecretError> {
        match self.references.get(secret_ref) {
            Ok(Some(text)) => self.resolve(&text).map(Some),
            Ok(None) => self.inner.get(secret_ref),
            // A broken file must not take the other secrets with it.
            Err(err) => self.inner.get(secret_ref)?.map(Some).ok_or(err),
        }
    }

    fn status(&self, secret_ref: &str) -> Result<SecretStatus, SecretError> {
        match self.references.get(secret_ref) {
            Ok(Some(text)) => Ok(SecretStatus::Reference(text)),
            Ok(None) => self.inner.status(secret_ref),
            Err(err) => match self.inner.status(secret_ref)? {
                SecretStatus::Missing => Err(err),
                found => Ok(found),
            },
        }
    }

    fn delete(&self, secret_ref: &str) -> Result<(), SecretError> {
        let old = self.references.set(secret_ref, None);
        self.inner.delete(secret_ref)?;
        self.forget(old?);
        Ok(())
    }

    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn check(&self) -> Result<(), SecretError> {
        self.inner.check()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::super::{MemorySecretStore, RefusingSecretStore};
    use super::*;
    use crate::testing::FakeOp;

    const REF: &str = "mcp/x/env:TOKEN";
    const VALUE: &str = "hunter2-resolved-value";
    const AT: &str = "op://Private/Git Hub/token";

    /// A store over `inner` whose `op` is the shell script `body`.
    struct Rig {
        op: FakeOp,
        store: OnePasswordStore,
    }

    impl Rig {
        fn over(inner: Arc<dyn SecretStore>, body: &str) -> anyhow::Result<Self> {
            let op = FakeOp::new(body)?;
            let store = OnePasswordStore::new(inner, op.dir().join(REFERENCES_FILE), op.cli());
            Ok(Self { op, store })
        }

        fn new(body: &str) -> anyhow::Result<Self> {
            Self::over(Arc::new(MemorySecretStore::new()), body)
        }

        fn calls(&self) -> Vec<String> {
            self.op.calls()
        }

        fn put(&self, value: &str) -> Result<(), SecretError> {
            self.store.put(REF, &SecretValue::new(value))
        }

        fn get(&self) -> Result<Option<String>, SecretError> {
            Ok(self.store.get(REF)?.map(|v| v.expose().to_owned()))
        }

        fn refused(&self) -> SecretError {
            match self.get() {
                Ok(_) => panic!("it was read"),
                Err(err) => err,
            }
        }
    }

    fn prints() -> String {
        format!("printf %s '{VALUE}'")
    }

    #[test]
    fn a_reference_is_read_with_one_argument_and_reused() -> anyhow::Result<()> {
        let rig = Rig::new(&prints())?;
        rig.put(AT)?;
        assert_eq!(
            rig.store.status(REF)?,
            SecretStatus::Reference(AT.to_owned())
        );
        assert!(rig.calls().is_empty(), "saving and asking run nothing");

        assert_eq!(rig.get()?.as_deref(), Some(VALUE));
        assert_eq!(rig.get()?.as_deref(), Some(VALUE));
        assert_eq!(rig.calls(), [format!("3|read|--no-newline|{AT}")]);

        rig.store.forget_resolved();
        rig.get()?;
        assert_eq!(rig.calls().len(), 2, "dropped from memory");
        rig.put(AT)?;
        rig.get()?;
        assert_eq!(rig.calls().len(), 3, "saved again, read again");

        // Nothing but the reference is on disk, for the owner only.
        let file = rig.op.dir().join(REFERENCES_FILE);
        assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
        for entry in std::fs::read_dir(rig.op.dir())? {
            let path = entry?.path();
            let holds = std::fs::read_to_string(&path)?.contains(VALUE);
            assert_eq!(holds, path.ends_with("op"), "{}", path.display());
        }
        assert!(!format!("{:?}", rig.store).contains(VALUE));
        Ok(())
    }

    #[test]
    fn a_value_is_reused_until_it_is_old() -> anyhow::Result<()> {
        assert_eq!(TTL, Duration::from_secs(300));
        let mut rig = Rig::new(&prints())?;
        rig.store.ttl = Duration::from_millis(200);
        rig.put(AT)?;
        rig.get()?;
        std::thread::sleep(Duration::from_millis(250));
        rig.get()?;
        assert_eq!(rig.calls().len(), 2);
        Ok(())
    }

    #[test]
    fn a_one_time_code_is_never_reused() -> anyhow::Result<()> {
        let rig = Rig::new("printf 123456")?;
        rig.put("op://Private/GitHub/code?attribute=otp")?;
        rig.get()?;
        rig.get()?;
        assert_eq!(rig.calls().len(), 2);
        Ok(())
    }

    #[test]
    fn concurrent_reads_run_op_once() -> anyhow::Result<()> {
        for (body, works) in [
            (format!("sleep 0.5; {}", prints()), true),
            (
                "sleep 0.5; echo 'not signed in' >&2; exit 1".to_owned(),
                false,
            ),
        ] {
            let rig = Rig::new(&body)?;
            rig.put(AT)?;
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        start.wait();
                        assert_eq!(rig.get().is_ok(), works);
                    });
                }
            });
            assert_eq!(rig.calls().len(), 1, "{body}");
        }
        Ok(())
    }

    #[test]
    fn a_reference_and_a_value_replace_each_other() -> anyhow::Result<()> {
        let inner = Arc::new(MemorySecretStore::new());
        let rig = Rig::over(Arc::clone(&inner) as Arc<dyn SecretStore>, &prints())?;
        assert_eq!(rig.store.status(REF)?, SecretStatus::Missing);
        rig.put("raw")?;
        assert_eq!(rig.store.status(REF)?, SecretStatus::Value);
        rig.put(AT)?;
        assert!(inner.refs().is_empty(), "the raw value is gone");
        rig.put("raw again")?;
        assert_eq!(rig.get()?.as_deref(), Some("raw again"));
        assert_eq!(rig.store.status(REF)?, SecretStatus::Value);
        rig.put(AT)?;
        rig.store.delete(REF)?;
        assert_eq!(rig.store.status(REF)?, SecretStatus::Missing);
        assert!(rig.get()?.is_none());
        assert!(rig.calls().is_empty());

        assert!(matches!(
            rig.put("op://Private/GitHub"),
            Err(SecretError::BadReference(_))
        ));
        assert_eq!(rig.store.status(REF)?, SecretStatus::Missing);
        Ok(())
    }

    #[test]
    fn a_login_keeps_its_username_and_reads_its_token() -> anyhow::Result<()> {
        // A value with a quote in it must still make a login.
        let rig = Rig::new("printf '%s' 'a\"b'")?;
        let login = format!(r#"{{"username":"me@example.com","token":"{AT}"}}"#);
        rig.put(&login)?;
        assert_eq!(rig.store.status(REF)?, SecretStatus::Reference(login));
        let read: serde_json::Value = serde_json::from_str(&rig.get()?.unwrap_or_default())?;
        assert_eq!(
            read,
            serde_json::json!({ "username": "me@example.com", "token": "a\"b" })
        );
        Ok(())
    }

    #[test]
    fn a_platform_with_no_store_keeps_references_and_refuses_values() -> anyhow::Result<()> {
        let rig = Rig::over(Arc::new(RefusingSecretStore), &prints())?;
        assert!(matches!(rig.put("raw"), Err(SecretError::Unsupported)));
        rig.put(AT)?;
        assert_eq!(rig.get()?.as_deref(), Some(VALUE));
        assert!(matches!(rig.put("raw"), Err(SecretError::Unsupported)));
        assert_eq!(
            rig.get()?.as_deref(),
            Some(VALUE),
            "a refusal changes nothing"
        );
        Ok(())
    }

    #[test]
    fn each_failure_is_its_own_and_tells_no_value() -> anyhow::Result<()> {
        let fails = |said: &str| format!("{}; echo \"{said}\" >&2; exit 1", prints());
        type Expected = fn(&SecretError) -> bool;
        let cases: [(String, Expected); 4] = [
            (fails("You are not currently signed in."), |err| {
                matches!(err, SecretError::OpSignedOut)
            }),
            (fails("could not find item Git Hub in vault"), |err| {
                matches!(err, SecretError::OpNotFound { .. })
            }),
            (fails(VALUE), |err| {
                matches!(err, SecretError::OpFailed { .. })
            }),
            ("true".to_owned(), |err| {
                matches!(err, SecretError::OpFailed { .. })
            }),
        ];
        for (body, expected) in cases {
            let rig = Rig::new(&body)?;
            rig.put(AT)?;
            let err = rig.refused();
            assert!(expected(&err), "{body}: {err}");
            assert!(!format!("{err} {err:?}").contains(VALUE), "{err}");
            rig.refused();
            assert_eq!(rig.calls().len(), 2, "a failure is asked again");
        }

        let mut rig = Rig::new("")?;
        rig.put(AT)?;
        rig.store.op = OpCli::on_path(rig.op.dir().join("empty"));
        assert!(matches!(rig.refused(), SecretError::OpNotInstalled));
        Ok(())
    }

    #[test]
    fn a_slow_op_is_given_up_on_with_what_it_started() -> anyhow::Result<()> {
        let mut rig = Rig::new(&format!("{}; sleep 30 & sleep 30", prints()))?;
        rig.put(AT)?;
        rig.store.op = OpCli::on_path(rig.op.dir()).with_timeout(Duration::from_millis(300));
        let started = Instant::now();
        let err = rig.refused();
        assert!(matches!(err, SecretError::OpTimedOut { .. }), "{err}");
        assert!(!format!("{err:?}").contains(VALUE));
        assert!(started.elapsed() < Duration::from_secs(10));
        Ok(())
    }

    #[test]
    fn a_process_op_leaves_behind_does_not_hold_the_value_up() -> anyhow::Result<()> {
        let rig = Rig::new(&format!("sleep 5 & {}", prints()))?;
        rig.put(AT)?;
        let started = Instant::now();
        assert_eq!(rig.get()?.as_deref(), Some(VALUE));
        assert!(started.elapsed() < Duration::from_secs(4));
        Ok(())
    }

    #[test]
    fn a_broken_file_leaves_the_other_secrets_readable() -> anyhow::Result<()> {
        let rig = Rig::new(&prints())?;
        rig.put("raw")?;
        std::fs::write(rig.op.dir().join(REFERENCES_FILE), "{")?;
        assert_eq!(rig.get()?.as_deref(), Some("raw"));
        assert!(matches!(
            rig.store.get("mcp/other"),
            Err(SecretError::Store(_))
        ));
        assert!(rig.put(AT).is_err(), "nothing is overwritten");
        Ok(())
    }

    /// What a shell adds to its own environment.
    const SHELL_ADDS: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

    /// otd's environment in these tests: every kind of variable that must not reach `op`, and
    /// `more`.
    fn otd_env<'a>(more: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        let mut vars = vec![
            ("HOME", "/home/me"),
            ("PATH", "/usr/bin:/bin"),
            ("DATABASE_URL", "sqlite://x"),
            ("GH_TOKEN", "ghp_x"),
            ("OP_ACCOUNT", "other"),
            ("OP_SESSION_my", "session"),
            ("XDG_RUNTIME_DIR", "/run/me"),
            (crate::child_env::PASSTHROUGH_ENV, "GH_TOKEN OP_ACCOUNT"),
        ];
        vars.extend(more);
        vars
    }

    /// The variables the last `op` run got, without the shell's own.
    fn got(op: &FakeOp) -> Vec<String> {
        op.env()
            .into_iter()
            .filter(|line| {
                !SHELL_ADDS.contains(&line.split_once('=').map_or(line.as_str(), |(name, _)| name))
            })
            .collect()
    }

    fn store_with(op: &FakeOp, env: &[(&str, &str)]) -> OnePasswordStore {
        OnePasswordStore::new(
            Arc::new(MemorySecretStore::new()),
            op.dir().join(REFERENCES_FILE),
            op.cli().with_env(&otd_env(env)),
        )
    }

    fn connect(host: &str) -> OnePasswordConfig {
        OnePasswordConfig {
            mode: OnePasswordMode::Connect,
            connect_host: Some(host.to_owned()),
            ..OnePasswordConfig::default()
        }
    }

    const SERVICE: OnePasswordConfig = OnePasswordConfig {
        mode: OnePasswordMode::ServiceAccount,
        account: None,
        connect_host: None,
    };
    const BASE: [&str; 2] = ["HOME=/home/me", "PATH=/usr/bin:/bin"];

    #[test]
    fn each_mode_gives_op_its_own_variables_and_no_others() -> anyhow::Result<()> {
        let op = FakeOp::printing(VALUE)?;
        let store = store_with(&op, &[]);
        store.set_token(OnePasswordMode::ServiceAccount, Some("ops_saved"))?;
        store.set_token(OnePasswordMode::Connect, Some("connect_saved"))?;

        store.set_config(OnePasswordConfig {
            account: Some("my".to_owned()),
            ..OnePasswordConfig::default()
        });
        store.check(AT)?;
        assert_eq!(got(&op), [BASE[0], BASE[1], "XDG_RUNTIME_DIR=/run/me"]);
        assert_eq!(
            op.calls(),
            [format!("4|read|--no-newline|{AT}|--account=my")]
        );

        store.set_config(SERVICE);
        store.check(AT)?;
        assert_eq!(
            got(&op),
            [BASE[0], "OP_SERVICE_ACCOUNT_TOKEN=ops_saved", BASE[1]]
        );

        store.set_config(connect("http://10.0.0.2:8080"));
        store.check(AT)?;
        assert_eq!(
            got(&op),
            [
                BASE[0],
                "OP_CONNECT_HOST=http://10.0.0.2:8080",
                "OP_CONNECT_TOKEN=connect_saved",
                BASE[1],
            ]
        );
        assert_eq!(
            op.calls().last().map(String::as_str),
            Some(format!("3|read|--no-newline|{AT}").as_str()),
            "an account is the desktop app's"
        );
        Ok(())
    }

    #[test]
    fn a_token_in_the_environment_wins() -> anyhow::Result<()> {
        use ot_api::OnePasswordTokenSource::{Environment, Saved};
        let op = FakeOp::printing(VALUE)?;
        let token = ("OP_SERVICE_ACCOUNT_TOKEN", "ops_env");
        let host = ("OP_CONNECT_HOST", "https://connect.example.com");
        let connect_token = ("OP_CONNECT_TOKEN", "connect_env");

        let store = store_with(&op, &[token, host]);
        store.set_config(connect("https://other.example.com"));
        store.check(AT)?;
        assert_eq!(
            got(&op),
            [BASE[0], "OP_SERVICE_ACCOUNT_TOKEN=ops_env", BASE[1]]
        );
        let status = store.connection_status();
        assert_eq!(status.mode, Some(OnePasswordMode::ServiceAccount));
        assert_eq!(status.token_source, Some(Environment));
        assert!(status.from_environment && status.problem.is_none());

        let store = store_with(&op, &[host, connect_token]);
        store.check(AT)?;
        assert_eq!(
            got(&op),
            [
                BASE[0],
                "OP_CONNECT_HOST=https://connect.example.com",
                "OP_CONNECT_TOKEN=connect_env",
                BASE[1],
            ]
        );

        // Half of a Connect server is none: the saved choice stands.
        let store = store_with(&op, &[connect_token]);
        store.set_token(OnePasswordMode::ServiceAccount, Some("ops_saved"))?;
        store.set_config(SERVICE);
        let status = store.connection_status();
        assert_eq!(status.token_source, Some(Saved));
        assert!(!status.from_environment);

        // Both kinds: told, and `op` is not run.
        let before = op.calls().len();
        let store = store_with(&op, &[token, host, connect_token]);
        let status = store.connection_status();
        assert_eq!((status.mode, status.token_source), (None, None));
        let problem = status.problem.unwrap_or_default();
        assert!(problem.contains("has both"), "{problem}");
        assert!(!problem.contains("_env"), "{problem}");
        assert!(matches!(
            store.check(AT),
            Err(SecretError::OpUnusable { .. })
        ));
        let reads = op.calls()[before..]
            .iter()
            .filter(|call| call.contains("read"))
            .count();
        assert_eq!(reads, 0);

        // A public http address in the environment is refused as a saved one is.
        let store = store_with(&op, &[("OP_CONNECT_HOST", "http://8.8.8.8"), connect_token]);
        assert!(store.connection_status().problem.is_some());
        assert!(store.check(AT).is_err());
        Ok(())
    }

    #[test]
    fn changing_a_setting_drops_what_was_read() -> anyhow::Result<()> {
        let rig = Rig::new(&prints())?;
        rig.put(AT)?;
        let mut reads = 0;
        let mut read = |why: &str| -> anyhow::Result<()> {
            rig.get()?;
            rig.get()?;
            reads += 1;
            assert_eq!(rig.calls().len(), reads, "{why}");
            Ok(())
        };
        read("first")?;
        rig.store.set_config(OnePasswordConfig {
            account: Some("my".to_owned()),
            ..OnePasswordConfig::default()
        });
        read("the account")?;
        rig.store
            .set_token(OnePasswordMode::ServiceAccount, Some("ops_a"))?;
        read("a token")?;
        rig.store.set_config(SERVICE);
        read("the mode")?;
        rig.store.set_token(OnePasswordMode::ServiceAccount, None)?;
        assert!(matches!(rig.refused(), SecretError::OpUnusable { .. }));
        Ok(())
    }

    #[test]
    fn the_status_tells_what_is_wrong_and_no_secret() -> anyhow::Result<()> {
        let rig = Rig::new(
            "[ \"$3\" = op://a/b/c ] && printf x || { echo 'could not find item' >&2; exit 1; }",
        )?;
        let status = rig.store.connection_status();
        assert!(!status.set_up && status.problem.is_none(), "{status:?}");
        assert!(status.op_installed);
        assert_eq!(status.op_version.as_deref(), Some(FakeOp::VERSION));
        assert_eq!(rig.calls(), ["1|--version"]);

        rig.store.set_config(SERVICE);
        let problem = rig.store.connection_status().problem.unwrap_or_default();
        assert!(problem.contains("no service account token"), "{problem}");
        rig.store
            .set_token(OnePasswordMode::ServiceAccount, Some("ops_hidden"))?;
        let status = rig.store.connection_status();
        assert!(status.problem.is_none() && status.service_account_token_saved);

        assert!(rig.store.check(AT).is_err());
        let status = rig.store.connection_status();
        let failure = status.last_failure.clone().map(|f| f.message);
        assert!(failure.is_some_and(|why| why.contains(AT)));
        assert!(!serde_json::to_string(&status)?.contains("ops_hidden"));
        rig.store.check("op://a/b/c")?;
        assert!(rig.store.connection_status().last_failure.is_none());

        // A key pasted by mistake is not said back.
        let why = match rig.store.check("sk-pasted") {
            Ok(()) => panic!("it was read"),
            Err(err) => err.to_string(),
        };
        assert!(!why.contains("sk-pasted"), "{why}");

        // No `op`: a problem once something uses 1Password, and not before.
        let empty = tempfile::tempdir()?;
        let store = OnePasswordStore::new(
            Arc::new(MemorySecretStore::new()),
            empty.path().join(REFERENCES_FILE),
            OpCli::on_path(empty.path()).with_env(&[]),
        );
        assert!(store.connection_status().problem.is_none());
        store.put(REF, &SecretValue::new(AT))?;
        let status = store.connection_status();
        assert_eq!((status.references, status.op_installed), (1, false));
        let problem = status.problem.unwrap_or_default();
        assert!(problem.contains("not installed"), "{problem}");
        Ok(())
    }
}
