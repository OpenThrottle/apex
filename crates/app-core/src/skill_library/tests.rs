use ot_client::domain::{
    Repository, RepositoryId, SkillAgentUsage, SkillCallPath, SkillOutcome, SkillOutcomeCounts,
    SkillPathCounts, SkillUsageDay, SkillUsageStats, UnixMillis,
};
use ot_client::{CatalogSkill, SkillCopy, SkillFileEntry, SkillSource};

use super::*;
use crate::client::FailureKind;

const NOW: i64 = 1_797_000_000_000;
const MIN: i64 = 60_000;

fn repository_id(n: u128) -> RepositoryId {
    RepositoryId::from(uuid::Uuid::from_u128(n))
}

/// apex and monorepo.
fn repositories() -> Catalog {
    let mut catalog = Catalog::default();
    for (n, name) in [(1, "apex"), (2, "monorepo")] {
        catalog.put_repository(Repository {
            id: repository_id(n),
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/OpenThrottle/{name}")),
            default_branch: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            archived_at: None,
        });
    }
    catalog
}

fn copy(source: SkillSource, repository: Option<u128>, plugin: Option<&str>) -> SkillCopy {
    SkillCopy {
        source,
        repository_id: repository.map(repository_id),
        plugin: plugin.map(str::to_owned),
        path: "/skills/x".to_owned(),
        files: vec![SkillFileEntry {
            path: "SKILL.md".to_owned(),
            bytes: 10,
            lines: Some(118),
        }],
        truncated: false,
    }
}

fn skill(name: &str, copies: Vec<SkillCopy>) -> CatalogSkill {
    CatalogSkill {
        name: name.to_owned(),
        valid_name: true,
        description: Some(format!("About {name}")),
        repository_ids: copies
            .iter()
            .filter(|c| c.source == SkillSource::Repository)
            .filter_map(|c| c.repository_id)
            .collect(),
        copies,
        differs: false,
        hidden_globally: false,
        repository_overrides: Vec::new(),
    }
}

/// Five skills: two in repositories (one differing), a failing one and a hidden one on this Mac,
/// and a never-called one from a plugin.
fn skills() -> SkillCatalog {
    let in_repo = |n| copy(SkillSource::Repository, Some(n), None);
    let on_mac = || copy(SkillSource::Mac, None, None);
    let mut plans = skill("ot-plans", vec![in_repo(1), in_repo(2)]);
    plans.differs = true;
    let mut hidden = skill("dataviz", vec![on_mac()]);
    hidden.hidden_globally = true;
    SkillCatalog {
        skills: vec![
            hidden,
            skill(
                "docs:docx",
                vec![copy(SkillSource::Plugin, None, Some("docs"))],
            ),
            skill("flaky", vec![on_mac()]),
            plans,
            skill("release", vec![in_repo(1)]),
        ],
        scanned_at: UnixMillis(NOW),
    }
}

fn stats(name: &str, outcomes: SkillOutcomeCounts, ago: i64) -> SkillUsageStats {
    let calls = outcomes.total();
    SkillUsageStats {
        skill: name.to_owned(),
        calls,
        outcomes,
        paths: SkillPathCounts {
            tool: calls - 1,
            command: 1,
            subagent: 0,
        },
        sessions: 3,
        last_called_at: UnixMillis(NOW - ago),
        agents: vec![SkillAgentUsage {
            agent: "claude".to_owned(),
            calls,
            outcomes,
        }],
    }
}

fn ends(success: u64, error: u64, abandoned: u64, none: u64) -> SkillOutcomeCounts {
    SkillOutcomeCounts {
        success,
        error,
        abandoned,
        none,
    }
}

fn usage() -> SkillUsageSummary {
    let skills = vec![
        stats("ot-plans", ends(196, 6, 4, 6), 4 * MIN),
        stats("flaky", ends(31, 7, 0, 0), 120 * MIN),
        stats("dataviz", ends(0, 0, 0, 12), 1500 * MIN),
        // Called, but not a skill on this Mac.
        stats("elsewhere", ends(3, 0, 0, 0), MIN),
    ];
    SkillUsageSummary {
        start: UnixMillis(0),
        end: UnixMillis(NOW),
        agent: None,
        calls: skills.iter().map(|s| s.calls).sum(),
        skills,
        last_scanned_at: Some(UnixMillis(NOW - 4 * MIN)),
    }
}

fn failed() -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, "boom")
}

fn opened() -> SkillLibraryScreen {
    let mut screen = SkillLibraryScreen::new();
    screen.set_online(true);
    let effects = screen.update(Event::Opened, &repositories());
    assert_eq!(
        effects,
        [
            Effect::LoadSkillCatalog { generation: 1 },
            Effect::LoadSkillUsage {
                days: 30,
                generation: 1
            }
        ]
    );
    screen
}

fn answer(screen: &mut SkillLibraryScreen, usage: Result<SkillUsageSummary, ClientFailure>) {
    let generation = screen.catalog.generation;
    let catalog = Event::Catalog {
        generation,
        outcome: Ok(skills()),
    };
    screen.update(catalog, &repositories());
    let generation = screen.usage.generation;
    let usage = Event::Usage {
        generation,
        outcome: usage,
    };
    screen.update(usage, &repositories());
}

fn loaded() -> SkillLibraryScreen {
    let mut screen = opened();
    answer(&mut screen, Ok(usage()));
    screen
}

fn send(screen: &mut SkillLibraryScreen, input: SkillLibraryInput) -> Vec<Effect> {
    screen.update(Event::Input(input), &repositories())
}

fn view(screen: &SkillLibraryScreen) -> SkillLibraryView {
    screen.list_view(&repositories(), NOW)
}

fn row(screen: &SkillLibraryScreen, name: &str) -> SkillLibraryRowView {
    view(screen)
        .groups
        .into_iter()
        .flat_map(|g| g.rows)
        .find(|r| r.name == name)
        .expect("the row")
}

fn names(screen: &SkillLibraryScreen) -> Vec<String> {
    screen.ordered_names(&repositories())
}

#[test]
fn the_catalog_and_the_usage_join_by_name_into_groups_most_called_first() {
    let screen = loaded();
    let view = view(&screen);
    let groups: Vec<(&str, Vec<&str>)> = view
        .groups
        .iter()
        .map(|g| {
            (
                g.label.as_str(),
                g.rows.iter().map(|r| r.name.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        [
            ("In repositories", vec!["ot-plans", "release"]),
            ("On this Mac", vec!["flaky", "dataviz"]),
            ("From plugins", vec!["docs:docx"]),
        ]
    );
    assert_eq!(
        view.footer,
        "5 skills \u{b7} 3 sources \u{b7} 2 repositories"
    );
    assert_eq!(screen.badge().as_deref(), Some("1 to check"));
}

#[test]
fn a_row_says_where_it_lives_who_called_it_and_how_that_ended() {
    let screen = loaded();
    let plans = row(&screen, "ot-plans");
    assert_eq!(plans.location, "apex, monorepo");
    assert_eq!(plans.agents_label, "Claude Code");
    assert_eq!(plans.last_called, "4 m");
    assert_eq!(plans.flag.map(|f| f.label).as_deref(), Some("2 versions"));
    let SkillCallsView::Called {
        calls,
        bar,
        bar_label,
    } = plans.calls
    else {
        panic!("called");
    };
    assert_eq!(calls, "212");
    assert_eq!(bar_label, "196 success, 6 error, 4 abandoned, 6 no outcome");
    let keys: Vec<_> = bar.segments.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["success", "error", "abandoned", "none"]);

    let flaky = row(&screen, "flaky");
    assert_eq!(flaky.location, "Every repository");
    assert_eq!(
        flaky.flag,
        Some(SkillFlagView {
            label: "18% errors".to_owned(),
            tone: Tone::Danger
        })
    );
    let SkillCallsView::Called { bar, .. } = flaky.calls else {
        panic!("called");
    };
    assert_eq!(bar.segments.len(), 2, "zero outcomes are left out");

    let hidden = row(&screen, "dataviz");
    assert!(hidden.hidden);
    assert_eq!(hidden.state_label, "Hidden in Settings");
    assert_eq!(hidden.last_called, "1 d");

    let never = row(&screen, "docs:docx");
    assert_eq!(never.location, "docs");
    assert_eq!(never.agents_label, "No agent yet");
    assert_eq!(never.last_called, "");
    assert!(matches!(never.calls, SkillCallsView::Never { label } if label == "Never called"));
}

#[test]
fn the_tabs_filter_the_rows_and_their_counts_ignore_the_text_filter() {
    let mut screen = loaded();
    send(
        &mut screen,
        SkillLibraryInput::SetFilter {
            text: "nothing like it".to_owned(),
        },
    );
    let counts: Vec<_> = view(&screen).tabs.iter().map(|t| t.count).collect();
    assert_eq!(counts, [Some(5), Some(3), Some(2), Some(1), Some(1)]);
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("No skill matches \u{201c}nothing like it\u{201d}.")
    );
    send(
        &mut screen,
        SkillLibraryInput::SetFilter {
            text: " MONOREPO ".to_owned(),
        },
    );
    assert_eq!(names(&screen), ["ot-plans"], "by repository");
    send(
        &mut screen,
        SkillLibraryInput::SetFilter {
            text: String::new(),
        },
    );
    for (tab, expected) in [
        (
            SkillLibraryTab::Called,
            vec!["ot-plans", "flaky", "dataviz"],
        ),
        (SkillLibraryTab::NeverCalled, vec!["release", "docs:docx"]),
        (SkillLibraryTab::WorthALook, vec!["flaky"]),
        (SkillLibraryTab::Hidden, vec!["dataviz"]),
    ] {
        send(&mut screen, SkillLibraryInput::SetTab { tab });
        assert_eq!(names(&screen), expected, "{tab:?}");
    }
}

#[test]
fn grouping_and_sorting_change_the_order() {
    let mut screen = loaded();
    let group_by = SkillLibraryGroupBy::None;
    send(&mut screen, SkillLibraryInput::SetGroupBy { group_by });
    assert_eq!(
        names(&screen),
        ["ot-plans", "flaky", "dataviz", "docs:docx", "release"]
    );
    let sort = SkillLibrarySort::Name;
    send(&mut screen, SkillLibraryInput::SetSort { sort });
    assert_eq!(
        names(&screen),
        ["dataviz", "docs:docx", "flaky", "ot-plans", "release"]
    );
    assert!(!view(&screen).groups[0].show_header);
}

#[test]
fn a_usage_failure_leaves_the_catalog_listed() {
    let mut screen = opened();
    answer(&mut screen, Err(failed()));
    let view = view(&screen);
    assert_eq!(names(&screen).len(), 5);
    assert_eq!(view.banner, None);
    assert!(view.groups.iter().flat_map(|g| &g.rows).all(|r| {
        matches!(&r.calls, SkillCallsView::Unavailable { message } if message == "Usage could not be read")
    }));
    assert_eq!(
        view.inspector.message.as_deref(),
        Some("Usage could not be read")
    );
    assert_eq!(view.inspector.calls, None);
    let counts: Vec<_> = view.tabs.iter().map(|t| t.count).collect();
    assert_eq!(counts, [Some(5), None, None, None, Some(1)]);
    send(
        &mut screen,
        SkillLibraryInput::SetTab {
            tab: SkillLibraryTab::NeverCalled,
        },
    );
    assert!(names(&screen).is_empty(), "unknown is not never called");
    assert_eq!(screen.badge(), None);
}

#[test]
fn a_catalog_failure_shows_a_banner_and_keeps_the_last_rows() {
    let mut screen = loaded();
    screen.update(Event::Refresh, &repositories());
    screen.update(
        Event::Catalog {
            generation: 2,
            outcome: Err(failed()),
        },
        &repositories(),
    );
    assert_eq!(view(&screen).banner.as_deref(), Some("boom"));
    assert_eq!(names(&screen).len(), 5);
}

#[test]
fn a_new_range_reads_usage_again_and_drops_the_old_ranges_answer() {
    let mut screen = loaded();
    let range = SkillRange::Quarter;
    let effects = send(&mut screen, SkillLibraryInput::SetRange { range });
    let generation = screen.usage.generation;
    assert_eq!(
        effects,
        [Effect::LoadSkillUsage {
            days: 90,
            generation
        }]
    );
    assert!(send(&mut screen, SkillLibraryInput::SetRange { range }).is_empty());
    screen.update(
        Event::Usage {
            generation: 1,
            outcome: Ok(usage()),
        },
        &repositories(),
    );
    assert_eq!(row(&screen, "ot-plans").calls, SkillCallsView::Loading);
    assert_eq!(
        view(&screen).inspector.message.as_deref(),
        Some("Reading usage\u{2026}")
    );
    screen.update(
        Event::Usage {
            generation,
            outcome: Ok(usage()),
        },
        &repositories(),
    );
    let notes = view(&screen).inspector.notes;
    assert!(notes[0].contains("scanned 4 min ago"), "{notes:?}");
    assert!(notes[0].contains("An outcome shows after the next scan"));
    assert_eq!(notes[1], "Transcripts only go back about 30 days.");
}

#[test]
fn calls_are_read_again_after_a_scan_and_on_coming_back() {
    let mut screen = loaded();
    let effects = screen.update(Event::Scanned, &repositories());
    let generation = screen.usage.generation;
    let load = Effect::LoadSkillUsage {
        days: 30,
        generation,
    };
    assert_eq!(effects, [load]);
    // The calls it has stay on screen until the answer, and a load on its way is not asked twice.
    assert!(matches!(
        row(&screen, "ot-plans").calls,
        SkillCallsView::Called { .. }
    ));
    assert!(screen.update(Event::Opened, &repositories()).is_empty());
    answer(&mut screen, Ok(usage()));
    let effects = screen.update(Event::Opened, &repositories());
    let generation = screen.usage.generation;
    let load = Effect::LoadSkillUsage {
        days: 30,
        generation,
    };
    assert_eq!(effects, [load]);
}

#[test]
fn the_compact_time_rounds_as_the_page_does() {
    for (ago, text) in [
        (0, "now"),
        (4 * MIN, "4 m"),
        (4 * 60 * MIN + 45 * MIN, "5 h"),
        (36 * 60 * MIN, "2 d"),
    ] {
        assert_eq!(list::compact_ago(NOW, NOW - ago), text);
    }
}

#[test]
fn a_stale_catalog_is_dropped_whatever_the_usage_is_at() {
    let mut screen = opened();
    screen.update(Event::Refresh, &repositories());
    screen.update(
        Event::Catalog {
            generation: 1,
            outcome: Ok(skills()),
        },
        &repositories(),
    );
    assert!(screen.catalog.value.is_none() && screen.catalog.loading);
}

#[test]
fn the_inspector_totals_the_skills_on_this_mac() {
    let inspector = view(&loaded()).inspector;
    assert_eq!(inspector.calls_heading, "Calls, last 30 days");
    assert_eq!(inspector.calls.as_deref(), Some("262"), "not elsewhere's 3");
    assert_eq!(inspector.detail.as_deref(), Some("3 of 5 skills called"));
    assert_eq!(inspector.succeeded.as_deref(), Some("87% succeeded"));
    let outcomes: Vec<_> = inspector
        .outcomes
        .iter()
        .map(|o| (o.label.as_str(), o.count, o.share_label.as_str()))
        .collect();
    assert_eq!(
        outcomes,
        [
            ("Success", 227, "87%"),
            ("Error", 13, "5%"),
            ("Abandoned", 4, "2%"),
            ("No outcome", 18, "7%")
        ]
    );
    let paths: Vec<_> = inspector.paths.iter().map(|p| p.count).collect();
    assert_eq!(paths, [259, 3, 0]);
    assert_eq!(inspector.agents[0].agent.label, "Claude Code");
    assert_eq!(inspector.agents[0].count, 262);
    let attention: Vec<_> = inspector
        .attention
        .iter()
        .map(|a| (a.name.as_str(), a.reason.as_str()))
        .collect();
    assert_eq!(
        attention,
        [
            ("flaky", "7 of 38 calls ended in an error"),
            ("ot-plans", "The copies in apex and monorepo differ"),
        ]
    );
}

#[test]
fn empty_lists_say_why() {
    let mut screen = opened();
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("Reading skills\u{2026}")
    );
    answer(
        &mut screen,
        Ok(SkillUsageSummary {
            calls: 0,
            skills: Vec::new(),
            ..usage()
        }),
    );
    let tab = SkillLibraryTab::Called;
    send(&mut screen, SkillLibraryInput::SetTab { tab });
    let view_now = view(&screen);
    let none = Some("No calls in the last 30 days");
    assert_eq!(view_now.empty_message.as_deref(), none);
    assert_eq!(view_now.inspector.message.as_deref(), none);
    assert_eq!(view_now.inspector.succeeded, None);
    let generation = screen.catalog.start();
    screen.update(
        Event::Catalog {
            generation,
            outcome: Ok(SkillCatalog {
                skills: Vec::new(),
                scanned_at: UnixMillis(NOW),
            }),
        },
        &repositories(),
    );
    assert_eq!(
        view(&screen).empty_message.as_deref(),
        Some("No skills found")
    );
}

#[test]
fn hiding_writes_the_global_setting_and_a_change_reads_the_catalog_again() {
    let mut screen = loaded();
    let hide = |name: &str, hidden| SkillLibraryInput::SetHidden {
        name: name.to_owned(),
        hidden,
    };
    let effects = send(&mut screen, hide("flaky", true));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::SetSkillHidden {
                hidden: Some(true),
                ..
            }]
        ),
        "{effects:?}"
    );
    let effects = send(&mut screen, hide("dataviz", false));
    assert!(matches!(
        effects.as_slice(),
        [Effect::SetSkillHidden { hidden: None, .. }]
    ));
    assert!(send(&mut screen, hide("elsewhere", true)).is_empty());
    assert_eq!(
        screen.update(Event::CatalogChanged, &repositories()),
        [Effect::LoadSkillCatalog { generation: 2 }]
    );
    screen.set_online(false);
    assert!(send(&mut screen, hide("flaky", true)).is_empty());
    let mut unread = SkillLibraryScreen::new();
    unread.set_online(true);
    assert!(
        unread
            .update(Event::CatalogChanged, &repositories())
            .is_empty()
    );
}

fn day(label: &str, outcomes: SkillOutcomeCounts) -> SkillUsageDay {
    SkillUsageDay {
        start: UnixMillis(0),
        label: label.to_owned(),
        calls: outcomes.total(),
        outcomes,
    }
}

fn page(screen: &SkillLibraryScreen) -> SkillPageView {
    screen.page_view("ot-plans", &repositories(), NOW)
}

#[test]
fn a_page_draws_the_tiles_the_days_and_the_recent_calls() {
    let mut screen = loaded();
    let effects = screen.open_page("ot-plans", &repositories());
    let [
        Effect::LoadSkillDetail {
            generation: detail, ..
        },
        Effect::LoadSkillCalls {
            generation: calls, ..
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}");
    };
    let (detail, calls) = (*detail, *calls);
    // The list's numbers stand in until the page's own arrive.
    assert_eq!(page(&screen).activity.tiles[0].value, "212");
    assert_eq!(
        page(&screen).activity.chart.message.as_deref(),
        Some("Reading usage\u{2026}")
    );
    screen.update(
        Event::Detail {
            generation: detail,
            outcome: Ok(SkillUsageDetail {
                skill: "ot-plans".to_owned(),
                start: UnixMillis(0),
                end: UnixMillis(NOW),
                agent: None,
                stats: Some(stats("ot-plans", ends(196, 6, 4, 6), 4 * MIN)),
                daily: vec![
                    day("Dec 1", ends(194, 6, 0, 0)),
                    day("Dec 2", ends(0, 0, 0, 0)),
                    day("Dec 3", ends(2, 0, 4, 6)),
                ],
                last_scanned_at: None,
            }),
        },
        &repositories(),
    );
    let entry = |id, outcome, path| SkillCallEntry {
        id,
        called_at: UnixMillis(NOW - 22 * MIN),
        agent: "codex".to_owned(),
        path,
        outcome,
        session_id: "0123456789".to_owned(),
        repository: None,
        branch: None,
        chat: None,
        run: None,
    };
    screen.update(
        Event::Calls {
            generation: calls,
            outcome: Ok(vec![
                entry(2, Some(SkillOutcome::Error), SkillCallPath::Command),
                entry(1, None, SkillCallPath::Subagent),
            ]),
        },
        &repositories(),
    );
    let view = page(&screen);
    let tiles: Vec<_> = view
        .activity
        .tiles
        .iter()
        .map(|t| t.value.as_str())
        .collect();
    assert_eq!(tiles, ["212", "92%", "3", "4 min ago"]);
    assert_eq!(view.activity.tiles[1].detail.as_deref(), Some("196 of 212"));
    let chart = &view.activity.chart;
    assert_eq!(
        chart.label,
        "212 calls over 30 days, busiest day 200 calls on December 1"
    );
    assert_eq!(chart.axis_labels, ["Dec 1", "Dec 2", "Dec 3"]);
    assert!(chart.days[1].segments.is_empty());
    let third: Vec<_> = chart.days[2]
        .segments
        .iter()
        .map(|s| s.key.as_str())
        .collect();
    assert_eq!(third, ["success", "none", "abandoned"], "from the bottom");
    let first = &chart.days[0].segments;
    assert!((first[1].offset + first[1].height - 1.0).abs() < 1e-9);
    let calls: Vec<_> = view
        .activity
        .calls
        .iter()
        .map(|c| (c.outcome_label.as_str(), c.path_label.as_str()))
        .collect();
    assert_eq!(
        calls,
        [
            ("Error", "You typed /ot-plans"),
            ("No outcome", "Inside a subagent")
        ]
    );
    assert_eq!(view.activity.calls[0].title, "Session 01234567");
    assert_eq!(view.activity.calls[0].called, "22 m");
    let meta: Vec<_> = view.meta.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(
        meta,
        [
            "In 2 repositories",
            "Invoked as /ot-plans",
            "1 file",
            "The 2 copies differ"
        ]
    );
    let places: Vec<_> = view
        .inspector
        .locations
        .iter()
        .map(|l| l.label.as_str())
        .collect();
    assert_eq!(places, ["OpenThrottle / apex", "OpenThrottle / monorepo"]);
    assert_eq!(view.inspector.files[0].detail, "118 lines");
    assert_eq!(view.stepper.map(|s| s.label()).as_deref(), Some("1 of 5"));
}

#[test]
fn a_page_drops_another_skills_answer_and_keeps_its_loads_apart() {
    let mut screen = loaded();
    screen.open_page("flaky", &repositories());
    let old = screen.detail.generation;
    screen.open_page("ot-plans", &repositories());
    screen.update(
        Event::Detail {
            generation: old,
            outcome: Err(failed()),
        },
        &repositories(),
    );
    assert!(screen.detail.loading && screen.detail.error.is_none());
    let generation = screen.detail.generation;
    screen.update(
        Event::Detail {
            generation,
            outcome: Err(failed()),
        },
        &repositories(),
    );
    let generation = screen.calls.generation;
    screen.update(
        Event::Calls {
            generation,
            outcome: Ok(Vec::new()),
        },
        &repositories(),
    );
    let activity = page(&screen).activity;
    assert_eq!(
        activity.chart.message.as_deref(),
        Some("Usage could not be read")
    );
    assert_eq!(
        activity.calls_message.as_deref(),
        Some("No calls in the last 30 days")
    );
    assert_eq!(page(&screen).description.as_deref(), Some("About ot-plans"));
}

#[test]
fn a_page_with_no_outcomes_claims_no_success_rate() {
    let mut screen = loaded();
    screen.open_page("dataviz", &repositories());
    let view = screen.page_view("dataviz", &repositories(), NOW);
    let tile = &view.activity.tiles[1];
    assert_eq!(tile.value, "\u{2014}");
    assert_eq!(tile.detail.as_deref(), Some("No outcome reported"));
    assert_eq!(view.state_label, "Hidden in Settings");
}

#[test]
fn the_file_tabs_read_through_the_copys_repository_or_any_for_a_skill_of_this_mac() {
    for name in ["ot-plans", "flaky"] {
        let mut screen = loaded();
        screen.open_page(name, &repositories());
        let tab = SkillPageTab::SkillMd;
        let effects = send(&mut screen, SkillLibraryInput::SetPageTab { tab });
        assert_eq!(
            effects,
            [Effect::ReadRepositorySkill {
                repository_id: repository_id(1),
                skill_path: "/skills/x".to_owned(),
                file: Some("SKILL.md".to_owned()),
            }],
            "{name}"
        );
        let view = screen.page_view(name, &repositories(), NOW);
        assert!(view.reader.is_some() && view.reader_message.is_none());
    }
}
