//! The `scheduling.*` methods, renamed `automation.*` by plan 73054dd5. A client from before the
//! rename (a paired phone, a linked machine's app, an `ot-mcp` that ran through an update of `otd`)
//! still calls them: it is told to update, where an unknown method would tell it nothing.
//!
//! Every connection but a pairing one gets them, whatever it may call: they answer nothing else.

use jsonrpsee::types::ErrorObjectOwned;
use jsonrpsee::{Methods, RpcModule};
use ot_api::ApiError;

/// Every former name a client calls. An unsubscribe is left out: its subscribe never succeeded.
pub(crate) const FORMER: &[&str] = &[
    "chat.permission.scheduleOffer",
    "scheduling.addAllowedCommand",
    "scheduling.allowedCommandForms",
    "scheduling.approve",
    "scheduling.cancelRun",
    "scheduling.create",
    "scheduling.createWebhook",
    "scheduling.delete",
    "scheduling.deliveries",
    "scheduling.duplicate",
    "scheduling.fireWebhook",
    "scheduling.get",
    "scheduling.list",
    "scheduling.preview",
    "scheduling.pruneBranches",
    "scheduling.removeCleanWorktrees",
    "scheduling.removeWorktrees",
    "scheduling.resumeRun",
    "scheduling.rotateWebhookSecret",
    "scheduling.rotateWebhookToken",
    "scheduling.runNow",
    "scheduling.runs",
    "scheduling.setEnabled",
    "scheduling.startRunOver",
    "scheduling.subscribeDeliveries",
    "scheduling.subscribeList",
    "scheduling.testDelivery",
    "scheduling.update",
    "scheduling.updateWebhook",
    "scheduling.webhook",
    "scheduling.worktreeSizes",
    "scheduling.worktrees",
];

fn outdated() -> ErrorObjectOwned {
    ApiError::ClientOutdated(format!(
        "This copy of OpenThrottle is older than the daemon it is connected to (otd {}), where \
         schedules are now called automations. Update it, and restart it if it was just updated.",
        ot_api::version::version_str()
    ))
    .into()
}

/// `methods` with an answer for every former name.
pub(crate) fn with_former(mut methods: Methods) -> Methods {
    let mut module = RpcModule::new(());
    let added = FORMER
        .iter()
        .try_for_each(|name| {
            module
                .register_method(name, |_, (), _| Err::<(), _>(outdated()))
                .map(|_| ())
        })
        .and_then(|()| methods.merge(module));
    // Only a former name in use again fails, which the tests below would see.
    if let Err(err) = added {
        tracing::error!(%err, "older clients are not told to update");
    }
    methods
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Caller, Config, Service};
    use ot_api::codes;
    use ot_api::domain::{AgentTier, DeviceId, DevicePreset};

    #[tokio::test]
    async fn a_client_from_before_the_rename_is_told_to_update() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let read_only = AgentTier::ReadOnly;
        for methods in [
            service.methods_for(Caller::Local)?,
            service.methods_for(Caller::LEGACY_AGENT)?,
            service.methods_for(Caller::Agent {
                client: None,
                tier: read_only,
            })?,
            service.methods_for_device(DeviceId::new_v7(), DevicePreset::Full.scopes()),
            service.methods_for_device(DeviceId::new_v7(), DevicePreset::ReadOnly.scopes()),
        ] {
            for name in FORMER {
                let request = serde_json::json!({
                    "jsonrpc": "2.0", "id": 1, "method": name, "params": {},
                });
                let (reply, _) = methods.raw_json_request(&request.to_string(), 1).await?;
                let reply: serde_json::Value = serde_json::from_str(reply.get())?;
                let error = &reply["error"];
                anyhow::ensure!(error["code"] == codes::CLIENT_OUTDATED, "{name}: {reply}");
                let message = error["message"].as_str().unwrap_or_default();
                anyhow::ensure!(message.contains("Update it"), "{name}: {message}");
            }
        }
        let pairing = service.methods_for(Caller::Anonymous)?;
        anyhow::ensure!(pairing.method_names().all(|name| !FORMER.contains(&name)));
        Ok(())
    }

    /// It names the automation as it always did. Were the name ignored, the call would dismiss the
    /// gap notice instead, so a value that is no id must be refused.
    #[tokio::test]
    async fn dismissing_a_senders_notice_reads_the_former_parameter() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let local = service.methods_for(Caller::Local)?;
        for name in ["schedule_id", "scheduleId"] {
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "webhookRelay.dismiss",
                "params": { name: "not an id" },
            });
            let (reply, _) = local.raw_json_request(&request.to_string(), 1).await?;
            anyhow::ensure!(reply.get().contains("-32602"), "{name}: {reply}");
        }
        Ok(())
    }

    /// The names of the previous version, so that none was renamed without an answer here.
    /// Methods made after the rename: no client ever called them by another name.
    const NEWER: &[&str] = &[
        "itemSource",
        "runTags",
        "state.clear",
        "state.delete",
        "state.get",
        "state.list",
        "state.set",
        "testItem",
    ];

    #[tokio::test]
    async fn every_automation_method_has_its_former_name_answered() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        for name in service.methods_for(Caller::Local)?.method_names() {
            if let Some(method) = name.strip_prefix("automation.")
                && !NEWER.contains(&method)
            {
                let former = format!("scheduling.{method}");
                anyhow::ensure!(
                    method.starts_with("unsubscribe") || FORMER.contains(&former.as_str()),
                    "{former}"
                );
            }
        }
        Ok(())
    }
}
