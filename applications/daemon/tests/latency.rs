//! Request latency over each transport. Ignored by default; run it with
//! `cargo nextest run -p otd --release --run-ignored only --no-capture -E 'binary(latency)'`.

mod common;

use std::future::Future;
use std::time::{Duration, Instant};

use common::{Daemon, Timing, plan_with_tasks};
use ot_client::domain::{TaskPatch, WorkStatus};
use ot_client::{Client, OtApiClient};

const N: usize = 2_000;

async fn measure<F, Fut>(label: &str, mut call: F) -> anyhow::Result<()>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    for _ in 0..100 {
        call().await?;
    }
    let mut samples = Vec::with_capacity(N);
    for _ in 0..N {
        let start = Instant::now();
        call().await?;
        samples.push(start.elapsed());
    }
    samples.sort();
    let pct = |p: usize| samples[(samples.len() * p / 100).min(samples.len() - 1)];
    let mean = samples.iter().sum::<Duration>() / u32::try_from(N)?;
    eprintln!(
        "{label:<28} p50 {:>9.1?}  p99 {:>9.1?}  mean {:>9.1?}",
        pct(50),
        pct(99),
        mean
    );
    Ok(())
}

async fn suite(name: &str, client: &Client) -> anyhow::Result<()> {
    let (plan, tasks) = plan_with_tasks(client, 20).await?;
    let task = tasks[0].id;
    measure(&format!("{name} system.ping"), || async {
        Ok(client.ping().await.map(drop)?)
    })
    .await?;
    measure(&format!("{name} plan.get"), || async {
        Ok(client.plan_get(plan.id).await.map(drop)?)
    })
    .await?;
    measure(&format!("{name} task.listByPlan (20)"), || async {
        Ok(client.task_list_by_plan(plan.id).await.map(drop)?)
    })
    .await?;
    measure(&format!("{name} task.update (write)"), || async {
        Ok(client
            .task_update(task, TaskPatch::status(WorkStatus::InProgress))
            .await
            .map(drop)?)
    })
    .await
}

#[tokio::test]
#[ignore = "a measurement, not a check"]
async fn latency() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(
        dir.path(),
        Timing {
            lease_ms: 30_000,
            stub_step_ms: 1_000,
        },
    )
    .await?;
    suite("unix", &otd.unix().await?).await?;
    suite("tcp ", &otd.tcp().await?).await
}
