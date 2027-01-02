//! The lists the issue pickers offer (labels, assignable people, milestones, types, priorities), kept per
//! repository so opening a picker rarely asks the tracker.
//!
//! - A list is fresh for [`CANDIDATE_TTL_MS`]; people, who rarely change, for [`PEOPLE_TTL_MS`]. People are in the
//!   database too, so a restart keeps them.
//! - Older people are answered at once and read again behind the answer. Another older list waits for the tracker,
//!   and is the answer when the tracker fails.
//! - A failed read replaces nothing and is not kept.
//! - Reads of one list at once share one request.
//! - Each list says which tracker it is of ([`ot_issues::TrackerRegistry::identity`]) and is used for no other. A
//!   change of tracker or login also drops what is kept ([`Service::forget_issue_candidates`]), and a read begun
//!   before it is thrown away when it ends.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use ot_api::domain::{IssueLabel, IssueUser, RepositoryId, UnixMillis};
use ot_api::{ApiError, RpcResult};
use ot_issues::{IssueError, IssueTracker};
use ot_store::IssuePeople;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::Service;
use crate::issues::issue_error;
use crate::rpc::store_error;

/// How long a kept list is served before the tracker is asked again (plan 389a511d).
pub(crate) const CANDIDATE_TTL_MS: i64 = 5 * 60 * 1000;

/// The same for people.
pub(crate) const PEOPLE_TTL_MS: i64 = 24 * 60 * 60 * 1000;

/// How often a read starts over because the tracker or its login changed under it.
const RESTARTS: usize = 3;

/// Which list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CandidateList {
    Labels,
    Users,
    Milestones,
    Types,
    Priorities,
}

impl CandidateList {
    const fn ttl_ms(self) -> i64 {
        match self {
            Self::Users => PEOPLE_TTL_MS,
            Self::Labels | Self::Milestones | Self::Types | Self::Priorities => CANDIDATE_TTL_MS,
        }
    }

    /// The list as `tracker` has it now.
    async fn read(self, tracker: &dyn IssueTracker) -> Result<Value, IssueError> {
        let cancel = CancellationToken::new();
        match self {
            Self::Labels => json(&tracker.labels(&cancel).await?),
            Self::Users => json(&tracker.assignable_users(&cancel).await?),
            Self::Milestones => json(&tracker.milestones(&cancel).await?),
            Self::Types => json(&tracker.types(&cancel).await?),
            Self::Priorities => json(&tracker.priorities(&cancel).await?),
        }
    }
}

fn json<T: Serialize>(list: &[T]) -> Result<Value, IssueError> {
    serde_json::to_value(list).map_err(|err| IssueError::Failed(err.to_string()))
}

type Key = (RepositoryId, CandidateList);

#[derive(Clone, Debug)]
struct Kept {
    /// Which tracker the list is of.
    tracker: String,
    /// `None` once it is known to lack something: it is not fresh, whatever the time.
    read_at: Option<UnixMillis>,
    list: Value,
}

impl Kept {
    fn is_fresh(&self, list: CandidateList, now: UnixMillis) -> bool {
        self.read_at
            .is_some_and(|at| now.0.saturating_sub(at.0) < list.ttl_ms())
    }
}

/// How a read ended.
#[derive(Clone, Debug)]
enum Outcome {
    Read(Value),
    Failed(jsonrpsee::types::ErrorObjectOwned),
    /// The tracker or its login changed meanwhile: the answer may be another account's.
    Outdated,
}

type Waiting = watch::Receiver<Option<Outcome>>;

/// A read on its way.
#[derive(Debug)]
struct Flight {
    id: u64,
    tracker: String,
    done: Waiting,
}

#[derive(Debug, Default)]
struct State {
    /// Moves when lists are dropped, so a read begun before that is not kept.
    generation: u64,
    next_flight: u64,
    kept: HashMap<Key, Kept>,
    flights: HashMap<Key, Flight>,
}

#[derive(Debug, Default)]
pub(crate) struct CandidateCache {
    state: Mutex<State>,
    /// Held over a change of `state` and the database together, so the two agree.
    saving: tokio::sync::Mutex<()>,
}

impl CandidateCache {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn kept(&self, key: Key, tracker: &str) -> Option<Kept> {
        let state = self.state();
        state
            .kept
            .get(&key)
            .filter(|kept| kept.tracker == tracker)
            .cloned()
    }

    /// The next read asks the tracker; what is kept stays for when that fails.
    fn expire(&self, key: Key) {
        if let Some(kept) = self.state().kept.get_mut(&key) {
            kept.read_at = None;
        }
    }

    /// Whether the kept list, whatever its tracker, has an entry `has` accepts. `None` when none is kept.
    fn kept_has<T: DeserializeOwned>(&self, key: Key, has: impl Fn(&T) -> bool) -> Option<bool> {
        let list = self.state().kept.get(&key)?.list.clone();
        let list: Vec<T> = serde_json::from_value(list).ok()?;
        Some(list.iter().any(has))
    }

    #[cfg(test)]
    pub(crate) fn is_fresh(&self, key: Key, now: UnixMillis) -> bool {
        self.state()
            .kept
            .get(&key)
            .is_some_and(|kept| kept.is_fresh(key.1, now))
    }
}

fn decode<T: DeserializeOwned>(list: Value) -> RpcResult<Vec<T>> {
    serde_json::from_value(list).map_err(|err| ApiError::Internal(err.to_string()).into())
}

impl Service {
    /// A list a picker offers; `refresh` asks the tracker whatever is kept, and fails when it does.
    pub(crate) async fn issue_candidates<T: DeserializeOwned>(
        &self,
        repository_id: RepositoryId,
        list: CandidateList,
        refresh: bool,
    ) -> RpcResult<Vec<T>> {
        let key = (repository_id, list);
        for _ in 0..RESTARTS {
            let Some(repository) = self
                .store
                .get_repository(repository_id)
                .await
                .map_err(store_error)?
            else {
                return Err(ApiError::NotFound(format!("repository {repository_id}")).into());
            };
            let tracker = self
                .issues
                .identity(&repository)
                .await
                .map_err(issue_error)?;
            if list == CandidateList::Users {
                self.restore_people(repository_id).await;
            }
            let kept = if refresh {
                None
            } else {
                self.issue_candidates.kept(key, &tracker)
            };
            if let Some(kept) = &kept
                && kept.is_fresh(list, self.now())
            {
                return decode(kept.list.clone());
            }
            let mut reading = self.read_candidates(key, &tracker);
            if let Some(kept) = &kept
                && list == CandidateList::Users
            {
                return decode(kept.list.clone());
            }
            let outcome = match reading.wait_for(Option::is_some).await {
                Ok(outcome) => outcome.clone(),
                Err(_) => None,
            };
            match (outcome, kept) {
                (Some(Outcome::Read(list)), _) => return decode(list),
                (Some(Outcome::Outdated), _) => {}
                (Some(Outcome::Failed(_)) | None, Some(kept)) => return decode(kept.list),
                (Some(Outcome::Failed(err)), None) => return Err(err),
                (None, None) => {
                    return Err(ApiError::Internal("the read was given up".to_owned()).into());
                }
            }
        }
        Err(ApiError::Invalid("the issue tracker changed while it was read".to_owned()).into())
    }

    /// Read `key` from its tracker, or join the read of it on its way. It goes on when nobody waits.
    fn read_candidates(&self, key: Key, tracker: &str) -> Waiting {
        let (id, generation, done, waiting) = {
            let mut state = self.issue_candidates.state();
            if let Some(flight) = state.flights.get(&key)
                && flight.tracker == tracker
                // A closed one ended without an answer (it panicked).
                && flight.done.has_changed().is_ok()
            {
                return flight.done.clone();
            }
            let (done, waiting) = watch::channel(None);
            state.next_flight += 1;
            let id = state.next_flight;
            state.flights.insert(
                key,
                Flight {
                    id,
                    tracker: tracker.to_owned(),
                    done: waiting.clone(),
                },
            );
            (id, state.generation, done, waiting)
        };
        let (service, tracker) = (self.clone(), tracker.to_owned());
        tokio::spawn(async move {
            let (repository_id, list) = key;
            let read = match service.tracker_for(repository_id).await {
                Ok(adapter) => list.read(adapter.as_ref()).await.map_err(issue_error),
                Err(err) => Err(err),
            };
            let outcome = match read {
                Ok(list) => {
                    service
                        .keep_candidates(key, generation, tracker, list)
                        .await
                }
                Err(err) => {
                    tracing::debug!(repository = %repository_id, ?list, why = err.message(), "could not read what an issue picker offers");
                    if service.issue_candidates.state().generation == generation {
                        Outcome::Failed(err)
                    } else {
                        Outcome::Outdated
                    }
                }
            };
            {
                let mut state = service.issue_candidates.state();
                if state
                    .flights
                    .get(&key)
                    .is_some_and(|flight| flight.id == id)
                {
                    state.flights.remove(&key);
                }
            }
            done.send_replace(Some(outcome));
        });
        waiting
    }

    /// Keep what a read begun in `generation` answered, unless lists were dropped since.
    async fn keep_candidates(
        &self,
        key: Key,
        generation: u64,
        tracker: String,
        list: Value,
    ) -> Outcome {
        // The settings may have moved between telling the tracker and asking it.
        let now_is = match self.store.get_repository(key.0).await {
            Ok(Some(repository)) => self.issues.identity(&repository).await.ok(),
            _ => None,
        };
        if now_is.as_deref() != Some(tracker.as_str()) {
            return Outcome::Outdated;
        }
        let read_at = self.now();
        let _saving = self.issue_candidates.saving.lock().await;
        {
            let mut state = self.issue_candidates.state();
            if state.generation != generation {
                return Outcome::Outdated;
            }
            state.kept.insert(
                key,
                Kept {
                    tracker: tracker.clone(),
                    read_at: Some(read_at),
                    list: list.clone(),
                },
            );
        }
        if key.1 == CandidateList::Users
            && let Ok(people) = serde_json::from_value::<Vec<IssueUser>>(list.clone())
        {
            let listing = IssuePeople {
                tracker,
                people,
                read_at,
            };
            if let Err(err) = self.store.keep_issue_people(key.0, &listing).await {
                tracing::warn!(%err, repository = %key.0, "could not save the people issues can be assigned to");
            }
        }
        Outcome::Read(list)
    }

    /// Take the people an earlier otd kept from the database, when none are in memory.
    async fn restore_people(&self, repository_id: RepositoryId) {
        let key = (repository_id, CandidateList::Users);
        let cache = &self.issue_candidates;
        if cache.state().kept.contains_key(&key) {
            return;
        }
        let _saving = cache.saving.lock().await;
        let saved = match self.store.issue_people(repository_id).await {
            Ok(saved) => saved,
            Err(err) => {
                tracing::warn!(%err, repository = %repository_id, "could not read the saved people");
                None
            }
        };
        if let Some(saved) = saved
            && let Ok(list) = serde_json::to_value(&saved.people)
        {
            cache.state().kept.entry(key).or_insert(Kept {
                tracker: saved.tracker,
                read_at: Some(saved.read_at),
                list,
            });
        }
    }

    /// Forget what is kept for `repository_id`, or for every repository.
    pub(crate) async fn forget_issue_candidates(&self, repository_id: Option<RepositoryId>) {
        let cache = &self.issue_candidates;
        let _saving = cache.saving.lock().await;
        {
            let mut state = cache.state();
            state.generation += 1;
            state
                .kept
                .retain(|(repository, _), _| repository_id.is_some_and(|id| id != *repository));
            // Nobody new joins a read of the old tracker.
            state.flights.clear();
        }
        if let Err(err) = self.store.forget_issue_people(repository_id).await {
            tracing::warn!(%err, "could not delete the saved people of an issue tracker");
        }
    }

    /// An issue was given labels: one the kept list lacks may be new on the tracker.
    pub(crate) fn labels_used(&self, repository_id: RepositoryId, names: &[String]) {
        let key = (repository_id, CandidateList::Labels);
        let unknown = |name: &String| {
            self.issue_candidates
                .kept_has(key, |label: &IssueLabel| label.name == *name)
                == Some(false)
        };
        if names.iter().any(unknown) {
            self.issue_candidates.expire(key);
        }
    }

    /// The same for the people an issue was assigned to, named by id or login.
    pub(crate) fn people_used(&self, repository_id: RepositoryId, names: &[String]) {
        let key = (repository_id, CandidateList::Users);
        let unknown = |name: &String| {
            name != "@me"
                && self.issue_candidates.kept_has(key, |user: &IssueUser| {
                    user.id == *name || user.login == *name
                }) == Some(false)
        };
        if names.iter().any(unknown) {
            self.issue_candidates.expire(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use ot_agents::secrets::{MemorySecretStore, SecretStore};
    use ot_api::OtApiServer as _;
    use ot_api::domain::{IssueTrackerKind, NewIssue, NewRepository, SettingKey, SettingsScope};
    use ot_issues::FakeTracker;
    use serde_json::json;

    use super::*;
    use crate::{Config, ManualClock};

    struct Rig {
        dir: tempfile::TempDir,
        clock: Arc<ManualClock>,
        fake: Arc<FakeTracker>,
        service: Service,
        repo: RepositoryId,
    }

    fn script(dir: &Path) -> PathBuf {
        dir.join("fake.json")
    }

    async fn open(
        dir: &Path,
        clock: &Arc<ManualClock>,
        fake: &Arc<FakeTracker>,
    ) -> anyhow::Result<Service> {
        let config = Config {
            model_dir: dir.join("no-model"),
            secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
            forge: crate::ForgeChoice::Fake(None),
            clock: Arc::clone(clock) as Arc<dyn crate::Clock>,
            ..Config::default()
        };
        Ok(Service::open(&dir.join("otd.db"), config)
            .await?
            .with_fake_tracker(Arc::clone(fake)))
    }

    impl Rig {
        async fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let clock = Arc::new(ManualClock::new(UnixMillis(1_000)));
            let fake = Arc::new(
                FakeTracker::new(IssueTrackerKind::GitHub)
                    .with_pull_request_script(script(dir.path())),
            );
            let service = open(dir.path(), &clock, &fake).await?;
            let repo = service
                .store
                .register_repository(NewRepository {
                    name: "app".to_owned(),
                    ..NewRepository::default()
                })
                .await?
                .id;
            Ok(Self {
                dir,
                clock,
                fake,
                service,
                repo,
            })
        }

        /// How the fake lists its people from now on.
        fn script(&self, script: &Value) -> anyhow::Result<()> {
            Ok(std::fs::write(
                self::script(self.dir.path()),
                script.to_string(),
            )?)
        }

        async fn people(&self, refresh: bool) -> Result<Vec<String>, String> {
            self.service
                .issues_assignable_users(self.repo, Some(refresh))
                .await
                .map(|users| users.into_iter().map(|user| user.login).collect())
                .map_err(|err| err.message().to_owned())
        }

        /// Wait for the read behind a stale answer to end.
        async fn settle(&self) -> anyhow::Result<()> {
            for _ in 0..500 {
                if self.service.issue_candidates.state().flights.is_empty() {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            anyhow::bail!("a read never ended")
        }

        fn pass(&self, ms: i64) -> anyhow::Result<()> {
            self.clock
                .advance(Duration::from_millis(u64::try_from(ms)?));
            Ok(())
        }
    }

    const SEEDED: [&str; 3] = ["alice", "bob", "carol"];
    const WITH_DORA: [&str; 4] = ["alice", "bob", "carol", "dora"];

    #[tokio::test]
    async fn people_are_read_once_a_day_and_a_stale_list_is_answered_at_once() -> anyhow::Result<()>
    {
        let rig = Rig::new().await?;
        assert_eq!(
            rig.people(false).await.as_deref(),
            Ok(&SEEDED.map(str::to_owned)[..])
        );
        rig.script(&json!({ "people": ["dora"] }))?;
        rig.pass(PEOPLE_TTL_MS - 1)?;
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        assert_eq!(rig.fake.people_read(), 1, "no request within the day");

        rig.pass(1)?;
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3), "at once");
        rig.settle().await?;
        assert_eq!(rig.fake.people_read(), 2, "and read again behind it");
        assert_eq!(
            rig.people(false).await.as_deref(),
            Ok(&WITH_DORA.map(str::to_owned)[..])
        );
        assert_eq!(rig.fake.people_read(), 2);

        rig.script(&json!({}))?;
        assert_eq!(rig.people(true).await.map(|p| p.len()), Ok(3), "asked for");
        assert_eq!(rig.fake.people_read(), 3);
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_read_is_not_kept_and_leaves_the_last_people() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        rig.script(&json!({ "peopleOutage": "Query too complex" }))?;
        assert_eq!(
            rig.people(false).await,
            Err("invalid input: Query too complex".to_owned())
        );
        assert_eq!(
            rig.people(false).await,
            Err("invalid input: Query too complex".to_owned())
        );
        assert_eq!(rig.fake.people_read(), 2, "a failure is not kept");

        rig.script(&json!({}))?;
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        rig.script(&json!({ "peopleOutage": "Query too complex" }))?;
        assert!(rig.people(true).await.is_err(), "who asked is told");
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        rig.pass(PEOPLE_TTL_MS)?;
        for _ in 0..2 {
            assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
            rig.settle().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn reads_at_once_share_one_request() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        rig.script(&json!({ "peopleDelayMs": 300 }))?;
        let (a, b, c) = tokio::join!(rig.people(false), rig.people(true), rig.people(false));
        assert!(a.is_ok() && a == b && b == c, "{a:?} {b:?} {c:?}");
        assert_eq!(rig.fake.people_read(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn people_outlive_a_restart_but_not_a_new_login_or_tracker() -> anyhow::Result<()> {
        let mut rig = Rig::new().await?;
        rig.people(false).await.map_err(anyhow::Error::msg)?;
        rig.service = open(rig.dir.path(), &rig.clock, &rig.fake).await?;
        rig.script(&json!({ "peopleOutage": "down" }))?;
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        assert_eq!(rig.fake.people_read(), 1);

        rig.service
            .settings_set(
                SettingsScope::Global,
                SettingKey::IssuesLinearTeam,
                json!("ENG"),
            )
            .await?;
        assert!(rig.people(false).await.is_err(), "another team's");

        rig.script(&json!({}))?;
        rig.people(false).await.map_err(anyhow::Error::msg)?;
        rig.service
            .issues_set_credential(ot_api::IssueCredentialUpdate {
                kind: IssueTrackerKind::Linear,
                site: None,
                repository_id: None,
                username: None,
                secret: "lin_api_key".to_owned(),
            })
            .await?;
        rig.script(&json!({ "peopleOutage": "down" }))?;
        assert!(rig.people(false).await.is_err(), "another login's");
        rig.service = open(rig.dir.path(), &rig.clock, &rig.fake).await?;
        assert!(rig.people(false).await.is_err(), "nor after a restart");
        Ok(())
    }

    #[tokio::test]
    async fn a_list_of_another_tracker_is_never_answered() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        rig.service
            .store
            .keep_issue_people(
                rig.repo,
                &IssuePeople {
                    tracker: "linear OPS".to_owned(),
                    people: vec![IssueUser::named("mallory")],
                    read_at: rig.service.now(),
                },
            )
            .await?;
        rig.script(&json!({ "peopleOutage": "down" }))?;
        assert_eq!(
            rig.people(false).await,
            Err("invalid input: down".to_owned())
        );
        rig.script(&json!({}))?;
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        Ok(())
    }

    #[tokio::test]
    async fn a_read_begun_before_a_new_login_is_thrown_away() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        rig.script(&json!({ "peopleDelayMs": 400, "people": ["mallory"] }))?;
        let (people, ()) = tokio::join!(rig.people(false), async {
            while rig.fake.people_read() == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // The read holds what the old login sees by now.
            tokio::time::sleep(Duration::from_millis(50)).await;
            std::fs::write(script(rig.dir.path()), "{}").ok();
            rig.service.forget_issue_candidates(None).await;
        });
        assert_eq!(people.as_deref(), Ok(&SEEDED.map(str::to_owned)[..]));
        assert_eq!(rig.fake.people_read(), 2);
        assert_eq!(rig.people(false).await.map(|p| p.len()), Ok(3));
        Ok(())
    }

    #[tokio::test]
    async fn labels_are_kept_five_minutes_and_expire_on_an_unknown_one() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        let key = (rig.repo, CandidateList::Labels);
        let fresh = || {
            rig.service
                .issue_candidates
                .is_fresh(key, rig.service.now())
        };
        rig.fake.seed(NewIssue {
            title: "Crash".to_owned(),
            ..NewIssue::default()
        });
        rig.service.issues_labels(rig.repo, None).await?;
        rig.pass(CANDIDATE_TTL_MS - 1)?;
        assert!(fresh());
        rig.pass(1)?;
        assert!(!fresh());
        rig.service.issues_labels(rig.repo, None).await?;
        assert!(fresh(), "read again");

        let set = async |label: &str| {
            rig.service
                .issues_set_labels(rig.repo, "1", &[label.to_owned()])
                .await
                .ok();
        };
        set("bug").await;
        assert!(fresh());
        set("brand-new").await;
        assert!(!fresh());
        Ok(())
    }

    #[tokio::test]
    async fn assigning_someone_unknown_reads_the_people_again() -> anyhow::Result<()> {
        let rig = Rig::new().await?;
        rig.people(false).await.map_err(anyhow::Error::msg)?;
        let fresh = || {
            rig.service
                .issue_candidates
                .is_fresh((rig.repo, CandidateList::Users), rig.service.now())
        };
        rig.service
            .people_used(rig.repo, &["@me".to_owned(), "alice".to_owned()]);
        assert!(fresh());
        rig.service.people_used(rig.repo, &["dora".to_owned()]);
        assert!(!fresh());
        Ok(())
    }
}
