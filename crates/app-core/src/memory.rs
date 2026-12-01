//! An in-memory daemon: realistic fake data for every screen, a simulated plan run that streams
//! output, and switches to make it unreachable. It implements [`AppClient`], so it is the demo
//! source for the UIs and the benchmark, and the fake the headless tests run the app against.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use ot_client::domain::{
    Chat, ChatId, ChatListItem, ChatTurn, ChatTurnId, Checkout, Device, DeviceId,
    DriverCapabilities, Note, NoteId, OutputChunk, Plan, PlanId, PlanListItem, PlanRun, RunId,
    RunStatus, SearchHit, SearchMode, SearchResults, SearchSource, Task, TaskId, TurnEdit,
    UnixMillis, WorkStatus,
};
use ot_client::{
    ChatSent, ChatTurnsPage, Cursor, Page, PhoneAccess, PhoneAccessUpdate, PlanPage,
    TaskStatusChanged, TurnSettings, plan_page_limit,
};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::client::{
    AppClient, ChatListStream, ChatStream, ClientFailure, Connector, FailureKind, Fallible,
    StatusStream,
};

mod chat;

/// The simulated run of the demo's benchmark plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Demo {
    /// Tasks in the benchmark plan.
    pub tasks: usize,
    /// Log lines per second while a task runs.
    pub lines_per_second: u32,
    pub task_duration: Duration,
    /// Start the benchmark plan's run as soon as the demo daemon exists.
    pub autostart: bool,
    /// Open the benchmark plan's live run screen at startup, instead of the plans list.
    pub start_on_run: bool,
}

impl Default for Demo {
    fn default() -> Self {
        Self {
            tasks: 7,
            lines_per_second: 200,
            task_duration: Duration::from_secs(3),
            autostart: false,
            start_on_run: false,
        }
    }
}

#[derive(Debug)]
struct State {
    plans: Vec<Plan>,
    tasks: Vec<Task>,
    runs: Vec<PlanRun>,
    output: Vec<OutputChunk>,
    notes: Vec<Note>,
    events: Vec<TaskStatusChanged>,
    /// Events up to this id were dropped: a cursor below it is too old.
    compacted_through: i64,
    next_event: i64,
    next_output: i64,
    watchers: Vec<mpsc::UnboundedSender<TaskStatusChanged>>,
    subscriptions: Vec<Option<i64>>,
    lexical_reason: Option<String>,
    /// Plans whose task list fails, with the message, as a row the daemon cannot decode would.
    refused_task_lists: Vec<(PlanId, String)>,
    devices: Vec<Device>,
    /// Phone access, as the daemon would report it; pairing works only while it is listening.
    phone: PhoneAccess,
    /// Why the next change to phone access is refused, when it is (a phone, or `--tcp`).
    phone_refusal: Option<String>,
    pairing_codes: u32,
    chat: chat::ChatState,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    reachable: AtomicBool,
    /// `plan.page` calls answered, for tests that count round trips.
    plan_pages: AtomicUsize,
    /// How long the simulated chat turn waits between steps, in milliseconds.
    chat_step_ms: AtomicU64,
    demo: Demo,
}

/// See the module docs. Cloning shares the same daemon.
#[derive(Clone, Debug)]
pub struct MemoryDaemon {
    inner: Arc<Inner>,
}

fn id(n: u128) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_7000_8000_0000_0000_0000 + n)
}

/// Older plans behind the seeds, so the demo's list runs to several pages (`plan.page` serves 100
/// at a time) and paging can be tried by hand: 350 plans in all.
const ARCHIVE_PLANS: usize = 344;

const ARCHIVE_TOPICS: &[&str] = &[
    "Dependency bumps",
    "Flaky test sweep",
    "Docs touch-ups",
    "Clippy lint pass",
    "Log noise cleanup",
    "Schema tidy-up",
];

const BENCH_TITLES: &[&str] = &[
    "Spike: vertical backend slice on SQLite",
    "Spike: search on FTS5 + sqlite-vec",
    "Spike: the live plan-run screen",
    "Spike: typed agent CLI driver",
    "Spike review: go/no-go",
    "Core loop in the daemon",
    "ot-mcp in Rust with tool parity",
];

/// The first demo plan's description uses every Markdown construct the apps render, so both UIs
/// can be checked against it (ADR-23).
const SCREENS_DESCRIPTION: &str = r#"The plans list, plan detail, live run view, search and settings, **shared by both UIs**.

## Goal

Every screen is a typed `app-core` model first; the two view layers *render it and decide
nothing*. See [ADR-22](https://github.com/OpenThrottle/apex/blob/main/docs/decisions/0022-swiftui-and-dioxus-both-kept.md)
and https://dioxuslabs.com for the cross-platform side. ~~One framework~~ Two frameworks.

### Checklist

- [x] Shared screen models in `app-core`
- [ ] SwiftUI screens
- [ ] Dioxus screens
  - plain nested item
  - another, with a [link](https://example.com)

1. Load the plan
2. Render the tree
3. Ship

> Views never re-derive anything.
> They render the view they are given.

| Screen | SwiftUI | Dioxus |
| :--- | :-: | --: |
| Plans | done | done |
| Detail | **in progress** | `pending` |

```rust
fn view(&self) -> PlanDetailView {
    // flatten the state; decide nothing in the view
}
```

---

Raw HTML such as <b>this</b> stays literal, and an image becomes a link:
![the app icon](https://example.com/icon.png)
Line one ends with a hard break  
and line two follows it."#;

struct SeedPlan {
    title: &'static str,
    description: &'static str,
    status: WorkStatus,
    category: &'static str,
    tasks: &'static [(&'static str, WorkStatus)],
    /// Status, settled reason, pull request.
    runs: &'static [(RunStatus, Option<&'static str>, Option<i64>)],
}

const SEEDS: &[SeedPlan] = &[
    SeedPlan {
        title: "App screens on macOS and iOS",
        description: SCREENS_DESCRIPTION,
        status: WorkStatus::InProgress,
        category: "feature",
        tasks: &[
            ("Shared screen models in app-core", WorkStatus::Completed),
            ("SwiftUI screens", WorkStatus::InProgress),
            ("Dioxus screens", WorkStatus::Pending),
            ("Offline cache on the phone", WorkStatus::Pending),
        ],
        runs: &[(
            RunStatus::Failed,
            Some("clippy failed on crates/app-core"),
            None,
        )],
    },
    SeedPlan {
        title: "Search quality pass",
        description: "Tune the fusion of full-text and vector rankings and the snippet length.",
        status: WorkStatus::Completed,
        category: "improvement",
        tasks: &[
            ("Measure recall on the v1 corpus", WorkStatus::Completed),
            ("Cut snippets at sentence boundaries", WorkStatus::Completed),
        ],
        runs: &[(RunStatus::Completed, None, Some(42))],
    },
    SeedPlan {
        title: "Import v1 data",
        description: "Bring plans, tasks and notes over from the v1 Postgres database.",
        status: WorkStatus::Blocked,
        category: "migration",
        tasks: &[
            ("Map v1 enums to the new statuses", WorkStatus::Completed),
            ("Import plan output in batches", WorkStatus::Blocked),
            ("Verify row counts", WorkStatus::Pending),
        ],
        runs: &[
            (RunStatus::Cancelled, None, None),
            (
                RunStatus::Stale,
                Some("the runner stopped heartbeating"),
                None,
            ),
        ],
    },
    SeedPlan {
        title: "Phone pairing",
        description: "Pair a phone with the daemon over TCP and TLS, with a one-time code.",
        status: WorkStatus::Backlog,
        category: "feature",
        tasks: &[
            ("Pairing code and certificate pinning", WorkStatus::Backlog),
            ("Paired devices screen", WorkStatus::Backlog),
        ],
        runs: &[],
    },
    SeedPlan {
        title: "Refresh the docs",
        description: "Rewrite the getting-started guide for the Rust daemon.",
        status: WorkStatus::Canceled,
        category: "docs",
        tasks: &[("Getting started", WorkStatus::Canceled)],
        runs: &[],
    },
];

impl MemoryDaemon {
    /// A daemon with nothing in it.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    plans: Vec::new(),
                    tasks: Vec::new(),
                    runs: Vec::new(),
                    output: Vec::new(),
                    notes: Vec::new(),
                    events: Vec::new(),
                    compacted_through: 0,
                    next_event: 1,
                    next_output: 1,
                    watchers: Vec::new(),
                    subscriptions: Vec::new(),
                    lexical_reason: None,
                    refused_task_lists: Vec::new(),
                    devices: Vec::new(),
                    phone: PhoneAccess {
                        enabled: true,
                        bind: "0.0.0.0:7420".to_owned(),
                        listening: Some("0.0.0.0:7420".to_owned()),
                        addresses: vec!["192.168.1.20:7420".to_owned()],
                        fingerprint: Some("ab".repeat(32)),
                        ..PhoneAccess::default()
                    },
                    phone_refusal: None,
                    pairing_codes: 0,
                    chat: chat::ChatState::default(),
                }),
                reachable: AtomicBool::new(true),
                plan_pages: AtomicUsize::new(0),
                chat_step_ms: AtomicU64::new(40),
                demo: Demo::default(),
            }),
        }
    }

    /// A daemon with a benchmark plan and a handful of other plans, runs and notes. Must be
    /// called on a tokio runtime when `demo.autostart` is set.
    #[must_use]
    pub fn new(demo: Demo) -> Self {
        let mut daemon = Self::empty();
        if let Some(inner) = Arc::get_mut(&mut daemon.inner) {
            inner.demo = demo.clone();
        }
        daemon.seed(&demo);
        daemon.seed_chats();
        if demo.autostart {
            daemon.start_simulated_run(daemon.bench_plan_id());
        }
        daemon
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn reach(&self) -> Fallible<()> {
        if self.inner.reachable.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ClientFailure::unreachable("the daemon is not reachable"))
        }
    }

    /// The plan the demo's simulated run belongs to.
    #[must_use]
    pub fn bench_plan_id(&self) -> PlanId {
        PlanId::from(id(1))
    }

    fn seed(&self, demo: &Demo) {
        let now = UnixMillis::now().0;
        let hour = 3_600_000;
        let mut state = self.state();
        let mut n = 100_u128;
        let mut add = |state: &mut State,
                       plan_id: PlanId,
                       title: &str,
                       description: &str,
                       status: WorkStatus,
                       category: &str,
                       age: i64,
                       tasks: &[(&str, WorkStatus)],
                       runs: &[(RunStatus, Option<&str>, Option<i64>)]| {
            let created = now - age * hour;
            state.plans.push(Plan {
                id: plan_id,
                title: title.to_owned(),
                description: Some(description.to_owned()),
                status,
                author: "matt".to_owned(),
                category: category.to_owned(),
                summary: None,
                created_at: UnixMillis(created),
                updated_at: UnixMillis(created + hour),
                completed_at: (status == WorkStatus::Completed)
                    .then_some(UnixMillis(created + hour)),
                assignee: Some("matt".to_owned()),
                run_config: None,
                job_run_hooks: None,
                repository_id: None,
            });
            for (order, (task_title, task_status)) in tasks.iter().enumerate() {
                n += 1;
                state.tasks.push(Task {
                    id: TaskId::from(id(n)),
                    plan_id,
                    title: (*task_title).to_owned(),
                    description: Some(format!(
                        "**{task_title}**. Done when `cargo xtask ci` passes.\n\n- [ ] Code\n- [ ] Tests"
                    )),
                    category: Some(category.to_owned()),
                    status: *task_status,
                    summary: None,
                    sort_order: (order as i64 + 1) * 1000,
                    created_at: UnixMillis(created),
                    updated_at: UnixMillis(created),
                    completed_at: None,
                    assignee: None,
                    requirements: vec!["cargo xtask ci passes".into()],
                    wave: Some(order as i64 / 2 + 1),
                    parent_task_id: None,
                    skill_slug: None,
                });
            }
            for (index, (status, reason, pr)) in runs.iter().enumerate() {
                n += 1;
                let started = created + (index as i64 + 1) * hour;
                state.runs.push(PlanRun {
                    id: RunId::from(id(n)),
                    plan_id,
                    driver: "claude".to_owned(),
                    model: Some("opus".to_owned()),
                    branch: Some(format!("ot/{}", title.to_lowercase().replace(' ', "-"))),
                    checkout: None,
                    checkout_id: None,
                    status: *status,
                    attempts: 1,
                    cancel_requested_at: None,
                    last_heartbeat_at: None,
                    created_at: UnixMillis(started),
                    updated_at: UnixMillis(started + hour / 2),
                    settled_at: status
                        .is_settled()
                        .then_some(UnixMillis(started + hour / 2)),
                    head_sha: None,
                    pr_number: *pr,
                    settled_reason: reason.map(str::to_owned),
                    job_id: None,
                });
            }
        };
        let bench_tasks: Vec<(&str, WorkStatus)> = (0..demo.tasks)
            .map(|k| (BENCH_TITLES[k % BENCH_TITLES.len()], WorkStatus::Pending))
            .collect();
        add(
            &mut state,
            self.bench_plan_id(),
            "Rust-native rebuild: spikes",
            "The spikes that decide the backend, search, agent driver and UI shape.",
            WorkStatus::Pending,
            "spike",
            1,
            &bench_tasks,
            &[],
        );
        for (index, seed) in SEEDS.iter().enumerate() {
            add(
                &mut state,
                PlanId::from(id(2 + index as u128)),
                seed.title,
                seed.description,
                seed.status,
                seed.category,
                3 + 10 * index as i64,
                seed.tasks,
                seed.runs,
            );
        }
        for k in 0..ARCHIVE_PLANS {
            let status = match k % 4 {
                0 | 1 => WorkStatus::Completed,
                2 => WorkStatus::Canceled,
                _ => WorkStatus::Skipped,
            };
            let title = format!(
                "{} #{}",
                ARCHIVE_TOPICS[k % ARCHIVE_TOPICS.len()],
                ARCHIVE_PLANS - k
            );
            add(
                &mut state,
                PlanId::from(id(1_000_000 + k as u128)),
                &title,
                "Routine upkeep, kept for the record.",
                status,
                "chore",
                48 + 6 * k as i64,
                &[("Do it", status)],
                &[],
            );
        }
        state.plans.sort_by_key(|p| std::cmp::Reverse(p.created_at));
        for (index, text) in [
            "Pairing: pin the daemon certificate on first connect, ask again if it changes.",
            "The embedding model loads lazily; search is keyword-only until it has.",
            "Run output is per plan, not per run: the run screen shows the plan's stream.",
        ]
        .into_iter()
        .enumerate()
        {
            state.notes.push(Note {
                id: NoteId::from(id(900 + index as u128)),
                content: text.to_owned(),
                author: Some("matt".to_owned()),
                tags: vec!["design".to_owned()],
                created_at: UnixMillis(now - (index as i64 + 1) * hour),
                updated_at: UnixMillis(now - (index as i64 + 1) * hour),
            });
        }
    }

    // ----- switches for demos and tests -----

    /// Make every call fail as unreachable (or work again), and end live event streams when
    /// turning it off.
    pub fn set_reachable(&self, reachable: bool) {
        self.inner.reachable.store(reachable, Ordering::SeqCst);
        if !reachable {
            self.state().watchers.clear();
            self.drop_chat_watchers();
        }
    }

    /// How long the simulated chat turn waits between its steps (40 ms by default).
    pub fn set_chat_step(&self, step: Duration) {
        self.inner.chat_step_ms.store(
            u64::try_from(step.as_millis()).unwrap_or(u64::MAX),
            Ordering::SeqCst,
        );
    }

    /// Pair a phone as the real flow ends: the device appears in the list.
    pub fn add_device(&self, name: &str) -> DeviceId {
        let id = DeviceId::new_v7();
        self.state().devices.push(Device {
            id,
            name: name.to_owned(),
            created_at: UnixMillis::now(),
            last_seen_at: None,
        });
        id
    }

    /// Switch pairing on or off, as `--tcp` does on the real daemon.
    pub fn set_pairing_on(&self, on: bool) {
        let mut state = self.state();
        apply_phone_access(
            &mut state.phone,
            &PhoneAccessUpdate {
                enabled: Some(on),
                ..PhoneAccessUpdate::default()
            },
        );
    }

    /// Refuse every change to phone access for `reason` (a phone asking, or `--tcp` deciding the
    /// run), as the daemon would; `None` allows changes again.
    pub fn refuse_phone_access_changes(&self, reason: Option<String>) {
        self.state().phone_refusal = reason;
    }

    /// Phone access as the daemon reports it now.
    #[must_use]
    pub fn phone_access_now(&self) -> PhoneAccess {
        self.state().phone.clone()
    }

    /// Fail `task.listByPlan` for `plan_id` with `message`, as the daemon does when one of the
    /// plan's rows will not decode.
    pub fn refuse_task_list(&self, plan_id: PlanId, message: &str) {
        self.state()
            .refused_task_lists
            .push((plan_id, message.to_owned()));
    }

    /// Answer searches full-text only, for `reason`; `None` for hybrid.
    pub fn set_lexical(&self, reason: Option<String>) {
        self.state().lexical_reason = reason;
    }

    /// Forget every event so far: a subscriber resuming from before now gets `CursorTooOld`.
    pub fn compact_events(&self) {
        let mut state = self.state();
        state.compacted_through = state.next_event - 1;
        state.events.clear();
    }

    /// The `since` of every subscription made so far.
    #[must_use]
    pub fn subscriptions(&self) -> Vec<Option<i64>> {
        self.state().subscriptions.clone()
    }

    /// How many `plan.page` calls this daemon has answered.
    #[must_use]
    pub fn plan_page_calls(&self) -> usize {
        self.inner.plan_pages.load(Ordering::SeqCst)
    }

    pub fn insert_plan(&self, plan: Plan, tasks: Vec<Task>) {
        let mut state = self.state();
        state.plans.push(plan);
        state.tasks.extend(tasks);
        state.plans.sort_by_key(|p| std::cmp::Reverse(p.created_at));
    }

    pub fn add_run(&self, run: PlanRun) {
        self.state().runs.insert(0, run);
    }

    /// Move a task to `status` and publish the change.
    pub fn set_task_status(&self, task_id: TaskId, status: WorkStatus) {
        let mut state = self.state();
        Self::move_task(&mut state, task_id, status);
    }

    fn move_task(state: &mut State, task_id: TaskId, status: WorkStatus) {
        let Some(task) = state.tasks.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        task.status = status;
        let event = TaskStatusChanged {
            event_id: state.next_event,
            task_id,
            plan_id: task.plan_id,
            status,
            at: UnixMillis::now(),
        };
        state.next_event += 1;
        state.events.push(event.clone());
        state.watchers.retain(|w| w.send(event.clone()).is_ok());
    }

    /// Append one chunk of output to a plan.
    pub fn append_output(&self, plan_id: PlanId, task_id: Option<TaskId>, content: &str) {
        let mut state = self.state();
        Self::push_output(&mut state, plan_id, task_id, content);
    }

    fn push_output(state: &mut State, plan_id: PlanId, task_id: Option<TaskId>, content: &str) {
        let chunk = OutputChunk {
            id: state.next_output,
            plan_id,
            task_id,
            iteration: None,
            content: content.to_owned(),
            created_at: UnixMillis::now(),
        };
        state.next_output += 1;
        state.output.push(chunk);
    }

    /// End a run, as the executor would.
    pub fn settle_run(&self, run_id: RunId, status: RunStatus, reason: Option<&str>) {
        let mut state = self.state();
        Self::settle(&mut state, run_id, status, reason);
    }

    fn settle(state: &mut State, run_id: RunId, status: RunStatus, reason: Option<&str>) {
        let now = UnixMillis::now();
        if let Some(run) = state.runs.iter_mut().find(|r| r.id == run_id)
            && !run.status.is_settled()
        {
            run.status = status;
            run.settled_at = Some(now);
            run.updated_at = now;
            run.settled_reason = reason.map(str::to_owned);
            let plan_id = run.plan_id;
            if let Some(plan) = state.plans.iter_mut().find(|p| p.id == plan_id) {
                plan.status = match status {
                    RunStatus::Completed => WorkStatus::Completed,
                    _ => WorkStatus::Blocked,
                };
                plan.updated_at = now;
            }
        }
    }

    // ----- the simulated run -----

    fn start_simulated_run(&self, plan_id: PlanId) -> Option<PlanRun> {
        let now = UnixMillis::now();
        let (run, tasks) = {
            let mut state = self.state();
            let plan = state.plans.iter_mut().find(|p| p.id == plan_id)?;
            plan.status = WorkStatus::InProgress;
            let title = plan.title.to_lowercase().replace(' ', "-");
            let run = PlanRun {
                id: RunId::new_v7(),
                plan_id,
                driver: "stub".to_owned(),
                model: Some("demo".to_owned()),
                branch: Some(format!("ot/{title}")),
                checkout: None,
                checkout_id: None,
                status: RunStatus::InProgress,
                attempts: 1,
                cancel_requested_at: None,
                last_heartbeat_at: Some(now),
                created_at: now,
                updated_at: now,
                settled_at: None,
                head_sha: None,
                pr_number: None,
                settled_reason: None,
                job_id: None,
            };
            state.runs.insert(0, run.clone());
            let mut tasks: Vec<Task> = state
                .tasks
                .iter()
                .filter(|t| t.plan_id == plan_id)
                .cloned()
                .collect();
            tasks.sort_by_key(|t| t.sort_order);
            (run, tasks)
        };
        let daemon = self.clone();
        let handle = run.clone();
        tokio::spawn(async move { daemon.simulate(handle, tasks).await });
        Some(run)
    }

    async fn simulate(self, run: PlanRun, tasks: Vec<Task>) {
        let demo = self.inner.demo.clone();
        let per_batch = (demo.lines_per_second / 50).max(1);
        let batches = (demo.task_duration.as_millis() / 20).max(1);
        let mut line = 0_u64;
        for task in tasks.into_iter().filter(|t| !t.status.is_resolved()) {
            self.set_task_status(task.id, WorkStatus::InProgress);
            for _ in 0..batches {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let mut state = self.state();
                let cancelled = state
                    .runs
                    .iter()
                    .find(|r| r.id == run.id)
                    .is_some_and(|r| r.cancel_requested_at.is_some());
                if cancelled {
                    Self::move_task(&mut state, task.id, WorkStatus::Pending);
                    Self::settle(&mut state, run.id, RunStatus::Cancelled, None);
                    return;
                }
                for _ in 0..per_batch {
                    line += 1;
                    Self::push_output(&mut state, run.plan_id, Some(task.id), &demo_line(line));
                }
            }
            self.set_task_status(task.id, WorkStatus::Completed);
        }
        self.settle_run(run.id, RunStatus::Completed, None);
    }
}

fn demo_line(n: u64) -> String {
    const TOOLS: &[&str] = &["Read", "Edit", "Bash", "Grep", "Write"];
    let tool = TOOLS[usize::try_from(n % 5).unwrap_or(0)];
    format!(
        "{n:>6}  {tool:<5} crates/app-core/src/run_screen.rs — ok ({} ms)",
        n % 97
    )
}

/// The first 160 characters of a description, without its Markdown.
fn snippet(text: &str) -> String {
    ot_markdown::to_plain_text(&ot_markdown::parse(text))
        .replace('\n', " ")
        .chars()
        .take(160)
        .collect()
}

impl AppClient for MemoryDaemon {
    async fn ping(&self) -> Fallible<()> {
        self.reach()
    }

    async fn plan_page(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
        statuses: Option<Vec<WorkStatus>>,
    ) -> Fallible<PlanPage> {
        self.reach()?;
        self.inner.plan_pages.fetch_add(1, Ordering::SeqCst);
        let after = after
            .map(|cursor| cursor.decode::<PlanId>())
            .transpose()
            .map_err(|err| ClientFailure::new(FailureKind::Other, err.to_string()))?;
        let limit = plan_page_limit(limit) as usize;
        let state = self.state();
        let mut plans: Vec<&Plan> = state
            .plans
            .iter()
            .filter(|p| statuses.as_ref().is_none_or(|s| s.contains(&p.status)))
            .filter(|p| after.is_none_or(|key| (p.created_at, p.id) < key))
            .collect();
        plans.sort_by_key(|p| std::cmp::Reverse((p.created_at, p.id)));
        let next = (plans.len() > limit)
            .then(|| plans[limit - 1])
            .map(|p| Cursor::new(p.created_at, p.id));
        plans.truncate(limit);
        let items = plans
            .into_iter()
            .map(|plan| {
                let mut tasks: Vec<&Task> = state
                    .tasks
                    .iter()
                    .filter(|t| t.plan_id == plan.id)
                    .collect();
                tasks.sort_by_key(|t| (t.sort_order, t.created_at, t.id));
                PlanListItem {
                    plan: plan.clone(),
                    tasks: tasks.iter().map(|t| (t.id, t.status)).collect(),
                }
            })
            .collect();
        let mut counts: Vec<(WorkStatus, u32)> = Vec::new();
        for plan in &state.plans {
            match counts.iter_mut().find(|(s, _)| *s == plan.status) {
                Some((_, n)) => *n += 1,
                None => counts.push((plan.status, 1)),
            }
        }
        counts.sort_by_key(|(s, _)| s.as_str());
        Ok(PlanPage {
            page: Page { items, next },
            counts,
        })
    }

    async fn plan_get(&self, id: PlanId) -> Fallible<Option<Plan>> {
        self.reach()?;
        Ok(self.state().plans.iter().find(|p| p.id == id).cloned())
    }

    async fn task_list_by_plan(&self, plan_id: PlanId) -> Fallible<Vec<Task>> {
        self.reach()?;
        if let Some((_, message)) = self
            .state()
            .refused_task_lists
            .iter()
            .find(|(id, _)| *id == plan_id)
        {
            return Err(ClientFailure::new(FailureKind::Other, message.clone()));
        }
        let mut tasks: Vec<Task> = self
            .state()
            .tasks
            .iter()
            .filter(|t| t.plan_id == plan_id)
            .cloned()
            .collect();
        tasks.sort_by_key(|t| (t.sort_order, t.created_at));
        Ok(tasks)
    }

    async fn run_list(&self, plan_id: PlanId) -> Fallible<Vec<PlanRun>> {
        self.reach()?;
        let mut runs: Vec<PlanRun> = self
            .state()
            .runs
            .iter()
            .filter(|r| r.plan_id == plan_id)
            .cloned()
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.created_at));
        Ok(runs)
    }

    async fn run_get(&self, id: RunId) -> Fallible<Option<PlanRun>> {
        self.reach()?;
        Ok(self.state().runs.iter().find(|r| r.id == id).cloned())
    }

    async fn run_start(&self, plan_id: PlanId) -> Fallible<PlanRun> {
        self.reach()?;
        {
            let state = self.state();
            if !state.plans.iter().any(|p| p.id == plan_id) {
                return Err(ClientFailure::new(FailureKind::NotFound, "plan not found"));
            }
            if state
                .runs
                .iter()
                .any(|r| r.plan_id == plan_id && !r.status.is_settled())
            {
                return Err(ClientFailure::new(
                    FailureKind::Other,
                    "a run of this plan is already in progress",
                ));
            }
        }
        self.start_simulated_run(plan_id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "plan not found"))
    }

    async fn run_request_cancel(&self, id: RunId) -> Fallible<PlanRun> {
        self.reach()?;
        let mut state = self.state();
        let run = state
            .runs
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "run not found"))?;
        if !run.status.is_settled() && run.cancel_requested_at.is_none() {
            run.cancel_requested_at = Some(UnixMillis::now());
        }
        Ok(run.clone())
    }

    async fn output_list(
        &self,
        plan_id: PlanId,
        after: Option<i64>,
        limit: i64,
    ) -> Fallible<Vec<OutputChunk>> {
        self.reach()?;
        let after = after.unwrap_or(0);
        Ok(self
            .state()
            .output
            .iter()
            .filter(|c| c.plan_id == plan_id && c.id > after)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn search_query(&self, query: String) -> Fallible<SearchResults> {
        self.reach()?;
        let state = self.state();
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let matches = |text: &str| {
            let text = text.to_lowercase();
            !terms.is_empty() && terms.iter().all(|t| text.contains(t))
        };
        let mut hits = Vec::new();
        for plan in &state.plans {
            let description = plan.description.clone().unwrap_or_default();
            if matches(&format!("{} {description}", plan.title)) {
                hits.push((
                    SearchSource::Plan,
                    plan.id.to_string(),
                    Some(plan.id),
                    None,
                    plan.title.clone(),
                    snippet(&description),
                ));
            }
        }
        for task in &state.tasks {
            let description = task.description.clone().unwrap_or_default();
            if matches(&format!("{} {description}", task.title)) {
                hits.push((
                    SearchSource::Task,
                    task.id.to_string(),
                    Some(task.plan_id),
                    Some(task.id),
                    task.title.clone(),
                    snippet(&description),
                ));
            }
        }
        for note in &state.notes {
            if matches(&note.content) {
                hits.push((
                    SearchSource::Note,
                    note.id.to_string(),
                    None,
                    None,
                    snippet(&note.content),
                    snippet(&note.content),
                ));
            }
        }
        let hits = hits
            .into_iter()
            .enumerate()
            .map(
                |(rank, (source, id, plan_id, task_id, title, snippet))| SearchHit {
                    source,
                    id,
                    plan_id,
                    task_id,
                    title,
                    snippet,
                    score: 1.0 / (60.0 + rank as f64 + 1.0),
                    similarity: None,
                    text_rank: Some(rank as u32 + 1),
                    vector_rank: None,
                },
            )
            .collect();
        Ok(match &state.lexical_reason {
            Some(reason) => SearchResults {
                mode: SearchMode::Lexical,
                reason: Some(reason.clone()),
                hits,
            },
            None => SearchResults {
                mode: SearchMode::Hybrid,
                reason: None,
                hits,
            },
        })
    }

    async fn device_list(&self) -> Fallible<Vec<Device>> {
        self.reach()?;
        Ok(self.state().devices.clone())
    }

    async fn pairing_begin(&self) -> Fallible<ot_client::PairingInvite> {
        self.reach()?;
        let mut state = self.state();
        if state.phone.listening.is_none() {
            return Err(ClientFailure::new(
                FailureKind::Other,
                "phone access is off: turn it on (`ot phone-access on`, or Settings) to pair phones",
            ));
        }
        state.pairing_codes += 1;
        let secret = format!("{:064x}", u128::from(state.pairing_codes));
        let fingerprint = "ab".repeat(32);
        Ok(ot_client::PairingInvite {
            payload: format!("ot-pair://{secret}/{fingerprint}?addr=192.168.1.20:7420"),
            expires_at: UnixMillis::now().plus_millis(5 * 60 * 1_000),
            fingerprint,
            addresses: vec!["192.168.1.20:7420".to_owned()],
        })
    }

    async fn phone_access(&self) -> Fallible<PhoneAccess> {
        self.reach()?;
        Ok(self.state().phone.clone())
    }

    async fn set_phone_access(&self, update: PhoneAccessUpdate) -> Fallible<PhoneAccess> {
        self.reach()?;
        let mut state = self.state();
        if let Some(reason) = state.phone_refusal.clone() {
            return Err(ClientFailure::new(FailureKind::Forbidden, reason));
        }
        apply_phone_access(&mut state.phone, &update);
        Ok(state.phone.clone())
    }

    async fn device_revoke(&self, id: DeviceId) -> Fallible<()> {
        self.reach()?;
        let mut state = self.state();
        let before = state.devices.len();
        state.devices.retain(|device| device.id != id);
        if state.devices.len() == before {
            return Err(ClientFailure::new(
                FailureKind::NotFound,
                "device not found",
            ));
        }
        Ok(())
    }

    async fn subscribe_status(&self, since: Option<i64>) -> Fallible<StatusStream> {
        self.reach()?;
        let mut state = self.state();
        state.subscriptions.push(since);
        if since.is_some_and(|s| s < state.compacted_through) {
            return Err(ClientFailure::new(
                FailureKind::CursorTooOld,
                "that event cursor is older than the daemon keeps",
            ));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if let Some(since) = since {
            for event in state.events.iter().filter(|e| e.event_id > since) {
                let _ = tx.send(event.clone());
            }
        }
        state.watchers.push(tx);
        Ok(rx)
    }

    async fn chat_capabilities(&self) -> Fallible<Vec<DriverCapabilities>> {
        self.reach()?;
        Ok(self.chat_capabilities_now())
    }

    async fn checkout_list(&self) -> Fallible<Vec<Checkout>> {
        self.reach()?;
        Ok(self.checkouts_now())
    }

    async fn chat_list(
        &self,
        after: Option<Cursor>,
        limit: Option<u32>,
    ) -> Fallible<Page<ChatListItem>> {
        self.reach()?;
        self.chat_page(after, limit)
    }

    async fn chat_get(&self, id: ChatId) -> Fallible<Option<ChatListItem>> {
        self.reach()?;
        Ok(self.chat_row(id))
    }

    async fn chat_rename(&self, id: ChatId, title: String) -> Fallible<Chat> {
        self.reach()?;
        self.chat_rename_now(id, title)
    }

    async fn chat_pin(&self, id: ChatId, pinned: bool) -> Fallible<Chat> {
        self.reach()?;
        self.chat_pin_now(id, pinned)
    }

    async fn chat_delete(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_delete_now(id)
    }

    async fn chat_restore(&self, id: ChatId) -> Fallible<Chat> {
        self.reach()?;
        self.chat_restore_now(id)
    }

    async fn chat_turns(
        &self,
        chat_id: ChatId,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Fallible<ChatTurnsPage> {
        self.reach()?;
        self.chat_turns_now(chat_id, before, limit)
    }

    async fn chat_send(
        &self,
        chat_id: Option<ChatId>,
        prompt: String,
        _driver: Option<String>,
        settings: Option<TurnSettings>,
    ) -> Fallible<ChatSent> {
        self.reach()?;
        self.chat_send_now(chat_id, &prompt, settings)
    }

    async fn chat_cancel(&self, chat_id: ChatId) -> Fallible<Option<ChatTurn>> {
        self.reach()?;
        self.chat_cancel_now(chat_id)
    }

    async fn chat_queue_edit(&self, turn_id: ChatTurnId, edit: TurnEdit) -> Fallible<ChatTurn> {
        self.reach()?;
        self.chat_queue_edit_now(turn_id, edit)
    }

    async fn chat_queue_remove(&self, turn_id: ChatTurnId) -> Fallible<()> {
        self.reach()?;
        self.chat_queue_remove_now(turn_id)
    }

    async fn chat_queue_send_now(&self, turn_id: ChatTurnId) -> Fallible<ChatTurn> {
        self.reach()?;
        self.chat_queue_send_now_now(turn_id)
    }

    async fn subscribe_chat(&self, chat_id: ChatId, since: Option<i64>) -> Fallible<ChatStream> {
        self.reach()?;
        self.subscribe_chat_now(chat_id, since)
    }

    async fn subscribe_chat_list(&self) -> Fallible<ChatListStream> {
        self.reach()?;
        Ok(self.subscribe_chat_list_now())
    }
}

/// What `phoneAccess.set` does to the state, without a socket to bind.
fn apply_phone_access(phone: &mut PhoneAccess, update: &PhoneAccessUpdate) {
    if let Some(enabled) = update.enabled {
        phone.enabled = enabled;
    }
    if let Some(bind) = &update.bind {
        phone.bind.clone_from(bind);
    }
    if let Some(advertise) = &update.advertise {
        phone.advertise.clone_from(advertise);
    }
    if phone.enabled {
        phone.listening = Some(phone.bind.clone());
        phone.addresses = if phone.advertise.is_empty() {
            vec!["192.168.1.20:7420".to_owned()]
        } else {
            phone.advertise.clone()
        };
        phone.fingerprint = Some("ab".repeat(32));
    } else {
        phone.listening = None;
        phone.addresses.clear();
        phone.fingerprint = None;
    }
}

impl Connector for MemoryDaemon {
    type Client = Self;

    async fn connect(&self) -> Fallible<Arc<Self>> {
        self.reach()?;
        Ok(Arc::new(self.clone()))
    }
}
