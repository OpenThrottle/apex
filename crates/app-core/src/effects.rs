//! Performing the effects that need a daemon client, and reporting back as events.

use std::time::Instant;

use ot_client::domain::PlanId;
use tokio::sync::mpsc::UnboundedSender;

use crate::app::{ConnectionEvent, Event};
use crate::client::{AppClient, ClientFailure, FailureKind, OUTPUT_PAGE};
use crate::detail;
use crate::effect::Effect;
use crate::plans::{self, PlanSnapshot};
use crate::run_screen::{self, TaskSnapshot};
use crate::search;
use crate::settings;

/// Where results go.
#[derive(Clone, Debug)]
pub(crate) struct Out(pub(crate) UnboundedSender<Event>);

impl Out {
    pub(crate) fn send(&self, event: Event) {
        // Gone only once the UI dropped the app; nothing to do then.
        let _ = self.0.send(event);
    }

    /// An unreachable daemon is the connection's business, not the screen's.
    fn failed(&self, failure: &ClientFailure) {
        if failure.is_unreachable() {
            self.send(Event::Connection(ConnectionEvent::Lost {
                reason: failure.message.clone(),
            }));
        }
    }
}

/// Perform one effect that needs a client. `Persist`, `Reconnect`, `Debounce` and `Subscribe` are
/// the driver's own.
pub(crate) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadPlans => match load_plans(client).await {
            Ok((rows, partial)) => {
                out.send(Event::Plans(plans::Event::Loaded(rows)));
                if let Some(failure) = partial {
                    out.send(Event::Plans(plans::Event::LoadFailed(failure)));
                }
            }
            Err(failure) => {
                out.failed(&failure);
                out.send(Event::Plans(plans::Event::LoadFailed(failure)));
            }
        },
        Effect::LoadPlan { plan_id } => {
            let event = match load_plan(client, plan_id).await {
                Ok((plan, tasks, runs)) => detail::Event::Loaded {
                    plan_id,
                    plan,
                    tasks,
                    runs,
                },
                Err(failure) => {
                    out.failed(&failure);
                    detail::Event::LoadFailed { plan_id, failure }
                }
            };
            out.send(Event::Detail(event));
        }
        Effect::LoadRun { plan_id } => {
            let event = match load_plan(client, plan_id).await {
                Ok((Some(plan), tasks, runs)) => run_screen::Event::Loaded {
                    plan_id,
                    plan_title: plan.title,
                    tasks: tasks
                        .into_iter()
                        .map(|t| TaskSnapshot {
                            id: t.id,
                            title: t.title,
                            status: t.status,
                        })
                        .collect(),
                    runs,
                },
                Ok((None, ..)) => run_screen::Event::LoadFailed {
                    plan_id,
                    failure: ClientFailure::new(
                        FailureKind::NotFound,
                        "That plan no longer exists",
                    ),
                },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::LoadFailed { plan_id, failure }
                }
            };
            out.send(Event::Run(event));
        }
        Effect::StartRun { plan_id } => {
            let event = match client.run_start(plan_id).await {
                Ok(run) => Event::RunStarted { plan_id, run },
                Err(failure) => {
                    out.failed(&failure);
                    Event::StartFailed { plan_id, failure }
                }
            };
            out.send(event);
        }
        Effect::CancelRun { plan_id, run_id } => {
            let event = match client.run_request_cancel(run_id).await {
                Ok(run) => Event::CancelRequested { run },
                Err(failure) => {
                    out.failed(&failure);
                    Event::CancelFailed { plan_id, failure }
                }
            };
            out.send(event);
        }
        Effect::PollOutput {
            plan_id,
            run_id,
            after,
            delay,
            generation,
        } => {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let polled = async {
                let chunks = client.output_list(plan_id, after, OUTPUT_PAGE).await?;
                let run = client.run_get(run_id).await?;
                Ok::<_, ClientFailure>((chunks, run))
            }
            .await;
            let event = match polled {
                Ok((chunks, run)) => run_screen::Event::OutputPolled {
                    generation,
                    run_id,
                    chunks,
                    run,
                },
                Err(failure) => {
                    out.failed(&failure);
                    run_screen::Event::PollFailed {
                        generation,
                        failure,
                    }
                }
            };
            out.send(Event::Run(event));
        }
        Effect::Search { query } => {
            let event = match client.search_query(query.clone()).await {
                Ok(results) => search::Event::Results { query, results },
                Err(failure) => {
                    out.failed(&failure);
                    search::Event::Failed { query, failure }
                }
            };
            out.send(Event::Search(event));
        }
        Effect::Ping => {
            let started = Instant::now();
            let event = match client.ping().await {
                Ok(()) => settings::Event::Pinged {
                    millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PingFailed
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::LoadDevices { delay, generation } => {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let event = match client.device_list().await {
                Ok(devices) => settings::Event::DevicesLoaded {
                    generation,
                    devices,
                },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::DevicesFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::BeginPairing => {
            let event = match client.pairing_begin().await {
                Ok(invite) => settings::Event::PairingStarted(invite),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PairingFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::RevokeDevice { device_id } => {
            let event = match client.device_revoke(device_id).await {
                Ok(()) => settings::Event::Revoked { device_id },
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::RevokeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::LoadPhoneAccess => {
            let event = match client.phone_access().await {
                Ok(state) => settings::Event::PhoneAccessLoaded(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PhoneAccessFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::SetPhoneAccess { update } => {
            let event = match client.set_phone_access(update).await {
                Ok(state) => settings::Event::PhoneAccessChanged(state),
                Err(failure) => {
                    out.failed(&failure);
                    settings::Event::PhoneAccessChangeFailed {
                        message: failure.display(),
                    }
                }
            };
            out.send(Event::Settings(event));
        }
        Effect::Persist
        | Effect::Reconnect
        | Effect::Debounce { .. }
        | Effect::Subscribe { .. } => {}
    }
}

/// Every plan with its tasks' statuses. A plan whose tasks fail to load stays in the list, without
/// progress, and the failure comes back beside the rows: one bad row must not hide every plan.
/// Only an unreachable daemon fails the whole load.
async fn load_plans<C: AppClient>(
    client: &C,
) -> Result<(Vec<PlanSnapshot>, Option<ClientFailure>), ClientFailure> {
    let mut rows = Vec::new();
    let mut failed: Vec<(String, ClientFailure)> = Vec::new();
    for plan in client.plan_list().await? {
        let tasks = match client.task_list_by_plan(plan.id).await {
            Ok(tasks) => tasks.iter().map(|t| (t.id, t.status)).collect(),
            Err(failure) if failure.is_unreachable() => return Err(failure),
            Err(failure) => {
                failed.push((plan.title.clone(), failure));
                Vec::new()
            }
        };
        rows.push(PlanSnapshot { tasks, plan });
    }
    Ok((rows, partial_failure(failed)))
}

/// One failure for the plans whose tasks did not load, naming the first.
fn partial_failure(failed: Vec<(String, ClientFailure)>) -> Option<ClientFailure> {
    let count = failed.len();
    let (title, first) = failed.into_iter().next()?;
    let which = match count {
        1 => format!("\u{201c}{title}\u{201d}"),
        n => format!("{n} plans, including \u{201c}{title}\u{201d}"),
    };
    Some(ClientFailure::new(
        first.kind,
        format!("Could not load the tasks of {which}: {}", first.message),
    ))
}

type Loaded = (
    Option<ot_client::domain::Plan>,
    Vec<ot_client::domain::Task>,
    Vec<ot_client::domain::PlanRun>,
);

async fn load_plan<C: AppClient>(client: &C, plan_id: PlanId) -> Result<Loaded, ClientFailure> {
    let plan = client.plan_get(plan_id).await?;
    if plan.is_none() {
        return Ok((None, Vec::new(), Vec::new()));
    }
    let tasks = client.task_list_by_plan(plan_id).await?;
    let runs = client.run_list(plan_id).await?;
    Ok((plan, tasks, runs))
}
