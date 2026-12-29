//! Host health notices: raised once, held back by the cooldown, cleared with their condition,
//! and the heaviest run stopped through its thread's own cancel.

use std::time::{Duration, Instant};

use ot_agents::process::RunOwner;
use ot_api::domain::{ChatAccess, ChatId, HostThresholds, NewChat, NewChatTurn, UnixMillis};
use ot_api::{HostCpu, HostMemory, HostNoticeKind, HostRun, HostStats, MemoryPressure};
use ot_service::{Config, Service};
use ot_store::Store;

fn reading(pressure: MemoryPressure, runs: Vec<HostRun>) -> HostStats {
    let gib = 1024 * 1024 * 1024;
    HostStats {
        sampled_at: UnixMillis(1),
        memory: HostMemory {
            total_bytes: 16 * gib,
            used_bytes: 15 * gib,
            available_bytes: gib,
            pressure,
        },
        cpu: HostCpu::default(),
        disks: Vec::new(),
        runs,
        gates: 0,
    }
}

async fn service(dir: &std::path::Path) -> anyhow::Result<Service> {
    let config = Config {
        worktrees_root: dir.join("worktrees"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

/// A thread with one queued turn.
async fn chat_with_turn(store: &Store) -> anyhow::Result<ChatId> {
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "Big build".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id;
    store
        .send_chat_turn(NewChatTurn {
            chat_id: chat,
            prompt: "build it".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    Ok(chat)
}

#[tokio::test]
async fn critical_memory_raises_one_notice_keeps_the_cooldown_and_clears() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = service(dir.path()).await?;
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let critical = reading(MemoryPressure::Critical, Vec::new());
    let normal = reading(MemoryPressure::Normal, Vec::new());

    service.observe_host(&critical, &[], at(0)).await;
    assert!(
        service.host_notices().is_empty(),
        "not critical for long enough"
    );
    service.observe_host(&critical, &[], at(30)).await;
    let raised = service.host_notices();
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].kind, HostNoticeKind::Memory);
    service.observe_host(&critical, &[], at(40)).await;
    assert_eq!(service.host_notices(), raised, "one notice while it holds");

    service.observe_host(&normal, &[], at(50)).await;
    assert!(
        service.host_notices().is_empty(),
        "cleared with the condition"
    );
    service.observe_host(&critical, &[], at(60)).await;
    service.observe_host(&critical, &[], at(120)).await;
    assert!(service.host_notices().is_empty(), "within the cooldown");
    service.observe_host(&critical, &[], at(30 + 30 * 60)).await;
    assert_eq!(service.host_notices().len(), 1, "raised again after it");
    Ok(())
}

#[tokio::test]
async fn the_load_notice_explains_the_load_in_plain_words() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = service(dir.path()).await?;
    let mut stats = reading(MemoryPressure::Normal, Vec::new());
    stats.cpu.load1 = 58.6;
    stats.cpu.cores = 10;
    let hold = Duration::from_secs(HostThresholds::default().load_seconds);
    let start = Instant::now();
    service.observe_host(&stats, &[], start).await;
    service.observe_host(&stats, &[], start + hold).await;
    let notices = service.host_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].kind, HostNoticeKind::Load);
    assert_eq!(notices[0].title, "This machine is overloaded");
    assert_eq!(
        notices[0].text,
        "About 59 threads are competing for 10 cores, so builds and agents will run slower."
    );
    Ok(())
}

#[tokio::test]
async fn the_notice_names_the_heaviest_run_and_stopping_it_cancels_its_turn() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let service = service(dir.path()).await?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let chat = chat_with_turn(&store).await?;
    let run = |pid, memory_bytes| HostRun {
        pid,
        program: "claude".to_owned(),
        cwd: None,
        processes: 1,
        memory_bytes,
        cpu_percent: 0.0,
    };
    // Ranked as `host.stats` ranks them; the first has no owner, so it cannot be stopped.
    let stats = reading(
        MemoryPressure::Critical,
        vec![run(1, 9_000), run(2, 8_000), run(3, 100)],
    );
    let owners = [
        (2, RunOwner::Chat(chat.to_string())),
        (3, RunOwner::Chat(ChatId::new_v7().to_string())),
    ];
    let start = Instant::now();
    service.observe_host(&stats, &owners, start).await;
    service
        .observe_host(&stats, &owners, start + Duration::from_secs(30))
        .await;
    let notice = service.host_notices().remove(0);
    let heaviest = notice.run.ok_or_else(|| anyhow::anyhow!("no run"))?;
    assert_eq!(
        (heaviest.pid, heaviest.name.as_str(), heaviest.memory_bytes),
        (2, "Big build", 8_000)
    );

    assert!(service.stop_host_run(1, &owners).await.is_err());
    service.stop_host_run(heaviest.pid, &owners).await?;
    let turns = store.list_chat_turns(chat).await?;
    assert_eq!(turns.len(), 1);
    // A queued turn is cancelled outright; a running one is asked to stop.
    assert!(
        turns[0].cancel_requested_at.is_some()
            || turns[0].status == ot_api::domain::TurnStatus::Cancelled
    );
    Ok(())
}
