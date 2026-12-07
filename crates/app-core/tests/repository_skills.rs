//! A repository's skills headless: the driver over the demo daemon, through the Skills tab and a
//! skill's screen.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Frames, repository};
use ot_app_core::domain::RepositoryId;
use ot_app_core::driver::{self, Controller, Demo, Options, ViewSink};
use ot_app_core::memory::MemoryDaemon;
use ot_app_core::{
    AppConfig, AppView, Intent, RepositoryDetailInput, RepositoryDetailView, RepositorySkillsInput,
    RepositoryTab, SkillContentKind, StepDirection, choice_intent,
};

const APEX: &str = "00000000-0000-7000-8000-000000001389";

fn start(daemon: &MemoryDaemon) -> (Controller, Arc<Frames>) {
    let frames = Frames::new();
    let config = AppConfig {
        socket_label: "memory".to_owned(),
        debounce: Duration::from_millis(10),
        same_host: true,
        ..AppConfig::default()
    };
    let options = Options {
        reconnect_delay: Duration::from_millis(10),
        persist_interval: Duration::from_millis(20),
        ..Options::default()
    };
    let sink: Arc<dyn ViewSink> = frames.clone();
    (
        driver::spawn_with(daemon.clone(), config, options, sink, None),
        frames,
    )
}

fn input(controller: &Controller, input: RepositorySkillsInput) {
    controller.intent(Intent::RepositorySkills { input });
}

fn page(view: &AppView) -> Option<&RepositoryDetailView> {
    repository(view)
}

/// Open apex's Skills tab and wait until the skills and Settings' overrides are both read.
async fn skills_tab() -> anyhow::Result<(MemoryDaemon, Controller, Arc<Frames>, AppView)> {
    let daemon = MemoryDaemon::new(Demo::default());
    let (controller, frames) = start(&daemon);
    controller.intent(Intent::OpenRepository {
        repository_id: APEX.to_owned(),
    });
    controller.intent(Intent::RepositoryDetail {
        input: RepositoryDetailInput::SetTab {
            tab: RepositoryTab::Skills,
        },
    });
    let view = frames
        .until("the skills and their overrides", |v| {
            page(v)
                .is_some_and(|p| p.skills.summary.total == 5 && p.skills.summary.hidden_here == 1)
        })
        .await?;
    Ok((daemon, controller, frames, view))
}

#[tokio::test]
async fn the_tab_groups_skills_by_source_and_keeps_overrides_that_match_nothing()
-> anyhow::Result<()> {
    let (_daemon, _controller, _frames, view) = skills_tab().await?;
    let page = page(&view).ok_or_else(|| anyhow::anyhow!("page"))?;
    let groups: Vec<(&str, u32)> = page
        .skills
        .groups
        .iter()
        .map(|g| (g.label.as_str(), g.count))
        .collect();
    assert_eq!(
        groups,
        [
            ("This repository", 2),
            ("This Mac", 2),
            ("Plugins", 1),
            ("Not found", 1),
        ]
    );
    let summary = &page.skills.summary;
    assert_eq!(
        (
            summary.loaded,
            summary.hidden_here,
            summary.hidden_in_settings
        ),
        (3, 1, 1)
    );
    assert_eq!(summary.headline, "3 of 5 load in a run here · 2 hidden");
    let rows = |label: &str| {
        page.skills
            .groups
            .iter()
            .find(|g| g.label == label)
            .map(|g| g.rows.clone())
            .unwrap_or_default()
    };
    let loop_row = rows("This repository")
        .into_iter()
        .find(|r| r.name == "ot-loop")
        .ok_or_else(|| anyhow::anyhow!("ot-loop"))?;
    assert_eq!(loop_row.note.as_deref(), Some("Hidden here"));
    assert!(!loop_row.loaded);
    let selected: Vec<(&str, bool)> = loop_row
        .options
        .iter()
        .map(|o| (o.label.as_str(), o.selected))
        .collect();
    assert_eq!(
        selected,
        [
            ("Inherit (shown)", false),
            ("Shown", false),
            ("Hidden", true)
        ]
    );
    let dataviz = rows("This Mac")
        .into_iter()
        .find(|r| r.name == "dataviz")
        .ok_or_else(|| anyhow::anyhow!("dataviz"))?;
    assert_eq!(dataviz.note.as_deref(), Some("Hidden in Settings"));
    assert_eq!(dataviz.options[0].label, "Inherit (hidden)");
    let missing = &rows("Not found")[0];
    assert_eq!(
        (missing.name.as_str(), missing.found),
        ("legacy-deploy", false)
    );
    // The Agent setup card and the tab count.
    assert_eq!(
        page.skills_card.headline.as_deref(),
        Some("3 of 5 load here")
    );
    assert_eq!(
        page.skills_card.detail.as_deref(),
        Some("2 from this repository, 2 from this Mac, 1 from plugins.")
    );
    assert_eq!(
        page.skills_card.hidden_detail.as_deref(),
        Some("1 hidden here, 1 hidden in Settings.")
    );
    assert_eq!(
        page.tabs
            .iter()
            .find(|t| t.tab == RepositoryTab::Skills)
            .and_then(|t| t.count),
        Some(5)
    );
    Ok(())
}

#[tokio::test]
async fn the_filters_narrow_the_list_and_choosing_writes_the_same_override() -> anyhow::Result<()> {
    let (daemon, controller, frames, _view) = skills_tab().await?;
    input(
        &controller,
        RepositorySkillsInput::SetFilter {
            text: "graph".to_owned(),
        },
    );
    let view = frames
        .until("the filter", |v| {
            page(v).is_some_and(|p| p.skills.groups.len() == 1)
        })
        .await?;
    let only = &page(&view)
        .ok_or_else(|| anyhow::anyhow!("page"))?
        .skills
        .groups[0];
    assert_eq!(
        (only.label.as_str(), only.rows[0].name.as_str()),
        ("This Mac", "graphify")
    );
    input(
        &controller,
        RepositorySkillsInput::SetFilter {
            text: "zzz".to_owned(),
        },
    );
    let view = frames
        .until("no match", |v| {
            page(v).is_some_and(|p| p.skills.groups.is_empty())
        })
        .await?;
    assert_eq!(
        page(&view).and_then(|p| p.skills.empty_message.as_deref()),
        Some("No skill matches “zzz”")
    );
    input(
        &controller,
        RepositorySkillsInput::SetFilter {
            text: String::new(),
        },
    );
    input(
        &controller,
        RepositorySkillsInput::SetHiddenOnly { hidden_only: true },
    );
    let view = frames
        .until("hidden only", |v| {
            page(v).is_some_and(|p| {
                p.skills.hidden_only
                    && p.skills
                        .groups
                        .iter()
                        .all(|g| g.rows.iter().all(|r| !r.loaded))
                    && p.skills.groups.len() == 3
            })
        })
        .await?;
    let names: Vec<&str> = page(&view)
        .map(|p| {
            p.skills
                .groups
                .iter()
                .flat_map(|g| g.rows.iter().map(|r| r.name.as_str()))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(names, ["ot-loop", "dataviz", "legacy-deploy"]);
    input(
        &controller,
        RepositorySkillsInput::SetHiddenOnly { hidden_only: false },
    );

    // Choosing Hidden on a skill writes the override the hide-by-name box writes.
    controller.intent(choice_intent("graphify", APEX, Some(true)));
    frames
        .until("graphify hidden here", |v| {
            page(v).is_some_and(|p| p.skills.summary.hidden_here == 2)
        })
        .await?;
    let apex: RepositoryId = APEX.parse()?;
    let stored = daemon.skills_now();
    let graphify = stored
        .iter()
        .find(|s| s.name.as_str() == "graphify")
        .ok_or_else(|| anyhow::anyhow!("override stored"))?;
    assert!(
        graphify
            .repository_overrides
            .iter()
            .any(|o| o.repository_id == apex && o.hidden)
    );
    // Inherit again clears it.
    controller.intent(choice_intent("graphify", APEX, None));
    frames
        .until("graphify inherits", |v| {
            page(v).is_some_and(|p| p.skills.summary.hidden_here == 1)
        })
        .await?;
    assert!(
        daemon
            .skills_now()
            .iter()
            .all(|s| s.name.as_str() != "graphify")
    );
    Ok(())
}

#[tokio::test]
async fn a_skill_screen_shows_files_notices_and_steps_along_the_list() -> anyhow::Result<()> {
    let (_daemon, controller, frames, view) = skills_tab().await?;
    let page0 = page(&view).ok_or_else(|| anyhow::anyhow!("page"))?;
    let key = page0.skills.groups[0].rows[0].key.clone();
    input(&controller, RepositorySkillsInput::Open { path: key });
    let view = frames
        .until("the skill's SKILL.md", |v| {
            page(v)
                .and_then(|p| p.skill.as_ref())
                .is_some_and(|s| s.content.kind == SkillContentKind::Markdown)
        })
        .await?;
    let skill = page(&view)
        .and_then(|p| p.skill.clone())
        .ok_or_else(|| anyhow::anyhow!("skill"))?;
    assert_eq!(skill.name, "github-pull-request");
    assert_eq!(skill.state_label, "Loads in a run here");
    assert_eq!(skill.slash_label, "Invoked as /github-pull-request");
    assert_eq!(skill.files[0].path, "SKILL.md");
    assert_eq!(skill.files.len(), 4);
    assert_eq!(skill.frontmatter[0].key, "name");
    assert_eq!(
        skill.stepper.as_ref().map(|s| s.label()).as_deref(),
        Some("1 of 5")
    );
    assert!(skill.content.markdown.is_some());
    assert!(skill.content.source_lines[0].text.starts_with("---"));
    assert!(skill.content.rendered);
    assert!(skill.content.back_label.is_none());
    assert_eq!(
        skill
            .toolbar
            .breadcrumb
            .as_ref()
            .map(|b| b.text())
            .as_deref(),
        Some("Repositories / apex / Skills / github-pull-request")
    );
    assert_eq!(skill.rail.iter().map(|g| g.rows.len()).sum::<usize>(), 5);
    assert!(skill.rail[0].rows[0].current);
    assert!(
        skill
            .choice
            .explanation
            .starts_with("Inheriting “shown” from Settings.")
    );

    // Source mode keeps the raw text.
    input(
        &controller,
        RepositorySkillsInput::SetRendered { rendered: false },
    );
    let view = frames
        .until("source mode", |v| {
            page(v)
                .and_then(|p| p.skill.as_ref())
                .is_some_and(|s| !s.content.rendered)
        })
        .await?;
    assert!(
        page(&view)
            .and_then(|p| p.skill.as_ref())
            .is_some_and(|s| s.content.markdown.is_some())
    );

    // A script is numbered source with a way back.
    input(
        &controller,
        RepositorySkillsInput::SelectFile {
            path: "scripts/check.sh".to_owned(),
        },
    );
    let view = frames
        .until("the script", |v| {
            page(v)
                .and_then(|p| p.skill.as_ref())
                .is_some_and(|s| s.content.kind == SkillContentKind::Source)
        })
        .await?;
    let content = page(&view)
        .and_then(|p| p.skill.as_ref())
        .map(|s| s.content.clone())
        .ok_or_else(|| anyhow::anyhow!("content"))?;
    assert!(
        content.header.contains("shell script, shown as plain text"),
        "{}",
        content.header
    );
    assert_eq!(content.source_lines[0].number, 1);
    assert_eq!(content.back_label.as_deref(), Some("Back to SKILL.md"));
    assert!(content.markdown.is_none());

    input(
        &controller,
        RepositorySkillsInput::SelectFile {
            path: "assets/flow.png".to_owned(),
        },
    );
    let view = frames
        .until("the image", |v| {
            page(v)
                .and_then(|p| p.skill.as_ref())
                .is_some_and(|s| s.content.kind == SkillContentKind::NotPreviewable)
        })
        .await?;
    assert!(
        page(&view)
            .and_then(|p| p.skill.as_ref())
            .and_then(|s| s.content.notice.as_deref())
            .is_some_and(|n| n.contains("not a text file"))
    );
    input(
        &controller,
        RepositorySkillsInput::SelectFile {
            path: "references/ci-history.log".to_owned(),
        },
    );
    let view = frames
        .until("the log", |v| {
            page(v)
                .and_then(|p| p.skill.as_ref())
                .is_some_and(|s| s.content.kind == SkillContentKind::TooLarge)
        })
        .await?;
    assert_eq!(
        page(&view)
            .and_then(|p| p.skill.as_ref())
            .and_then(|s| s.content.notice_action_label.as_deref()),
        Some("Open in editor")
    );

    // Next skill: the second of the list, back on SKILL.md.
    input(
        &controller,
        RepositorySkillsInput::Step {
            direction: StepDirection::Next,
        },
    );
    let view = frames
        .until("the next skill", |v| {
            page(v).and_then(|p| p.skill.as_ref()).is_some_and(|s| {
                s.name == "ot-loop" && s.content.kind == SkillContentKind::Markdown
            })
        })
        .await?;
    let skill = page(&view)
        .and_then(|p| p.skill.as_ref())
        .ok_or_else(|| anyhow::anyhow!("skill"))?;
    assert_eq!(skill.state_label, "Hidden here");
    assert_eq!(
        skill.stepper.as_ref().map(|s| s.label()).as_deref(),
        Some("2 of 5")
    );

    // Back to the list keeps the Skills tab.
    input(&controller, RepositorySkillsInput::BackToList);
    let view = frames
        .until("the list", |v| page(v).is_some_and(|p| p.skill.is_none()))
        .await?;
    assert_eq!(page(&view).map(|p| p.tab), Some(RepositoryTab::Skills));
    Ok(())
}
