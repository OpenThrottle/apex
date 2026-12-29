//! The environment choice of the scoped Settings pages, through the real driver (OT plan 01a2bf4f,
//! decision 8).

use std::sync::Arc;

use ot_app_core::agent_switch_settings::AgentSwitchInput;
use ot_app_core::client::AppClient as _;
use ot_app_core::domain::{SettingKey, SettingsScope};
use ot_app_core::driver::Controller;
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::setting_inspector::SettingInspectorInput;
use ot_app_core::settings_environments::SettingsEnvironmentsView;
use ot_app_core::{Intent, SettingsPage, SettingsView, SourceControlInput, WorktreeInput};
use serde_json::json;

use crate::app::{options, start, when_settings};
use crate::common::Frames;

const DRAFT: SettingKey = SettingKey::SourceControlDraft;
const REMOTE: SettingKey = SettingKey::SourceControlRemote;

fn environments(view: &SettingsView) -> SettingsEnvironmentsView {
    view.environments.clone().expect("an environment choice")
}

fn choose(controller: &Controller, key: &str) {
    controller.intent(Intent::ChooseSettingsEnvironment {
        key: key.to_owned(),
    });
}

fn source_control(controller: &Controller, input: SourceControlInput) {
    controller.intent(Intent::SourceControl { input });
}

fn inspect(controller: &Controller, input: SettingInspectorInput) {
    controller.intent(Intent::SettingInspector { input });
}

async fn stored(daemon: &MemoryDaemon, key: SettingKey) -> serde_json::Value {
    let entry = daemon.get_setting(SettingsScope::Global, key).await;
    entry.expect("the setting").value
}

/// This app's daemon linked to `studio` and `attic`, on the Source control page once `online` of
/// them answer.
async fn on_source_control(
    here: &MemoryDaemon,
    online: usize,
) -> anyhow::Result<(Controller, Arc<Frames>)> {
    let (controller, frames) = start(here, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::SourceControl,
    });
    when_settings(&frames, "the environments", |s| {
        s.source_control.can_change
            && s.environments.as_ref().is_some_and(|e| {
                let up = e.options.iter().filter(|o| o.key.starts_with("machine:"));
                up.filter(|o| o.detail.is_none()).count() == online
                    && !e
                        .options
                        .iter()
                        .any(|o| o.detail.as_deref() == Some("Connecting…"))
            })
    })
    .await?;
    Ok((controller, frames))
}

#[tokio::test]
async fn without_a_linked_machine_there_is_no_choice() -> anyhow::Result<()> {
    let here = MemoryDaemon::empty();
    let (controller, frames) = start(&here, options(None));
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::SourceControl,
    });
    let view = when_settings(&frames, "the page", |s| s.source_control.can_change).await?;
    assert_eq!(view.environments, None);
    Ok(())
}

#[tokio::test]
async fn a_change_with_all_chosen_is_stored_on_every_connected_machine() -> anyhow::Result<()> {
    let (here, studio, attic) = (
        MemoryDaemon::empty(),
        MemoryDaemon::empty(),
        MemoryDaemon::empty(),
    );
    here.link_daemon("studio", &studio);
    here.link_daemon("attic", &attic);
    attic.set_reachable(false);
    let (controller, frames) = on_source_control(&here, 1).await?;
    choose(&controller, "all");
    let view = when_settings(&frames, "all environments", |s| {
        environments(s).all && s.source_control.can_change
    })
    .await?;
    let shown = environments(&view);
    assert!(shown.scope_note.is_some(), "global values only");
    assert_eq!(
        shown.notices,
        ["attic is offline, so it is skipped and keeps its values."]
    );
    source_control(
        &controller,
        SourceControlInput::RemoteCommitted {
            text: "upstream".to_owned(),
        },
    );
    when_settings(&frames, "the remote", |s| {
        s.source_control.remote.value == "upstream" && s.source_control.can_change
    })
    .await?;
    settle(&studio, REMOTE, &json!("upstream")).await?;
    assert_eq!(stored(&here, REMOTE).await, json!("upstream"));

    // The offline one kept its own value, on every page.
    attic.set_reachable(true);
    assert_eq!(stored(&attic, REMOTE).await, json!("origin"));

    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::Worktrees,
    });
    when_settings(&frames, "the worktree page", |s| {
        s.worktrees.can_change && environments(s).all && environments(s).notices.is_empty()
    })
    .await?;
    // `attic` answers again now: opening a page asks once more. Its page may still be loading, so
    // the change is made until each has it.
    let mut left = 100;
    loop {
        controller.intent(Intent::Worktrees {
            input: WorktreeInput::DeleteMergedToggled { on: true },
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let mut all = true;
        for daemon in [&here, &studio, &attic] {
            let settings = daemon.worktree_settings(SettingsScope::Global).await;
            all &= settings
                .map_err(|e| anyhow::anyhow!(e.message))?
                .stored
                .delete_merged
                == Some(true);
        }
        if all {
            return Ok(());
        }
        left -= 1;
        anyhow::ensure!(left > 0, "not stored everywhere");
    }
}

/// Wait until `daemon` stores `value`.
async fn settle(
    daemon: &MemoryDaemon,
    key: SettingKey,
    value: &serde_json::Value,
) -> anyhow::Result<()> {
    for _ in 0..200 {
        if stored(daemon, key).await == *value {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    anyhow::bail!("{} never became {value}", key.as_str())
}

#[tokio::test]
async fn machines_that_differ_are_mixed_until_one_value_is_applied_to_all() -> anyhow::Result<()> {
    let (here, studio) = (MemoryDaemon::empty(), MemoryDaemon::empty());
    here.link_daemon("studio", &studio);
    let set = studio.set_setting(SettingsScope::Global, REMOTE, json!("upstream"));
    set.await.map_err(|e| anyhow::anyhow!(e.message))?;
    let (controller, frames) = on_source_control(&here, 1).await?;
    choose(&controller, "all");
    let view = when_settings(&frames, "Mixed", |s| !environments(s).mixed.is_empty()).await?;
    assert_eq!(environments(&view).mixed, [REMOTE.as_str()]);

    inspect(
        &controller,
        SettingInspectorInput::Open {
            key: REMOTE.as_str().to_owned(),
            label: "Remote".to_owned(),
        },
    );
    let view = when_settings(&frames, "the machines by value", |s| {
        s.inspector.as_ref().is_some_and(|i| i.machines.len() == 2)
    })
    .await?;
    let machines = view.inspector.map(|i| i.machines).unwrap_or_default();
    assert_eq!(machines[1].names, "studio");
    assert!(machines[1].value.contains("upstream") && machines[1].can_apply);
    assert!(machines[0].value.ends_with("(default)"), "{machines:?}");

    inspect(
        &controller,
        SettingInspectorInput::ApplyToAll {
            environment: machines[1].environment.clone(),
        },
    );
    let view = when_settings(&frames, "one value", |s| {
        environments(s).mixed.is_empty()
            && s.inspector.as_ref().is_some_and(|i| i.machines.len() == 1)
    })
    .await?;
    let machines = view.inspector.map(|i| i.machines).unwrap_or_default();
    assert!(!machines[0].can_apply && machines[0].names.ends_with(", studio"));
    assert_eq!(stored(&here, REMOTE).await, json!("upstream"));
    Ok(())
}

#[tokio::test]
async fn a_refused_write_names_the_machine_and_undoes_no_other() -> anyhow::Result<()> {
    let (here, studio) = (MemoryDaemon::empty(), MemoryDaemon::empty());
    here.link_daemon("studio", &studio);
    studio.refuse_setting_writes(Some("the folder does not exist here".to_owned()));
    let (controller, frames) = on_source_control(&here, 1).await?;
    choose(&controller, "all");
    when_settings(&frames, "both ready", |s| {
        environments(s).all && s.source_control.can_change
    })
    .await?;
    // `studio` reads its page beside this one's.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    source_control(&controller, SourceControlInput::DraftToggled { on: false });
    let view = when_settings(&frames, "the refusal", |s| {
        !environments(s).notices.is_empty() && !environments(s).mixed.is_empty()
    })
    .await?;
    assert_eq!(
        environments(&view).notices,
        ["studio kept its value: the folder does not exist here."]
    );
    assert_eq!(environments(&view).mixed, [DRAFT.as_str()]);
    assert_eq!(stored(&here, DRAFT).await, json!(false));
    assert_eq!(stored(&studio, DRAFT).await, json!(true));
    Ok(())
}

#[tokio::test]
async fn a_linked_machine_shows_and_edits_its_own_repositories() -> anyhow::Result<()> {
    let (here, studio) = (MemoryDaemon::empty(), MemoryDaemon::empty());
    here.add_repository("here-only", None);
    let there = studio.add_repository("studio-only", None);
    studio.add_project("Studio project", &[there]);
    here.link_daemon("studio", &studio);
    let (controller, frames) = on_source_control(&here, 1).await?;
    choose(&controller, "machine:studio");
    let view = when_settings(&frames, "its repositories", |s| {
        environments(s).selected_label == "studio"
            && s.source_control.can_change
            && s.source_control.scope_groups.len() > 1
    })
    .await?;
    let options = view
        .source_control
        .scope_groups
        .iter()
        .flat_map(|g| &g.options);
    let labels: Vec<_> = options.map(|o| o.label.clone()).collect();
    assert!(
        labels.iter().any(|l| l.contains("studio-only")),
        "{labels:?}"
    );
    assert!(
        labels.iter().any(|l| l.contains("Studio project")),
        "{labels:?}"
    );
    assert!(
        !labels.iter().any(|l| l.contains("here-only")),
        "{labels:?}"
    );

    controller.intent(Intent::ChooseSettingsScope {
        key: format!("repository:{there}"),
    });
    when_settings(&frames, "its repository", |s| {
        s.source_control.can_change
            && s.source_control.scope_repository_id == Some(there.to_string())
    })
    .await?;
    source_control(
        &controller,
        SourceControlInput::RemoteCommitted {
            text: "fork".to_owned(),
        },
    );
    when_settings(&frames, "its remote", |s| {
        s.source_control.remote.value == "fork"
    })
    .await?;
    let entry = studio
        .get_setting(SettingsScope::Repository(there), REMOTE)
        .await;
    assert_eq!(
        entry.map_err(|e| anyhow::anyhow!(e.message))?.value,
        json!("fork")
    );
    assert_eq!(stored(&here, REMOTE).await, json!("origin"));
    assert_eq!(studio.worktree_writes(), 0);
    Ok(())
}

/// Each agent is compared and copied on its own: a machine keeps its other switches.
#[tokio::test]
async fn agents_are_compared_and_applied_one_at_a_time() -> anyhow::Result<()> {
    const AGENTS: SettingKey = SettingKey::AgentsEnabled;
    let (here, studio) = (MemoryDaemon::empty(), MemoryDaemon::empty());
    here.link_daemon("studio", &studio);
    let off = json!({"codex": false, "grok": false});
    let set = studio.set_setting(SettingsScope::Global, AGENTS, off);
    set.await.map_err(|e| anyhow::anyhow!(e.message))?;
    let (controller, frames) = on_source_control(&here, 1).await?;
    controller.intent(Intent::OpenSettingsPage {
        page: SettingsPage::AgentClis,
    });
    choose(&controller, "all");
    let view = when_settings(&frames, "both agents mixed", |s| {
        environments(s).mixed.len() == 2 && s.agent_switches.enabled
    })
    .await?;
    assert_eq!(
        environments(&view).mixed,
        ["agents.enabled.codex", "agents.enabled.grok"]
    );
    assert!(!view.agent_switches.show_machine_cards);

    inspect(
        &controller,
        SettingInspectorInput::Open {
            key: "agents.enabled.codex".to_owned(),
            label: "Codex".to_owned(),
        },
    );
    let view = when_settings(&frames, "the machines by value", |s| {
        s.inspector.as_ref().is_some_and(|i| i.machines.len() == 2)
    })
    .await?;
    let machines = view.inspector.map(|i| i.machines).unwrap_or_default();
    let values: Vec<_> = machines.iter().map(|m| m.value.as_str()).collect();
    assert_eq!(values, ["On (default)", "Off"]);
    inspect(
        &controller,
        SettingInspectorInput::ApplyToAll {
            environment: machines[0].environment.clone(),
        },
    );
    settle(&studio, AGENTS, &json!({"grok": false})).await?;

    when_settings(&frames, "only grok mixed", |s| {
        environments(s).mixed == ["agents.enabled.grok"] && s.agent_switches.enabled
    })
    .await?;
    controller.intent(Intent::AgentSwitches {
        input: AgentSwitchInput::Switched {
            driver: "claude".to_owned(),
            on: false,
        },
    });
    settle(&studio, AGENTS, &json!({"claude": false, "grok": false})).await?;
    settle(&here, AGENTS, &json!({"claude": false})).await
}
